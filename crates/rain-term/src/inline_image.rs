//! iTerm2 inline images (`OSC 1337 ; File=`) and the step that turns any
//! decoded image into Kitty graphics commands for Ghostty's engine.

use std::io::Cursor;

use base64::{Engine, engine::general_purpose::STANDARD, engine::general_purpose::STANDARD_NO_PAD};
use image::{DynamicImage, ImageReader, RgbaImage, imageops::FilterType};

/// Size of the pane an image is placed in.
#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u32,
    pub cell_height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Length {
    Auto,
    Cells(u32),
    Pixels(u32),
    Percent(u32),
}

impl Length {
    fn parse(value: &str) -> Self {
        let number = |text: &str| text.parse::<u32>().ok().filter(|n| *n > 0);
        if let Some(px) = value.strip_suffix("px") {
            number(px).map_or(Self::Auto, Self::Pixels)
        } else if let Some(percent) = value.strip_suffix('%') {
            number(percent).map_or(Self::Auto, Self::Percent)
        } else {
            number(value).map_or(Self::Auto, Self::Cells)
        }
    }

    fn to_pixels(self, cell: u32, cells: u32) -> Option<f64> {
        match self {
            Self::Auto => None,
            Self::Cells(n) => Some(f64::from(n) * f64::from(cell)),
            Self::Pixels(n) => Some(f64::from(n)),
            Self::Percent(n) => Some(f64::from(cells) * f64::from(cell) * f64::from(n) / 100.0),
        }
    }
}

#[derive(Debug, Clone)]
struct Arguments {
    inline: bool,
    width: Length,
    height: Length,
    keep_aspect: bool,
}

impl Arguments {
    fn parse(text: &str) -> Self {
        let mut out = Self { inline: false, width: Length::Auto, height: Length::Auto, keep_aspect: true };
        for (key, value) in text.split(';').filter_map(|pair| pair.split_once('=')) {
            match key {
                "inline" => out.inline = value == "1",
                "width" => out.width = Length::parse(value),
                "height" => out.height = Length::parse(value),
                "preserveAspectRatio" => out.keep_aspect = value != "0",
                _ => {}
            }
        }
        out
    }
}

/// Collects iTerm2 file commands, including the multipart form that tmux and
/// newer `imgcat` versions use.
#[derive(Debug, Default)]
pub struct ITermImages {
    multipart: Option<(Arguments, Vec<u8>)>,
}

impl ITermImages {
    /// Handles one command body. Returns Kitty commands when an image is ready.
    pub fn command(&mut self, body: &[u8], metrics: Metrics) -> Option<Vec<u8>> {
        if let Some(rest) = body.strip_prefix(b"File=") {
            let split = rest.iter().position(|&b| b == b':')?;
            let arguments = Arguments::parse(&String::from_utf8_lossy(&rest[..split]));
            return render(&arguments, &rest[split + 1..], metrics);
        }
        if let Some(rest) = body.strip_prefix(b"MultipartFile=") {
            let arguments = Arguments::parse(&String::from_utf8_lossy(rest));
            self.multipart = Some((arguments, Vec::new()));
        } else if let Some(rest) = body.strip_prefix(b"FilePart=") {
            if let Some((_, data)) = &mut self.multipart
                && data.len() + rest.len() <= 96 * 1024 * 1024
            {
                data.extend_from_slice(rest);
            }
        } else if body.starts_with(b"FileEnd") {
            let (arguments, data) = self.multipart.take()?;
            return render(&arguments, &data, metrics);
        }
        None
    }
}

fn render(arguments: &Arguments, encoded: &[u8], metrics: Metrics) -> Option<Vec<u8>> {
    // `inline=0` is a file download, which Rain doesn't accept from programs.
    if !arguments.inline {
        return None;
    }
    let encoded: Vec<u8> = encoded.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
    let bytes = STANDARD.decode(&encoded).or_else(|_| STANDARD_NO_PAD.decode(&encoded)).ok()?;
    let image = decode_image(&bytes)?;

    let natural = (f64::from(image.width()), f64::from(image.height()));
    let width = arguments.width.to_pixels(metrics.cell_width, u32::from(metrics.cols));
    let height = arguments.height.to_pixels(metrics.cell_height, u32::from(metrics.rows));
    let (width, height) = match (width, height) {
        (None, None) => natural,
        (Some(w), None) => (w, natural.1 * w / natural.0),
        (None, Some(h)) => (natural.0 * h / natural.1, h),
        (Some(w), Some(h)) if arguments.keep_aspect => {
            let scale = (w / natural.0).min(h / natural.1);
            (natural.0 * scale, natural.1 * scale)
        }
        (Some(w), Some(h)) => (w, h),
    };
    Some(to_kitty(image.into_rgba8(), Some((width, height)), metrics))
}

/// Decodes any supported file format, with limits against decompression bombs.
fn decode_image(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|error| log::warn!("inline image: {error}")).ok()
}

/// Encodes an image as Kitty graphics commands that place it at the cursor.
///
/// `size` is the size to draw it at in pixels, or `None` for its own size.
/// Images wider than the pane are scaled down to fit.
pub fn to_kitty(image: RgbaImage, size: Option<(f64, f64)>, metrics: Metrics) -> Vec<u8> {
    let (mut width, mut height) = size.unwrap_or((f64::from(image.width()), f64::from(image.height())));
    let pane = f64::from(metrics.cols) * f64::from(metrics.cell_width);
    if width > pane {
        height *= pane / width;
        width = pane;
    }
    let (width, height) = (width.max(1.0), height.clamp(1.0, 20_000.0));

    // Storing more pixels than the image covers on screen only costs memory.
    let target = (width.round() as u32, height.round().max(1.0) as u32);
    let image = if image.width() > target.0 * 2 || image.height() > target.1 * 2 {
        image::imageops::resize(&image, target.0 * 2, target.1 * 2, FilterType::Triangle)
    } else {
        image
    };

    // Without c and r Kitty draws at natural size, which keeps pixels exact.
    let natural = image.width() == target.0 && image.height() == target.1;
    let placement = if natural {
        String::new()
    } else {
        let cols = (width / f64::from(metrics.cell_width.max(1))).ceil().max(1.0) as u32;
        let rows = (height / f64::from(metrics.cell_height.max(1))).ceil().max(1.0) as u32;
        format!(",c={cols},r={rows}")
    };

    let (w, h) = image.dimensions();
    let encoded = STANDARD.encode(image.as_raw());
    let mut out = Vec::with_capacity(encoded.len() + encoded.len() / 4096 * 16 + 64);
    let mut chunks = encoded.as_bytes().chunks(4096).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        let header = if first {
            format!("\x1b_Ga=T,f=32,s={w},v={h}{placement},q=2,m={more};")
        } else {
            format!("\x1b_Gm={more};")
        };
        first = false;
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const METRICS: Metrics = Metrics { cols: 80, rows: 24, cell_width: 10, cell_height: 20 };

    fn png(width: u32, height: u32) -> String {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(width, height).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        STANDARD.encode(bytes.into_inner())
    }

    fn header(kitty: &[u8]) -> String {
        let end = kitty.iter().position(|&b| b == b';').unwrap();
        String::from_utf8(kitty[3..end].to_vec()).unwrap()
    }

    fn run(arguments: &str, width: u32, height: u32) -> Option<String> {
        let body = format!("File={arguments}:{}", png(width, height));
        ITermImages::default().command(body.as_bytes(), METRICS).map(|out| header(&out))
    }

    #[test]
    fn natural_size_is_placed_pixel_for_pixel() {
        assert_eq!(run("inline=1", 40, 40).unwrap(), "a=T,f=32,s=40,v=40,q=2,m=1");
    }

    #[test]
    fn width_and_height_units() {
        assert!(run("inline=1;width=8", 40, 40).unwrap().contains("c=8,r=4"));
        assert!(run("inline=1;width=50%", 40, 40).unwrap().contains("c=40,r=20"));
        assert!(run("inline=1;height=40px", 80, 80).unwrap().contains("c=4,r=2"));
        let stretched = "inline=1;width=10;height=2;preserveAspectRatio=0";
        assert!(run(stretched, 40, 40).unwrap().contains("c=10,r=2"));
    }

    #[test]
    fn wide_images_fit_the_pane() {
        let header = run("inline=1", 1600, 400).unwrap();
        assert!(header.contains("c=80,r=10"), "{header}");
    }

    #[test]
    fn downloads_and_garbage_are_ignored() {
        assert!(run("inline=0", 10, 10).is_none());
        assert!(ITermImages::default().command(b"File=inline=1:bm90IGFuIGltYWdl", METRICS).is_none());
    }

    #[test]
    fn multipart_images_are_joined() {
        let data = png(20, 20);
        let (a, b) = data.split_at(data.len() / 2);
        let mut images = ITermImages::default();
        assert!(images.command(b"MultipartFile=inline=1", METRICS).is_none());
        assert!(images.command(format!("FilePart={a}").as_bytes(), METRICS).is_none());
        assert!(images.command(format!("FilePart={b}").as_bytes(), METRICS).is_none());
        assert!(images.command(b"FileEnd", METRICS).is_some());
    }
}
