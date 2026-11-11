//! Typesetter: shape paragraphs (rustybuzz), choose breaks over the whole paragraph using
//! break classes from Python (space / Thai word / TCC; everything else forbidden), paginate
//! text and images, and rasterize (ab_glyph) to device-ready 1/2-bit grayscale.
use ab_glyph::{point, Font as _, FontRef, GlyphId, PxScale};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read as _, Write};
use std::sync::{Mutex, OnceLock};

use crate::xtc;

#[derive(Deserialize)]
pub struct Ir {
    pub title: String,
    pub author: String,
    #[serde(default)]
    pub lang: String,
    pub chapters: Vec<Chapter>,
    /// Miswording review groups from Python; passed through to the UI untouched.
    #[serde(default)]
    pub issues: serde_json::Value,
}

#[derive(Deserialize)]
pub struct Chapter {
    pub title: String,
    pub blocks: Vec<Block>,
}

#[derive(Deserialize)]
pub struct Block {
    pub k: String, // "p" | "h" | "img"
    #[serde(default)]
    pub t: String,
    /// (char offset where a new line may start, break class)
    #[serde(default)]
    pub b: Vec<(usize, u8)>,
    #[serde(default)]
    pub src: String,
}

pub const SPACE: u8 = 0;
pub const WORD: u8 = 1;
pub const TCC: u8 = 2;
pub const FORCED: u8 = 3; // no allowed break fits: the line overflows
pub const PARA_END: u8 = 4;

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub device: String,
    pub font_path: String,
    pub font_size: f32,
    pub line_height: f32,  // % of font size
    pub margin: f32,       // px
    pub align: String,     // justify | left | center | right
    pub word_spacing: f32, // % of the space glyph
    pub darkness: f32,     // 0 = font as designed; higher thickens strokes
    pub two_bit: bool,
    pub dither: bool,
    pub orientation: u32, // 0 | 90 | 180 | 270, clockwise
    pub dark_mode: bool,
    pub full_bleed_cover: bool,
    pub progress: String,      // off | bottom | top
    pub progress_text: String, // page | percent | chapter | none
    pub word_penalty: f32,
    pub tcc_penalty: f32,
}

impl Settings {
    pub fn device_size(&self) -> (u32, u32) {
        match self.device.as_str() {
            "x3" => (528, 792),
            _ => (480, 800), // x4, x4pro share the panel
        }
    }
    /// Size the page is laid out at (landscape when rotated 90/270).
    pub fn page_size(&self) -> (u32, u32) {
        let (w, h) = self.device_size();
        if self.orientation % 180 == 90 { (h, w) } else { (w, h) }
    }
    fn penalty(&self, class: u8) -> f64 {
        match class {
            WORD => self.word_penalty as f64,
            TCC => self.tcc_penalty as f64,
            _ => 0.0,
        }
    }
    fn band(&self) -> f32 {
        if self.progress == "off" { 0.0 } else { self.progress_size() * 2.0 }
    }
    fn progress_size(&self) -> f32 {
        (self.font_size * 0.55).max(11.0)
    }
}

/// Justify spreads slack over every cluster start (Thai-style distributed), a space counting this many slots.
/// Gaps only at Thai word boundaries read as real spaces, which change meaning in Thai.
const SPACE_SLOTS: f32 = 4.0;
/// Cap per slot, in em; lines needing more stay ragged.
const MAX_SLOT_EM: f32 = 0.12;

struct Glyph {
    id: u16,
    cluster: usize,
    x: i32,
    dx: i32,
    dy: i32,
}

struct Para {
    text: String,
    glyphs: Vec<Glyph>,
    total: i32,
    cands: Vec<(usize, u8)>, // byte offset, class
    size: f32,
    scale: f32, // px per font unit
    heading: bool,
}

impl Para {
    fn x_at(&self, byte: usize) -> i32 {
        let i = self.glyphs.partition_point(|g| g.cluster < byte);
        self.glyphs.get(i).map_or(self.total, |g| g.x)
    }
}

enum Item {
    Text(Para),
    Image { src: String, w: u32, h: u32 },
}

/// Shaping depends only on font, size and word spacing, so it is reused across other setting changes.
struct Shaped {
    key: (String, u32, u32),
    items: Vec<Item>,
    meta: Vec<(usize, usize)>, // (chapter, block) per item
}

pub struct Line {
    item: usize,
    start: usize,
    end: usize,
    extra: f32, // font units per justification slot
    x: f32,     // px, left edge incl. margin and alignment
    baseline: f32,
    class: u8, // how the line ended
}

pub enum Placed {
    Line(Line),
    Image { item: usize, x: f32, y: f32, w: f32, h: f32 },
}

pub struct Page {
    pub items: Vec<Placed>,
    pub chapter: usize,
    pub cover: bool,
}

#[derive(Serialize, Default, Clone)]
pub struct Report {
    pub lines: usize,
    pub space: usize,
    pub word: usize,
    pub tcc: usize,
    pub forced: usize,
    pub para_end: usize,
    /// (page, class, "…before|after…") for TCC and forced breaks
    pub samples: Vec<(usize, u8, String)>,
}

pub struct Layout {
    pub settings: Settings,
    epub: String,
    font: &'static [u8],
    shaped: Shaped,
    pub pages: Vec<Page>,
    pub chapters: Vec<(String, usize)>,
    pub block_pages: HashMap<(usize, usize), usize>,
    pub report: Report,
}

fn font_bytes(path: &str) -> Result<&'static [u8], String> {
    static CACHE: OnceLock<Mutex<HashMap<String, &'static [u8]>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some(b) = cache.get(path) {
        return Ok(b);
    }
    // shortcut: each distinct font file is leaked once to get 'static borrows; fine for a few fonts
    let data: &'static [u8] = Box::leak(std::fs::read(path).map_err(|e| format!("font {path}: {e}"))?.into_boxed_slice());
    rustybuzz::Face::from_slice(data, 0).ok_or(format!("{path} is not a usable font"))?;
    cache.insert(path.to_string(), data);
    Ok(data)
}

pub fn read_entry(epub: &str, name: &str) -> Option<Vec<u8>> {
    let mut z = zip::ZipArchive::new(io::BufReader::new(std::fs::File::open(epub).ok()?)).ok()?;
    let mut e = z.by_name(name).ok()?;
    let mut v = Vec::new();
    e.read_to_end(&mut v).ok()?;
    Some(v)
}

/// Natural pixel size of every image the book references (unreadable ones are left out).
pub fn image_sizes(epub: &str, ir: &Ir) -> HashMap<String, (u32, u32)> {
    let Ok(f) = std::fs::File::open(epub) else { return HashMap::new() };
    let Ok(mut z) = zip::ZipArchive::new(io::BufReader::new(f)) else { return HashMap::new() };
    let mut out = HashMap::new();
    for b in ir.chapters.iter().flat_map(|c| &c.blocks).filter(|b| b.k == "img") {
        if out.contains_key(&b.src) {
            continue;
        }
        let Ok(mut e) = z.by_name(&b.src) else { continue };
        let mut v = Vec::new();
        if e.read_to_end(&mut v).is_err() {
            continue;
        }
        if let Ok(dim) = image::ImageReader::new(io::Cursor::new(v)).with_guessed_format().map_err(|_| ()).and_then(|r| r.into_dimensions().map_err(|_| ())) {
            out.insert(b.src.clone(), dim);
        }
    }
    out
}

fn shape(face: &rustybuzz::Face, text: &str, cands: &[(usize, u8)], size: f32, word_spacing: f32, heading: bool) -> Para {
    let mut buf = rustybuzz::UnicodeBuffer::new();
    buf.push_str(text);
    buf.guess_segment_properties();
    let out = rustybuzz::shape(face, &[], buf);
    let mut x = 0;
    let glyphs = out
        .glyph_infos()
        .iter()
        .zip(out.glyph_positions())
        .map(|(i, p)| {
            let g = Glyph { id: i.glyph_id as u16, cluster: i.cluster as usize, x, dx: p.x_offset, dy: p.y_offset };
            let space = text.as_bytes().get(g.cluster) == Some(&b' ');
            x += if space { (p.x_advance as f32 * word_spacing / 100.0) as i32 } else { p.x_advance };
            g
        })
        .collect();
    let bytes: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let cands = cands.iter().filter_map(|&(c, k)| bytes.get(c).map(|&i| (i, k))).collect();
    Para { text: text.to_string(), glyphs, total: x, cands, size, scale: size / face.units_per_em() as f32, heading }
}

fn shape_all(ir: &Ir, images: &HashMap<String, (u32, u32)>, font: &'static [u8], s: &Settings) -> Shaped {
    let blocks: Vec<(usize, usize, &Block)> =
        ir.chapters.iter().enumerate().flat_map(|(ci, c)| c.blocks.iter().enumerate().map(move |(bi, b)| (ci, bi, b))).collect();
    let items: Vec<Option<(Item, (usize, usize))>> = blocks
        .par_iter()
        .map_init(
            || rustybuzz::Face::from_slice(font, 0).expect("checked in font_bytes"),
            |face, &(ci, bi, b)| {
                let item = if b.k == "img" {
                    let &(w, h) = images.get(&b.src)?;
                    Item::Image { src: b.src.clone(), w, h }
                } else {
                    let heading = b.k == "h";
                    let size = if heading { s.font_size * 1.3 } else { s.font_size };
                    Item::Text(shape(face, &b.t, &b.b, size, s.word_spacing, heading))
                };
                Some((item, (ci, bi)))
            },
        )
        .collect();
    let (items, meta) = items.into_iter().flatten().unzip();
    Shaped { key: (s.font_path.clone(), s.font_size.to_bits(), s.word_spacing.to_bits()), items, meta }
}

fn trim(text: &str, start: usize, end: usize) -> (usize, usize) {
    let s = &text[start..end];
    let a = start + s.len() - s.trim_start_matches(' ').len();
    (a, (start + s.trim_end_matches(' ').len()).max(a))
}

/// Justification slots before each glyph of the line (cumulative), in glyph order.
fn slots(p: &Para, start: usize, end: usize) -> impl Iterator<Item = (&Glyph, f32)> + '_ {
    let mut acc = 0.0;
    let mut last = start;
    p.glyphs.iter().filter(move |g| g.cluster >= start && g.cluster < end).map(move |g| {
        if g.cluster != last {
            acc += if p.text[..g.cluster].ends_with(' ') { SPACE_SLOTS } else { 1.0 };
            last = g.cluster;
        }
        (g, acc)
    })
}

struct LineSpec {
    start: usize,
    end: usize,
    extra: f32,
    offset: f32, // font units from the left edge (center / right alignment)
    class: u8,
}

/// Minimum total cost over the paragraph: ragged badness + break penalties.
fn break_lines(p: &Para, width: f32, s: &Settings) -> Vec<LineSpec> {
    let len = p.text.len();
    let mut pts = vec![(0usize, SPACE)];
    pts.extend(p.cands.iter().copied().filter(|&(b, _)| b > 0 && b < len));
    pts.push((len, PARA_END));
    let n = pts.len();
    let (mut best, mut from) = (vec![f64::INFINITY; n], vec![0usize; n]);
    best[0] = 0.0;
    let wf = width as f64;
    for i in 1..n {
        for j in (0..i).rev() {
            let (a, e) = trim(&p.text, pts[j].0, pts[i].0);
            let w = (p.x_at(e) - p.x_at(a)) as f64;
            let over = w > wf;
            if over && j < i - 1 {
                break; // widths only grow as j moves left
            }
            let fit = if over {
                1e9 + w // an unbreakable run wider than the line: allowed only as a last resort
            } else if i == n - 1 {
                0.0
            } else {
                let r = (wf - w) / wf;
                r * r * 1000.0
            };
            let cost = best[j] + fit + s.penalty(pts[i].1);
            if cost < best[i] {
                best[i] = cost;
                from[i] = j;
            }
        }
    }
    let mut idx = vec![n - 1];
    while *idx.last().unwrap() != 0 {
        idx.push(from[*idx.last().unwrap()]);
    }
    idx.reverse();
    let max_slot = MAX_SLOT_EM / p.scale * p.size;
    let align = if p.heading && s.align == "justify" { "left" } else { s.align.as_str() };
    idx.windows(2)
        .map(|ij| {
            let (a, e) = trim(&p.text, pts[ij[0]].0, pts[ij[1]].0);
            let slack = width - (p.x_at(e) - p.x_at(a)) as f32;
            let last = ij[1] == n - 1;
            let (mut extra, mut offset) = (0.0, 0.0);
            match align {
                "justify" if !last && slack > 0.0 => {
                    let n_slots = slots(p, a, e).last().map_or(0.0, |(_, s)| s);
                    if n_slots > 0.0 && slack / n_slots <= max_slot {
                        extra = slack / n_slots;
                    }
                }
                "center" => offset = slack.max(0.0) / 2.0,
                "right" => offset = slack.max(0.0),
                _ => {}
            }
            let class = if slack < 0.0 { FORCED } else { pts[ij[1]].1 };
            LineSpec { start: a, end: e, extra, offset, class }
        })
        .collect()
}

fn snippet(text: &str, at: usize) -> String {
    let before: String = text[..at].chars().rev().take(10).collect::<Vec<_>>().into_iter().rev().collect();
    let after: String = text[at..].trim_start().chars().take(10).collect();
    format!("…{before}|{after}…")
}

pub fn layout(ir: &Ir, images: &HashMap<String, (u32, u32)>, epub: &str, s: &Settings, prev: Option<Layout>) -> Result<Layout, String> {
    let font = font_bytes(&s.font_path)?;
    let key = (s.font_path.clone(), s.font_size.to_bits(), s.word_spacing.to_bits());
    let shaped = match prev {
        Some(p) if p.shaped.key == key => p.shaped,
        _ => shape_all(ir, images, font, s),
    };
    let face = rustybuzz::Face::from_slice(font, 0).ok_or("cannot parse font")?;
    let upem = face.units_per_em() as f32;
    let (asc, desc) = (face.ascender() as f32, face.descender() as f32);
    let (pw, ph) = s.page_size();
    let line_w = pw as f32 - 2.0 * s.margin;
    let (top, bottom) = match s.progress.as_str() {
        "top" => (s.margin + s.band(), ph as f32 - s.margin),
        "bottom" => (s.margin, ph as f32 - s.margin - s.band()),
        _ => (s.margin, ph as f32 - s.margin),
    };
    if line_w < s.font_size * 3.0 || bottom - top < s.font_size * 3.0 {
        return Err("margins too large for this font size".into());
    }

    let broken: Vec<Vec<LineSpec>> = shaped
        .items
        .par_iter()
        .map(|it| match it {
            Item::Text(p) => break_lines(p, line_w / p.scale, s),
            Item::Image { .. } => Vec::new(),
        })
        .collect();

    let new_page = |pages: &mut Vec<Page>, chapter| pages.push(Page { items: Vec::new(), chapter, cover: false });
    let mut pages = Vec::new();
    new_page(&mut pages, 0);
    let (mut chapters, mut block_pages, mut report) = (Vec::new(), HashMap::new(), Report::default());
    let mut y = top;
    let mut last_ch = usize::MAX;
    for (i, (item, lines)) in shaped.items.iter().zip(&broken).enumerate() {
        let (ci, bi) = shaped.meta[i];
        if ci != last_ch {
            if !pages.last().unwrap().items.is_empty() {
                new_page(&mut pages, ci);
            }
            pages.last_mut().unwrap().chapter = ci;
            chapters.push((ir.chapters[ci].title.clone(), pages.len() - 1));
            y = top;
            last_ch = ci;
        }
        match item {
            Item::Image { w, h, .. } => {
                let (w, h) = (*w as f32, *h as f32);
                if s.full_bleed_cover && i == 0 && ir.chapters[ci].blocks.len() == 1 {
                    let sc = (pw as f32 / w).min(ph as f32 / h);
                    let page = pages.last_mut().unwrap();
                    page.cover = true;
                    page.items.push(Placed::Image { item: i, x: (pw as f32 - w * sc) / 2.0, y: (ph as f32 - h * sc) / 2.0, w: w * sc, h: h * sc });
                    block_pages.insert((ci, bi), 0);
                    continue;
                }
                let sc = (line_w / w).min((bottom - top) / h).min(2.0);
                if y + h * sc > bottom && !pages.last().unwrap().items.is_empty() {
                    new_page(&mut pages, ci);
                    y = top;
                }
                block_pages.insert((ci, bi), pages.len() - 1);
                pages.last_mut().unwrap().items.push(Placed::Image { item: i, x: s.margin + (line_w - w * sc) / 2.0, y, w: w * sc, h: h * sc });
                y += h * sc + s.font_size * 0.5;
            }
            Item::Text(para) => {
                let size = para.size;
                let advance = size * s.line_height / 100.0;
                for (li, ls) in lines.iter().enumerate() {
                    if y + advance > bottom && !pages.last().unwrap().items.is_empty() {
                        new_page(&mut pages, ci);
                        y = top;
                    }
                    if li == 0 {
                        block_pages.insert((ci, bi), pages.len() - 1);
                    }
                    let baseline = y + (advance - (asc - desc) * size / upem) / 2.0 + asc * size / upem;
                    report.lines += 1;
                    match ls.class {
                        SPACE => report.space += 1,
                        WORD => report.word += 1,
                        TCC => report.tcc += 1,
                        FORCED => report.forced += 1,
                        _ => report.para_end += 1,
                    }
                    if matches!(ls.class, TCC | FORCED) && report.samples.len() < 500 {
                        report.samples.push((pages.len() - 1, ls.class, snippet(&para.text, ls.end)));
                    }
                    pages.last_mut().unwrap().items.push(Placed::Line(Line {
                        item: i,
                        start: ls.start,
                        end: ls.end,
                        extra: ls.extra,
                        x: s.margin + ls.offset * para.scale,
                        baseline,
                        class: ls.class,
                    }));
                    y += advance;
                }
                y += advance * if para.heading { 0.6 } else { 0.25 };
            }
        }
    }
    Ok(Layout { settings: s.clone(), epub: epub.to_string(), font, shaped, pages, chapters, block_pages, report })
}

fn draw_glyph(font: &FontRef, id: u16, px: PxScale, x: f32, y: f32, ink: &mut [u8], w: u32, h: u32) {
    let Some(o) = font.outline_glyph(GlyphId(id).with_scale_and_position(px, point(x, y))) else { return };
    let bb = o.px_bounds();
    o.draw(|gx, gy, c| {
        let (x, y) = (bb.min.x as i32 + gx as i32, bb.min.y as i32 + gy as i32);
        if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
            let i = (y as u32 * w + x as u32) as usize;
            ink[i] = ink[i].max((c.min(1.0) * 255.0) as u8);
        }
    });
}

fn fill(buf: &mut [u8], w: u32, h: u32, x0: f32, y0: f32, x1: f32, y1: f32, v: u8) {
    let (x0, x1) = (x0.max(0.0) as u32, (x1.max(0.0) as u32).min(w));
    let (y0, y1) = (y0.max(0.0) as u32, (y1.max(0.0) as u32).min(h));
    for y in y0..y1 {
        for x in x0..x1 {
            buf[(y * w + x) as usize] = v;
        }
    }
}

fn draw_progress(l: &Layout, n: usize, font: &FontRef, ink: &mut [u8]) {
    let s = &l.settings;
    let (w, h) = s.page_size();
    let size = s.progress_size();
    let band_top = if s.progress == "top" { s.margin } else { h as f32 - s.margin - s.band() };
    let mid = (band_top + s.band() / 2.0).round();
    let total = l.pages.len();
    let ch = l.chapters.partition_point(|c| c.1 <= n).saturating_sub(1);
    let (cs, ce) = (l.chapters.get(ch).map_or(0, |c| c.1), l.chapters.get(ch + 1).map_or(total, |c| c.1));
    let text = match s.progress_text.as_str() {
        "percent" => format!("{}%", (n + 1) * 100 / total),
        "chapter" => format!("{}/{}", n + 1 - cs, ce - cs),
        "none" => String::new(),
        _ => format!("{}/{}", n + 1, total),
    };
    let face = rustybuzz::Face::from_slice(l.font, 0).expect("checked in font_bytes");
    let p = shape(&face, &text, &[], size, 100.0, false);
    let tw = p.total as f32 * p.scale;
    let tx = w as f32 - s.margin - tw;
    let px = PxScale::from(size * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0));
    for g in &p.glyphs {
        draw_glyph(font, g.id, px, tx + (g.x + g.dx) as f32 * p.scale, mid + size * 0.35 - g.dy as f32 * p.scale, ink, w, h);
    }
    let (x0, x1) = (s.margin, if text.is_empty() { w as f32 - s.margin } else { tx - size * 0.7 });
    let done = x0 + (x1 - x0) * (n + 1) as f32 / total as f32;
    fill(ink, w, h, x0, mid, x1, mid + 1.0, 255);
    fill(ink, w, h, x0, mid - 1.0, done, mid + 2.0, 255);
    for c in l.chapters.iter().skip(1) {
        let x = (x0 + (x1 - x0) * c.1 as f32 / total as f32).round();
        fill(ink, w, h, x, mid - 3.0, x + 1.0, mid + 4.0, 255);
    }
}

/// Floyd–Steinberg (or nearest) to 2 or 4 levels; text is never dithered, only images.
fn quantize_image(lum: &[u8], w: usize, h: usize, two_bit: bool, dither: bool) -> Vec<u8> {
    let near = |v: i32| -> i32 { if two_bit { (v + 42) / 85 * 85 } else if v >= 128 { 255 } else { 0 } };
    let mut e: Vec<i32> = lum.iter().map(|&v| v as i32).collect();
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let old = e[i].clamp(0, 255);
            let new = near(old);
            out[i] = new as u8;
            if dither {
                let err = old - new;
                if x + 1 < w {
                    e[i + 1] += err * 7 / 16;
                }
                if y + 1 < h {
                    if x > 0 {
                        e[i + w - 1] += err * 3 / 16;
                    }
                    e[i + w] += err * 5 / 16;
                    if x + 1 < w {
                        e[i + w + 1] += err / 16;
                    }
                }
            }
        }
    }
    out
}

fn blit_image(l: &Layout, src: &str, x: f32, y: f32, iw: f32, ih: f32, gray: &mut [u8]) {
    let s = &l.settings;
    let (w, h) = s.page_size();
    let Some(img) = read_entry(&l.epub, src).and_then(|b| image::load_from_memory(&b).ok()) else { return };
    let rgba = img.to_rgba8();
    // transparent areas composite onto white paper
    let luma = image::GrayImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let l = (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000;
        image::Luma([((l * a as u32 + 255 * (255 - a as u32)) / 255) as u8])
    });
    let (tw, th) = (iw.round().max(1.0) as u32, ih.round().max(1.0) as u32);
    let small = image::imageops::resize(&luma, tw, th, image::imageops::FilterType::CatmullRom);
    let q = quantize_image(small.as_raw(), tw as usize, th as usize, s.two_bit, s.dither);
    let (ox, oy) = (x.round() as i64, y.round() as i64);
    for yy in 0..th as i64 {
        for xx in 0..tw as i64 {
            let (gx, gy) = (ox + xx, oy + yy);
            if gx >= 0 && gy >= 0 && (gx as u32) < w && (gy as u32) < h {
                let i = (gy as u32 * w + gx as u32) as usize;
                gray[i] = gray[i].min(q[(yy * tw as i64 + xx) as usize]);
            }
        }
    }
}

/// (chapter, block) of the text line nearest to height `y` on page `n`, in the unrotated pixels of `render_page`.
pub fn hit(l: &Layout, n: usize, y: f32) -> Option<(usize, usize)> {
    l.pages.get(n)?
        .items
        .iter()
        .filter_map(|p| match p {
            Placed::Line(line) => {
                let Item::Text(t) = &l.shaped.items[line.item] else { return None };
                let mid = line.baseline - t.size * 0.35;
                Some(((mid - y).abs(), t.size, line.item))
            }
            _ => None,
        })
        .filter(|(d, size, _)| *d <= *size)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, _, item)| l.shaped.meta[item])
}

/// Page as laid out (before orientation), 255 = white, already quantized to 1 or 2 bits.
/// `overlay` marks lines that end in a TCC break (filled) or overflow (outlined) in the right margin.
pub fn render_page(l: &Layout, n: usize, overlay: bool) -> Vec<u8> {
    let s = &l.settings;
    let (w, h) = s.page_size();
    let font = FontRef::try_from_slice(l.font).expect("font parsed in layout");
    let height_per_em = font.height_unscaled() / font.units_per_em().unwrap_or(1000.0);
    let mut ink = vec![0u8; (w * h) as usize];
    let page = &l.pages[n];
    for placed in &page.items {
        let Placed::Line(line) = placed else { continue };
        let Item::Text(p) = &l.shaped.items[line.item] else { continue };
        let px = PxScale::from(p.size * height_per_em);
        let x0 = p.x_at(line.start);
        for (g, slot) in slots(p, line.start, line.end) {
            let gx = line.x + ((g.x - x0 + g.dx) as f32 + slot * line.extra) * p.scale;
            draw_glyph(&font, g.id, px, gx, line.baseline - g.dy as f32 * p.scale, &mut ink, w, h);
        }
    }
    if !page.cover && s.progress != "off" {
        draw_progress(l, n, &font, &mut ink);
    }
    let gamma = 1.0 / (1.0 + 0.5 * s.darkness.max(0.0));
    let lut: Vec<u8> = (0..256).map(|c| (255.0 * (c as f32 / 255.0).powf(gamma)).round() as u8).collect();
    let mut gray: Vec<u8> = ink
        .iter()
        .map(|&c| {
            let c = lut[c as usize];
            if s.two_bit { 255 - ((c as u16 + 42) / 85 * 85) as u8 } else if c >= 128 { 0 } else { 255 }
        })
        .collect();
    for placed in &page.items {
        if let Placed::Image { item, x, y, w: iw, h: ih } = placed {
            if let Item::Image { src, .. } = &l.shaped.items[*item] {
                blit_image(l, src, *x, *y, *iw, *ih, &mut gray);
            }
        }
    }
    if overlay {
        let x0 = w as f32 - s.margin + 3.0;
        for placed in &page.items {
            let Placed::Line(line) = placed else { continue };
            let Item::Text(p) = &l.shaped.items[line.item] else { continue };
            let (y0, y1) = (line.baseline - p.size * 0.7, line.baseline);
            match line.class {
                TCC => fill(&mut gray, w, h, x0, y0, x0 + 4.0, y1, 0),
                FORCED => {
                    fill(&mut gray, w, h, x0, y0, x0 + 5.0, y0 + 1.0, 0);
                    fill(&mut gray, w, h, x0, y1 - 1.0, x0 + 5.0, y1, 0);
                    fill(&mut gray, w, h, x0, y0, x0 + 1.0, y1, 0);
                    fill(&mut gray, w, h, x0 + 4.0, y0, x0 + 5.0, y1, 0);
                }
                _ => {}
            }
        }
    }
    if s.dark_mode {
        gray.iter_mut().for_each(|g| *g = 255 - *g);
    }
    gray
}

/// Clockwise rotation of a w×h buffer.
pub fn rotate(g: &[u8], w: u32, h: u32, deg: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut d = vec![0u8; w * h];
    match deg {
        90 => (0..h).for_each(|y| (0..w).for_each(|x| d[x * h + (h - 1 - y)] = g[y * w + x])),
        180 => d.iter_mut().zip(g.iter().rev()).for_each(|(d, &s)| *d = s),
        270 => (0..h).for_each(|y| (0..w).for_each(|x| d[(w - 1 - x) * h + y] = g[y * w + x])),
        _ => d.copy_from_slice(g),
    }
    d
}

/// One page encoded for the device (orientation applied).
pub fn encode_page(l: &Layout, n: usize) -> Vec<u8> {
    let s = &l.settings;
    let (pw, ph) = s.page_size();
    let g = rotate(&render_page(l, n, false), pw, ph, s.orientation);
    let (dw, dh) = s.device_size();
    if s.two_bit { xtc::xth(&g, dw, dh) } else { xtc::xtg(&g, dw, dh) }
}

pub fn export(ir: &Ir, l: &Layout, out: &mut impl Write) -> io::Result<()> {
    let (w, h) = l.settings.device_size();
    let n = l.pages.len();
    let chapters: Vec<(String, u16, u16)> = l
        .chapters
        .iter()
        .enumerate()
        .map(|(i, (t, s))| {
            let end = l.chapters.get(i + 1).map_or(n, |c| c.1).saturating_sub(1).max(*s);
            (t.clone(), *s as u16, end as u16)
        })
        .collect();
    let cover_page = if l.pages.first().is_some_and(|p| p.cover) { 0 } else { 0xFFFF };
    let meta = xtc::Meta { title: &ir.title, author: &ir.author, lang: &ir.lang, chapters: &chapters, cover_page };
    let mut ready: VecDeque<Vec<u8>> = VecDeque::new();
    xtc::write_xtc(out, w, h, l.settings.two_bit, n, &meta, |i| {
        if ready.is_empty() {
            // render a batch in parallel, write in order
            ready = (i..(i + 32).min(n)).into_par_iter().map(|j| encode_page(l, j)).collect::<Vec<_>>().into();
        }
        ready.pop_front().unwrap()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &str = r"C:\Windows\Fonts\LeelawUI.ttf";

    pub fn settings(two_bit: bool) -> Settings {
        Settings {
            device: "x4".into(),
            font_path: FONT.into(),
            font_size: 24.0,
            line_height: 160.0,
            margin: 16.0,
            align: "justify".into(),
            word_spacing: 100.0,
            darkness: 1.0,
            two_bit,
            dither: true,
            orientation: 0,
            dark_mode: false,
            full_bleed_cover: true,
            progress: "bottom".into(),
            progress_text: "page".into(),
            word_penalty: 20.0,
            tcc_penalty: 600.0,
        }
    }

    fn is_mark(c: char) -> bool {
        matches!(c as u32, 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E | 0x0E46 | 0x0E2F)
    }

    /// `EPUB2XTC_IR=ir.json [EPUB2XTC_EPUB=book.epub] cargo test e2e -- --ignored`: real IR → XTCH + page dumps.
    #[test]
    #[ignore]
    fn e2e_from_ir() {
        let path = std::env::var("EPUB2XTC_IR").unwrap();
        let epub = std::env::var("EPUB2XTC_EPUB").unwrap_or_default();
        let ir: Ir = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let images = image_sizes(&epub, &ir);
        let t = std::time::Instant::now();
        let size: f32 = std::env::var("EPUB2XTC_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(24.0);
        let l = layout(&ir, &images, &epub, &Settings { font_size: size, ..settings(true) }, None).unwrap();
        let t_layout = t.elapsed();
        let t2 = std::time::Instant::now();
        let l = layout(&ir, &images, &epub, &Settings { margin: 20.0, font_size: size, ..settings(true) }, Some(l)).unwrap();
        println!("report: {} lines, space {} word {} tcc {} forced {}", l.report.lines, l.report.space, l.report.word, l.report.tcc, l.report.forced);
        for (p, c, snip) in l.report.samples.iter().take(5) {
            println!("  page {} class {c}: {snip}", p + 1);
        }
        let t_relayout = t2.elapsed();
        for placed in l.pages.iter().flat_map(|p| &p.items) {
            if let Placed::Line(line) = placed {
                let Item::Text(p) = &l.shaped.items[line.item] else { continue };
                let c = p.text[line.start..].chars().next().unwrap();
                assert!(!is_mark(c), "line starts with {c}");
            }
        }
        let mut out = Vec::new();
        export(&ir, &l, &mut out).unwrap();
        println!("pages={} images={} layout={:?} relayout={:?} total={:?} bytes={}", l.pages.len(), images.len(), t_layout, t_relayout, t.elapsed(), out.len());
        std::fs::write(format!("{path}.xtch"), &out).unwrap();
        for n in [0, 1, l.pages.len() - 1] {
            std::fs::write(format!("{path}.p{n}.gray"), render_page(&l, n, true)).unwrap();
        }
    }

    #[test]
    fn breaks_only_at_candidates_and_exports() {
        if !std::path::Path::new(FONT).exists() {
            return;
        }
        // "ที่|โรง|พยาบาล|กำลัง|เก็บ|น้ำ" repeated: word breaks only, no TCC candidates.
        let word = ["ที่", "โรง", "พยาบาล", "กำลัง", "เก็บ", "น้ำ"];
        let mut text = String::new();
        let mut b = Vec::new();
        for i in 0..60 {
            if i > 0 {
                b.push((text.chars().count(), WORD));
            }
            text.push_str(word[i % word.len()]);
        }
        let ir = Ir {
            title: "ทดสอบ".into(),
            author: "a".into(),
            lang: "th".into(),
            issues: Default::default(),
            chapters: vec![Chapter {
                title: "บท".into(),
                blocks: (0..30).map(|_| Block { k: "p".into(), t: text.clone(), b: b.clone(), src: String::new() }).collect(),
            }],
        };
        let allowed: Vec<usize> = std::iter::once(0).chain(b.iter().map(|&(c, _)| text.char_indices().nth(c).unwrap().0)).collect();
        for (two_bit, orientation, align) in [(false, 0, "justify"), (true, 90, "center"), (true, 270, "right")] {
            let s = Settings { orientation, align: align.into(), ..settings(two_bit) };
            let l = layout(&ir, &HashMap::new(), "", &s, None).unwrap();
            assert!(l.pages.len() > 1);
            assert_eq!(l.report.lines, l.report.space + l.report.word + l.report.tcc + l.report.forced + l.report.para_end);
            for placed in l.pages.iter().flat_map(|p| &p.items) {
                if let Placed::Line(line) = placed {
                    assert!(allowed.contains(&line.start), "line starts at non-candidate {}", line.start);
                }
            }
            let mut out = Vec::new();
            export(&ir, &l, &mut out).unwrap();
            assert_eq!(&out[..4], if two_bit { b"XTCH" } else { b"XTC\0" });
            let pages = u16::from_le_bytes([out[6], out[7]]) as usize;
            assert_eq!(pages, l.pages.len());
            let data_off = u64::from_le_bytes(out[0x20..0x28].try_into().unwrap()) as usize;
            assert_eq!(out.len(), data_off + pages * xtc::page_len(480, 800, two_bit));
            assert!(render_page(&l, 0, true).iter().any(|&g| g < 128), "page 0 has ink");
            let Some(Placed::Line(first)) = l.pages[1].items.first() else { panic!("page 1 starts with text") };
            assert_eq!(hit(&l, 1, first.baseline - 5.0), Some(l.shaped.meta[first.item]));
            assert_eq!(hit(&l, 1, -500.0), None);
        }
    }

    #[test]
    fn rotate_and_dither() {
        // row "ab" rotated clockwise becomes column a-over-b
        assert_eq!(rotate(&[1, 2], 2, 1, 90), vec![1, 2]);
        assert_eq!(rotate(&[1, 2, 3, 4, 5, 6], 3, 2, 90), vec![4, 1, 5, 2, 6, 3]);
        assert_eq!(rotate(&rotate(&[1, 2, 3, 4, 5, 6], 3, 2, 90), 2, 3, 270), vec![1, 2, 3, 4, 5, 6]);
        let mid = vec![128u8; 64];
        let q = quantize_image(&mid, 8, 8, false, true);
        assert!(q.iter().all(|&v| v == 0 || v == 255));
        let blacks = q.iter().filter(|&&v| v == 0).count();
        assert!((24..=40).contains(&blacks), "50% gray dithers to ~half black, got {blacks}");
        assert!(quantize_image(&mid, 8, 8, true, false).iter().all(|&v| v == 170));
    }
}
