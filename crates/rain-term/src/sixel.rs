//! Sixel decoder. Ghostty's engine has no Sixel support, so Rain decodes the
//! image and hands it over as Kitty graphics.

use image::{Rgba, RgbaImage};

const MAX_SIDE: usize = 10_000;
const MAX_PIXELS: usize = 40_000_000;

/// The VT340's 16 default colours, as percentages.
const DEFAULT_COLORS: [[u32; 3]; 16] = [
    [0, 0, 0],
    [20, 20, 80],
    [80, 13, 13],
    [20, 80, 20],
    [80, 20, 80],
    [20, 80, 80],
    [80, 80, 20],
    [53, 53, 53],
    [26, 26, 26],
    [33, 33, 60],
    [60, 26, 26],
    [33, 60, 33],
    [60, 33, 60],
    [33, 60, 60],
    [60, 60, 33],
    [80, 80, 80],
];

fn percent(value: u32) -> u8 {
    ((value.min(100) * 255 + 50) / 100) as u8
}

/// DEC's HLS puts blue at 0 degrees, red at 120 and green at 240.
fn hls(h: u32, l: u32, s: u32) -> [u8; 3] {
    let h = ((h % 360 + 240) % 360) as f32 / 60.0;
    let l = l.min(100) as f32 / 100.0;
    let s = s.min(100) as f32 / 100.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + m) * 255.0).round() as u8)
}

/// Growable RGBA canvas. Rows are stored at the current stride.
struct Canvas {
    pixels: Vec<[u8; 4]>,
    stride: usize,
    rows: usize,
    width: usize,
    height: usize,
    fill: [u8; 4],
}

impl Canvas {
    fn ensure(&mut self, width: usize, height: usize) -> bool {
        if width > MAX_SIDE || height > MAX_SIDE {
            return false;
        }
        if width > self.stride || height > self.rows {
            let stride = if width > self.stride { width.next_power_of_two().max(64) } else { self.stride };
            let rows = if height > self.rows { height.next_power_of_two().max(64) } else { self.rows };
            if stride * rows > MAX_PIXELS * 4 {
                return false;
            }
            let mut next = vec![self.fill; stride * rows];
            for y in 0..self.height {
                let from = y * self.stride;
                next[y * stride..y * stride + self.width]
                    .copy_from_slice(&self.pixels[from..from + self.width]);
            }
            self.pixels = next;
            self.stride = stride;
            self.rows = rows;
        }
        self.width = self.width.max(width);
        self.height = self.height.max(height);
        true
    }
}

struct Numbers<'a> {
    data: &'a [u8],
    at: usize,
}

impl Numbers<'_> {
    /// Reads `n;n;n`. Missing numbers are zero.
    fn read(&mut self) -> Vec<u32> {
        let mut out = vec![0u32];
        while let Some(&b) = self.data.get(self.at) {
            match b {
                b'0'..=b'9' => {
                    let last = out.last_mut().expect("never empty");
                    *last = last.saturating_mul(10).saturating_add(u32::from(b - b'0'));
                }
                b';' if out.len() < 8 => out.push(0),
                _ => break,
            }
            self.at += 1;
        }
        out
    }
}

/// Decodes the body of a Sixel DCS. `background` fills unset pixels unless the
/// image asked for transparency.
pub fn decode(params: &[u8], data: &[u8], background: [u8; 3]) -> Option<RgbaImage> {
    let header = Numbers { data: params, at: 0 }.read();
    let transparent = header.get(1) == Some(&1);
    let fill = if transparent { [0, 0, 0, 0] } else { [background[0], background[1], background[2], 255] };
    let mut palette = vec![[0u8, 0, 0, 255]; 256];
    for (slot, color) in palette.iter_mut().zip(DEFAULT_COLORS) {
        *slot = [percent(color[0]), percent(color[1]), percent(color[2]), 255];
    }

    let mut canvas = Canvas { pixels: Vec::new(), stride: 0, rows: 0, width: 0, height: 0, fill };
    let mut color = 0usize;
    let (mut x, mut y) = (0usize, 0usize);
    let mut declared = None;
    let mut numbers = Numbers { data, at: 0 };
    let mut repeat = 1usize;

    while let Some(&byte) = data.get(numbers.at) {
        numbers.at += 1;
        match byte {
            b'"' => {
                let raster = numbers.read();
                if let [_, _, w, h, ..] = raster[..]
                    && w > 0
                    && h > 0
                {
                    declared = Some((w as usize, h as usize));
                    if !canvas.ensure(w as usize, h as usize) {
                        return None;
                    }
                }
            }
            b'#' => {
                let spec = numbers.read();
                color = spec[0] as usize % palette.len();
                if let [_, space, a, b, c] = spec[..] {
                    let rgb = match space {
                        1 => hls(a, b, c),
                        _ => [percent(a), percent(b), percent(c)],
                    };
                    palette[color] = [rgb[0], rgb[1], rgb[2], 255];
                }
            }
            b'!' => repeat = (numbers.read()[0] as usize).clamp(1, MAX_SIDE),
            b'$' => x = 0,
            b'-' => {
                x = 0;
                y += 6;
            }
            b'?'..=b'~' => {
                let bits = byte - b'?';
                let run = std::mem::replace(&mut repeat, 1);
                if bits != 0 {
                    let depth = 8 - bits.leading_zeros() as usize;
                    if !canvas.ensure(x + run, y + depth) {
                        return None;
                    }
                    for bit in (0..6).filter(|bit| bits & (1 << bit) != 0) {
                        let start = (y + bit) * canvas.stride + x;
                        canvas.pixels[start..start + run].fill(palette[color]);
                    }
                }
                x += run;
            }
            _ => {}
        }
    }

    // Data can overshoot the declared height because bands are 6 pixels tall.
    let (width, height) = match declared {
        Some((w, h)) => (canvas.width.max(w), h),
        None => (canvas.width, canvas.height),
    };
    if width == 0 || height == 0 || width * height > MAX_PIXELS {
        return None;
    }
    Some(RgbaImage::from_fn(width as u32, height as u32, |px, py| {
        Rgba(canvas.pixels[py as usize * canvas.stride + px as usize])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_spec_example() {
        // "HI" from the VT330/VT340 manual: 14 columns, two 6-pixel bands.
        let data = b"#0;2;0;0;0#1;2;100;100;0#2;2;0;100;0\
            #1~~@@vv@@~~@@~~$#2??}}GG}}??}}??-#1!14@";
        let image = decode(b"", data, [9, 9, 9]).unwrap();
        assert_eq!(image.dimensions(), (14, 7));
        assert_eq!(image.get_pixel(0, 0).0, [255, 255, 0, 255]);
        assert_eq!(image.get_pixel(2, 1).0, [0, 255, 0, 255]);
        assert_eq!(image.get_pixel(13, 6).0, [255, 255, 0, 255]);
    }

    #[test]
    fn raster_size_crops_the_last_band() {
        let image = decode(b"0;1", b"\"1;1;3;4#1;2;100;0;0!3~", [0, 0, 0]).unwrap();
        assert_eq!(image.dimensions(), (3, 4));
        assert_eq!(image.get_pixel(2, 3).0, [255, 0, 0, 255]);
    }

    #[test]
    fn unset_pixels_follow_the_background_mode() {
        let data = b"\"1;1;2;6#1;2;100;0;0~";
        assert_eq!(decode(b"0;1", data, [1, 2, 3]).unwrap().get_pixel(1, 0).0, [0, 0, 0, 0]);
        assert_eq!(decode(b"0;0", data, [1, 2, 3]).unwrap().get_pixel(1, 0).0, [1, 2, 3, 255]);
    }

    #[test]
    fn hls_matches_dec_hue_angles() {
        assert_eq!(hls(0, 50, 100), [0, 0, 255]);
        assert_eq!(hls(120, 50, 100), [255, 0, 0]);
        assert_eq!(hls(240, 50, 100), [0, 255, 0]);
    }

    #[test]
    fn rejects_empty_and_oversized_images() {
        assert!(decode(b"", b"", [0; 3]).is_none());
        assert!(decode(b"", b"\"1;1;99999;99999~", [0; 3]).is_none());
        assert!(decode(b"", b"!9999~!9999~", [0; 3]).is_none());
    }
}
