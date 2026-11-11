//! XTG / XTH page and XTC / XTCH container writers (little-endian).
//! Layout follows the community spec (gist CrazyCoder/b125f26d…); unverified against hardware.
use std::io::{self, Write};

fn page_header(magic: &[u8; 4], w: u32, h: u32, len: usize) -> Vec<u8> {
    let mut v = magic.to_vec();
    v.extend((w as u16).to_le_bytes());
    v.extend((h as u16).to_le_bytes());
    v.extend([0, 0]); // colorMode, compression
    v.extend((len as u32).to_le_bytes());
    v.extend([0u8; 8]); // optional md5
    v
}

/// 1-bit, row-major, MSB = leftmost pixel, 1 = white.
pub fn xtg(gray: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (w, stride) = (w as usize, w.div_ceil(8) as usize);
    let mut data = vec![0u8; stride * h as usize];
    for (i, &g) in gray.iter().enumerate() {
        if g >= 128 {
            data[(i / w) * stride + (i % w) / 8] |= 0x80 >> (i % w % 8);
        }
    }
    [page_header(b"XTG\0", w as u32, h, data.len()), data].concat()
}

/// 2-bit, two bit planes, column-major with columns right→left, MSB = top pixel.
/// Codes: 0 white, 1 dark gray, 2 light gray, 3 black.
pub fn xth(gray: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (w, col) = (w as usize, h.div_ceil(8) as usize);
    let plane = w * col;
    let mut data = vec![0u8; plane * 2];
    for (i, &g) in gray.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        let code = [0u8, 2, 1, 3][((255 - g as u16 + 42) / 85) as usize];
        let (byte, bit) = ((w - 1 - x) * col + y / 8, 0x80 >> (y % 8));
        if code & 2 != 0 {
            data[byte] |= bit;
        }
        if code & 1 != 0 {
            data[plane + byte] |= bit;
        }
    }
    [page_header(b"XTH\0", w as u32, h, data.len()), data].concat()
}

pub fn page_len(w: u32, h: u32, two_bit: bool) -> usize {
    22 + if two_bit { w as usize * h.div_ceil(8) as usize * 2 } else { w.div_ceil(8) as usize * h as usize }
}

/// NUL-padded UTF-8, cut on a char boundary so Thai never ends in a broken sequence.
fn fixed(s: &str, n: usize) -> Vec<u8> {
    let mut end = s.len().min(n - 1);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut v = s.as_bytes()[..end].to_vec();
    v.resize(n, 0);
    v
}

pub struct Meta<'a> {
    pub title: &'a str,
    pub author: &'a str,
    pub lang: &'a str,
    pub chapters: &'a [(String, u16, u16)],
    pub cover_page: u16, // 0xFFFF = none
}

/// Streams the container; `page(i)` returns one encoded XTG/XTH page.
pub fn write_xtc(
    out: &mut impl Write,
    w: u32,
    h: u32,
    two_bit: bool,
    pages: usize,
    meta: &Meta,
    mut page: impl FnMut(usize) -> Vec<u8>,
) -> io::Result<()> {
    let pc: u16 = pages.try_into().map_err(|_| io::Error::other("more than 65535 pages"))?;
    let plen = page_len(w, h, two_bit) as u64;
    let meta_off = 56u64;
    let chap_off = meta_off + 256;
    let idx_off = chap_off + 96 * meta.chapters.len() as u64;
    let data_off = idx_off + 16 * pc as u64;

    let mut v = if two_bit { b"XTCH".to_vec() } else { b"XTC\0".to_vec() };
    v.extend(0x0100u16.to_le_bytes());
    v.extend(pc.to_le_bytes());
    v.extend([0, 1, 0, !meta.chapters.is_empty() as u8]); // readDirection, hasMetadata, hasThumbnails, hasChapters
    v.extend(0u32.to_le_bytes()); // currentPage
    for off in [meta_off, idx_off, data_off, 0, chap_off] {
        v.extend(off.to_le_bytes());
    }

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32);
    v.extend(fixed(meta.title, 128));
    v.extend(fixed(meta.author, 64));
    v.extend(fixed("EPUB2XTC", 32));
    v.extend(fixed(meta.lang, 16));
    v.extend(now.to_le_bytes());
    v.extend(meta.cover_page.to_le_bytes());
    v.extend((meta.chapters.len() as u16).to_le_bytes());
    v.extend([0u8; 8]);

    for (name, start, end) in meta.chapters {
        v.extend(fixed(name, 80));
        v.extend(start.to_le_bytes());
        v.extend(end.to_le_bytes());
        v.extend([0u8; 12]);
    }
    for i in 0..pc as u64 {
        v.extend((data_off + i * plen).to_le_bytes());
        v.extend((plen as u32).to_le_bytes());
        v.extend((w as u16).to_le_bytes());
        v.extend((h as u16).to_le_bytes());
    }
    debug_assert_eq!(v.len() as u64, data_off);
    out.write_all(&v)?;
    for i in 0..pages {
        let p = page(i);
        assert_eq!(p.len() as u64, plen, "page size must match the index");
        out.write_all(&p)?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xtg_bits() {
        // 10x2: first row white except pixel 0, second row black.
        let mut g = vec![255u8; 10];
        g[0] = 0;
        g.extend([0u8; 10]);
        let p = xtg(&g, 10, 2);
        assert_eq!(&p[..4], b"XTG\0");
        assert_eq!(p.len(), 22 + 4);
        assert_eq!(&p[22..], &[0x7F, 0xC0, 0x00, 0x00]);
    }

    #[test]
    fn xth_planes() {
        // 2x8: right column black, left column light gray at top pixel only.
        let mut g = vec![255u8; 16];
        for y in 0..8 {
            g[y * 2 + 1] = 0;
        }
        g[0] = 170;
        let p = xth(&g, 2, 8);
        assert_eq!(&p[..4], b"XTH\0");
        // column order right→left: byte0 = x=1, byte1 = x=0
        assert_eq!(&p[22..24], &[0xFF, 0x80]); // high plane: black + light gray (code 2)
        assert_eq!(&p[24..26], &[0xFF, 0x00]); // low plane: black only
    }

    #[test]
    fn fixed_cuts_on_char_boundary() {
        let v = fixed("ภาษาไทย", 5); // 3-byte chars: only one fits in 4 bytes
        assert_eq!(&v, &[0xE0, 0xB8, 0xA0, 0, 0]);
    }
}
