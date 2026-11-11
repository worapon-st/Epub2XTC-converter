//! Typesetter: shape paragraphs (rustybuzz), choose breaks over the whole paragraph
//! using the penalties Python assigned (word cheap, TCC costly, everything else forbidden),
//! paginate, and rasterize (ab_glyph).
use ab_glyph::{point, Font as _, FontRef, GlyphId, PxScale};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{self, Write};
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
    pub k: String,
    pub t: String,
    /// (char offset where a new line may start, penalty)
    pub b: Vec<(usize, i32)>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub device: String,
    pub font_path: String,
    pub font_size: f32,
    pub line_height: f32,
    pub margin: f32,
    pub justify: bool,
    pub two_bit: bool,
}

impl Settings {
    pub fn size(&self) -> (u32, u32) {
        match self.device.as_str() {
            "x3" => (528, 792),
            _ => (480, 800), // x4, x4pro share the panel
        }
    }
}

/// Justify spreads slack over every cluster start (Thai-style distributed), a space counting this many slots.
/// Gaps only at Thai word boundaries read as real spaces, which change meaning in Thai.
const SPACE_SLOTS: f32 = 4.0;
/// Cap per slot, in em; lines needing more stay ragged.
const MAX_SLOT_EM: f32 = 0.12;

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
    cands: Vec<(usize, i32)>, // byte offset, penalty
    size: f32,
    scale: f32, // px per font unit
}

impl Para {
    fn x_at(&self, byte: usize) -> i32 {
        let i = self.glyphs.partition_point(|g| g.cluster < byte);
        self.glyphs.get(i).map_or(self.total, |g| g.x)
    }
}

pub struct Line {
    para: usize,
    start: usize,
    end: usize,
    extra: f32, // font units added at each gap
    baseline: f32,
}

pub struct Layout {
    pub settings: Settings,
    font: &'static [u8],
    paras: Vec<Para>,
    pub pages: Vec<Vec<Line>>,
    pub chapters: Vec<(String, usize)>,
}

fn font_bytes(path: &str) -> Result<&'static [u8], String> {
    static CACHE: OnceLock<Mutex<HashMap<String, &'static [u8]>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some(b) = cache.get(path) {
        return Ok(b);
    }
    // shortcut: each distinct font file is leaked once to get 'static borrows; fine for a few fonts
    let data: &'static [u8] = Box::leak(std::fs::read(path).map_err(|e| format!("font {path}: {e}"))?.into_boxed_slice());
    cache.insert(path.to_string(), data);
    Ok(data)
}

fn shape(face: &rustybuzz::Face, b: &Block, size: f32) -> Para {
    let mut buf = rustybuzz::UnicodeBuffer::new();
    buf.push_str(&b.t);
    buf.guess_segment_properties();
    let out = rustybuzz::shape(face, &[], buf);
    let mut x = 0;
    let glyphs = out
        .glyph_infos()
        .iter()
        .zip(out.glyph_positions())
        .map(|(i, p)| {
            let g = Glyph { id: i.glyph_id as u16, cluster: i.cluster as usize, x, dx: p.x_offset, dy: p.y_offset };
            x += p.x_advance;
            g
        })
        .collect();
    let bytes: Vec<usize> = b.t.char_indices().map(|(i, _)| i).collect();
    let cands = b.b.iter().filter_map(|&(c, p)| bytes.get(c).map(|&i| (i, p))).collect();
    Para { text: b.t.clone(), glyphs, total: x, cands, size, scale: size / face.units_per_em() as f32 }
}

fn trim(text: &str, start: usize, end: usize) -> (usize, usize) {
    let s = &text[start..end];
    let a = start + s.len() - s.trim_start_matches(' ').len();
    (a, (start + s.trim_end_matches(' ').len()).max(a))
}

/// Minimum total cost over the paragraph: ragged badness + break penalties.
/// Returns trimmed (start, end, justify extra) per line.
fn break_lines(p: &Para, width: f32, justify: bool) -> Vec<(usize, usize, f32)> {
    let len = p.text.len();
    let mut pts = vec![(0usize, 0i32)];
    pts.extend(p.cands.iter().copied().filter(|&(b, _)| b > 0 && b < len));
    pts.push((len, 0));
    let n = pts.len();
    let (mut best, mut from) = (vec![f64::INFINITY; n], vec![0usize; n]);
    best[0] = 0.0;
    let width = width as f64;
    for i in 1..n {
        for j in (0..i).rev() {
            let (s, e) = trim(&p.text, pts[j].0, pts[i].0);
            let w = (p.x_at(e) - p.x_at(s)) as f64;
            let over = w > width;
            if over && j < i - 1 {
                break; // widths only grow as j moves left
            }
            let fit = if over {
                1e9 + w // an unbreakable run wider than the line: allowed only as a last resort
            } else if i == n - 1 {
                0.0
            } else {
                let r = (width - w) / width;
                r * r * 1000.0
            };
            let cost = best[j] + fit + pts[i].1 as f64;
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
    idx.windows(2)
        .map(|ij| {
            let (s, e) = trim(&p.text, pts[ij[0]].0, pts[ij[1]].0);
            let mut extra = 0.0;
            if justify && ij[1] != n - 1 {
                let n_slots = slots(p, s, e).last().map_or(0.0, |(_, a)| a);
                let slack = width as f32 - (p.x_at(e) - p.x_at(s)) as f32;
                if n_slots > 0.0 && slack > 0.0 && slack / n_slots <= max_slot {
                    extra = slack / n_slots;
                }
            }
            (s, e, extra)
        })
        .collect()
}

pub fn layout(ir: &Ir, s: &Settings) -> Result<Layout, String> {
    let font = font_bytes(&s.font_path)?;
    let face = rustybuzz::Face::from_slice(font, 0).ok_or("cannot parse font")?;
    let upem = face.units_per_em() as f32;
    let (asc, desc) = (face.ascender() as f32, face.descender() as f32);
    let (w, h) = s.size();
    let (top, bottom, line_w) = (s.margin, h as f32 - s.margin, w as f32 - 2.0 * s.margin);
    if line_w < s.font_size * 2.0 {
        return Err("margins too large for this font size".into());
    }

    let (mut paras, mut pages, mut chapters) = (Vec::new(), vec![Vec::new()], Vec::new());
    let mut y = top;
    for ch in &ir.chapters {
        if !pages.last().unwrap().is_empty() {
            pages.push(Vec::new());
            y = top;
        }
        chapters.push((ch.title.clone(), pages.len() - 1));
        for b in &ch.blocks {
            let heading = b.k == "h";
            let size = if heading { s.font_size * 1.3 } else { s.font_size };
            let advance = size * s.line_height / 100.0;
            let para = shape(&face, b, size);
            let lines = break_lines(&para, line_w / para.scale, s.justify && !heading);
            let idx = paras.len();
            paras.push(para);
            for (start, end, extra) in lines {
                if y + advance > bottom && !pages.last().unwrap().is_empty() {
                    pages.push(Vec::new());
                    y = top;
                }
                let baseline = y + (advance - (asc - desc) * size / upem) / 2.0 + asc * size / upem;
                pages.last_mut().unwrap().push(Line { para: idx, start, end, extra, baseline });
                y += advance;
            }
            y += advance * if heading { 0.6 } else { 0.25 };
        }
    }
    Ok(Layout { settings: s.clone(), font, paras, pages, chapters })
}

/// Device-ready grayscale (255 = white), already quantized to 1 or 2 bits.
pub fn page_gray(l: &Layout, page: usize) -> Vec<u8> {
    let font = FontRef::try_from_slice(l.font).expect("font parsed in layout");
    let (w, h) = l.settings.size();
    let mut ink = vec![0u8; (w * h) as usize];
    let height_per_em = font.height_unscaled() / font.units_per_em().unwrap_or(1000.0);
    for line in &l.pages[page] {
        let p = &l.paras[line.para];
        let px = PxScale::from(p.size * height_per_em);
        let x0 = p.x_at(line.start);
        for (g, slot) in slots(p, line.start, line.end) {
            let shift = slot * line.extra;
            let gx = l.settings.margin + ((g.x - x0 + g.dx) as f32 + shift) * p.scale;
            let gy = line.baseline - g.dy as f32 * p.scale;
            let Some(o) = font.outline_glyph(GlyphId(g.id).with_scale_and_position(px, point(gx, gy))) else { continue };
            let bb = o.px_bounds();
            o.draw(|x, y, c| {
                let (x, y) = (bb.min.x as i32 + x as i32, bb.min.y as i32 + y as i32);
                if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
                    let i = (y as u32 * w + x as u32) as usize;
                    ink[i] = ink[i].max((c.min(1.0) * 255.0) as u8);
                }
            });
        }
    }
    let two_bit = l.settings.two_bit;
    ink.iter()
        .map(|&c| match two_bit {
            true => 255 - ((c as u16 + 42) / 85 * 85) as u8,
            false if c >= 100 => 0, // below 50% so thin Thai strokes survive 1-bit
            false => 255,
        })
        .collect()
}

pub fn export(ir: &Ir, l: &Layout, out: &mut impl Write) -> io::Result<()> {
    let (w, h) = l.settings.size();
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
    let meta = xtc::Meta { title: &ir.title, author: &ir.author, lang: &ir.lang, chapters: &chapters };
    let two_bit = l.settings.two_bit;
    xtc::write_xtc(out, w, h, two_bit, n, &meta, |i| {
        let g = page_gray(l, i);
        if two_bit { xtc::xth(&g, w, h) } else { xtc::xtg(&g, w, h) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &str = r"C:\Windows\Fonts\LeelawUI.ttf";

    fn settings(two_bit: bool) -> Settings {
        Settings { device: "x4".into(), font_path: FONT.into(), font_size: 24.0, line_height: 160.0, margin: 16.0, justify: true, two_bit }
    }

    /// `EPUB2XTC_IR=ir.json cargo test e2e -- --ignored`: real IR from Python → XTCH + page 0 gray dump.
    #[test]
    #[ignore]
    fn e2e_from_ir() {
        let path = std::env::var("EPUB2XTC_IR").unwrap();
        let ir: Ir = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let t = std::time::Instant::now();
        let l = layout(&ir, &settings(true)).unwrap();
        let t_layout = t.elapsed();
        for line in l.pages.iter().flatten() {
            let c = l.paras[line.para].text[line.start..].chars().next().unwrap();
            assert!(!matches!(c, '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}'..='\u{0E4E}' | 'ๆ' | 'ฯ'), "line starts with {c}");
        }
        let mut out = Vec::new();
        export(&ir, &l, &mut out).unwrap();
        println!("pages={} layout={:?} total={:?} bytes={}", l.pages.len(), t_layout, t.elapsed(), out.len());
        std::fs::write(format!("{path}.xtch"), &out).unwrap();
        std::fs::write(format!("{path}.p0.gray"), page_gray(&l, 0)).unwrap();
    }

    #[test]
    fn breaks_only_at_candidates_and_exports() {
        if !std::path::Path::new(FONT).exists() {
            return;
        }
        // "ที่|โรง|พยาบาล|กำลัง|เก็บ|น้ำ " repeated: word breaks only, no TCC candidates.
        let word = ["ที่", "โรง", "พยาบาล", "กำลัง", "เก็บ", "น้ำ"];
        let mut text = String::new();
        let mut b = Vec::new();
        for i in 0..60 {
            if i > 0 {
                b.push((text.chars().count(), 20));
            }
            text.push_str(word[i % word.len()]);
        }
        let ir = Ir {
            title: "ทดสอบ".into(),
            author: "a".into(),
            lang: "th".into(),
            issues: Default::default(),
            chapters: vec![Chapter { title: "บท".into(), blocks: (0..30).map(|_| Block { k: "p".into(), t: text.clone(), b: b.clone() }).collect() }],
        };
        let allowed: Vec<usize> = std::iter::once(0)
            .chain(b.iter().map(|&(c, _)| text.char_indices().nth(c).unwrap().0))
            .collect();
        for two_bit in [false, true] {
            let l = layout(&ir, &settings(two_bit)).unwrap();
            assert!(l.pages.len() > 1);
            for line in l.pages.iter().flatten() {
                assert!(allowed.contains(&line.start), "line starts at non-candidate {}", line.start);
            }
            let mut out = Vec::new();
            export(&ir, &l, &mut out).unwrap();
            assert_eq!(&out[..4], if two_bit { b"XTCH" } else { b"XTC\0" });
            let pages = u16::from_le_bytes([out[6], out[7]]) as usize;
            assert_eq!(pages, l.pages.len());
            let data_off = u64::from_le_bytes(out[0x20..0x28].try_into().unwrap()) as usize;
            assert_eq!(out.len(), data_off + pages * xtc::page_len(480, 800, two_bit));
            assert!(page_gray(&l, 0).iter().any(|&g| g < 128), "page 0 has ink");
        }
    }
}
