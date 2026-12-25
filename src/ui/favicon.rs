use std::fs::File;
use std::io::Read;
use std::path::Path;

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib};

/// Wide enough for every place that shows an icon, also at a display scale of 2.
const ICON_SIDE: i32 = 128;
const ICON_MAX_BYTES: u64 = 2 * 1024 * 1024;
const ICON_MAX_SIDE: u32 = 4096;
pub const ICON_FILE_HINT: &str = "Choose a PNG or SVG image of at most 2 MB and 4096 pixels.";

/// What the edit dialog does to the icon the user chose for a service.
#[derive(Debug, Clone, Default)]
pub enum IconChange {
    #[default]
    Keep,
    Remove,
    Set(Pixbuf),
}

/// Decodes a PNG or SVG image to at most 128 pixels a side.
pub fn decode_icon(raw: &[u8]) -> Option<Pixbuf> {
    let (width, height) = if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        // Checked in the header: a small file can unpack to gigabytes.
        let side = |at: usize| Some(u32::from_be_bytes(raw.get(at..at + 4)?.try_into().ok()?));
        let (width, height) = (side(16)?, side(20)?);
        if width > ICON_MAX_SIDE || height > ICON_MAX_SIDE {
            return None;
        }
        (ICON_SIDE.min(width as i32), ICON_SIDE.min(height as i32))
    } else if std::str::from_utf8(raw).is_ok_and(|text| text.contains("<svg")) {
        (ICON_SIDE, ICON_SIDE)
    } else {
        return None;
    };
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(raw));
    Pixbuf::from_stream_at_scale(&stream, width, height, true, gio::Cancellable::NONE).ok()
}

pub fn read_icon_file(path: &Path) -> Option<Pixbuf> {
    // Opening a pipe would wait for its other end.
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut raw = Vec::new();
    File::open(path).ok()?.take(ICON_MAX_BYTES + 1).read_to_end(&mut raw).ok()?;
    if raw.len() as u64 > ICON_MAX_BYTES {
        return None;
    }
    decode_icon(&raw)
}

pub fn icon_surface(icon: &Pixbuf) -> Option<cairo::Surface> {
    icon.create_surface(1, None::<&gdk::Window>)
}

pub fn sanitize_css_color(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if (hex.len() == 3 || hex.len() == 6) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return trimmed.to_string();
        }
    }
    fallback.to_string()
}

pub fn apply_inline_css<W: WidgetExt>(widget: &W, css: &str) {
    let provider = gtk::CssProvider::new();
    if provider.load_from_data(css.as_bytes()).is_ok() {
        widget
            .style_context()
            .add_provider(&provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

fn hex_nibble(ch: char) -> f64 {
    let val = ch.to_digit(16).unwrap_or(0);
    (val * 17) as f64 / 255.0
}

pub(crate) fn parse_hex_rgb(raw: &str) -> (f64, f64, f64) {
    let safe = sanitize_css_color(raw, "#0A84FF");
    let hex = safe.strip_prefix('#').unwrap_or("0A84FF");
    if hex.len() == 3 {
        let mut chars = hex.chars();
        return (
            chars.next().map_or(0.0, hex_nibble),
            chars.next().map_or(0.0, hex_nibble),
            chars.next().map_or(0.0, hex_nibble),
        );
    }
    if hex.len() == 6 {
        let parse_pair = |slice: &str| u8::from_str_radix(slice, 16).unwrap_or(0) as f64 / 255.0;
        return (
            parse_pair(&hex[0..2]),
            parse_pair(&hex[2..4]),
            parse_pair(&hex[4..6]),
        );
    }
    (0x0A as f64 / 255.0, 0x84 as f64 / 255.0, 1.0)
}

pub fn build_color_dot(color: &str, size: i32) -> gtk::DrawingArea {
    let (r, g, b) = parse_hex_rgb(color);
    let dot = gtk::DrawingArea::new();
    dot.set_size_request(size, size);
    dot.set_halign(gtk::Align::Center);
    dot.set_valign(gtk::Align::Center);
    dot.connect_draw(move |widget, cr| {
        let alloc = widget.allocation();
        let w = alloc.width().max(1) as f64;
        let h = alloc.height().max(1) as f64;
        let radius = w.min(h) / 2.0;
        cr.set_source_rgb(r, g, b);
        cr.arc(w / 2.0, h / 2.0, radius, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        gtk::glib::Propagation::Proceed
    });
    dot
}

pub fn build_favicon_area(surface: cairo::Surface, size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(size, size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);

    let target = size as f64;
    area.connect_draw(move |_widget, cr| {
        if let Ok(image) = cairo::ImageSurface::try_from(surface.clone()) {
            let iw = image.width() as f64;
            let ih = image.height() as f64;
            if iw > 0.0 && ih > 0.0 {
                let scale = (target / iw).min(target / ih);
                let dx = (target - iw * scale) / 2.0;
                let dy = (target - ih * scale) / 2.0;
                cr.translate(dx, dy);
                cr.scale(scale, scale);
                let _ = cr.set_source_surface(&image, 0.0, 0.0);
                let _ = cr.paint();
                return gtk::glib::Propagation::Proceed;
            }
        }
        let _ = cr.set_source_surface(&surface, 0.0, 0.0);
        let _ = cr.paint();
        gtk::glib::Propagation::Proceed
    });

    area
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::gdk_pixbuf::Colorspace;

    fn png(width: i32, height: i32) -> Vec<u8> {
        let image = Pixbuf::new(Colorspace::Rgb, true, 8, width, height).unwrap();
        image.fill(0xff0000ff);
        image.save_to_bufferv("png", &[]).unwrap()
    }

    fn decoded_size(raw: &[u8]) -> Option<(i32, i32)> {
        decode_icon(raw).map(|icon| (icon.width(), icon.height()))
    }

    #[test]
    fn icons_shrink_to_128_pixels_and_small_ones_stay() {
        assert_eq!(decoded_size(&png(300, 150)), Some((128, 64)));
        assert_eq!(decoded_size(&png(16, 16)), Some((16, 16)));
        assert_eq!(decoded_size(&png(4096, 1)), Some((128, 1)));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12"><path d="M0 0h9v9z"/></svg>"#;
        assert_eq!(decoded_size(svg), Some((128, 64)));
    }

    #[test]
    fn unusable_icon_files_are_refused() {
        let mut huge = png(16, 16);
        huge[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        let broken = &png(16, 16)[..20];
        for raw in [&huge[..], broken, b"", b"GIF89a", b"<html></html>", b"<svg"] {
            assert_eq!(decoded_size(raw), None);
        }

        let file = std::env::temp_dir().join(format!("switchboard-icon-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, png(16, 16)).unwrap();
        assert!(read_icon_file(&file).is_some());
        let mut padded = png(16, 16);
        padded.resize(ICON_MAX_BYTES as usize + 1, 0);
        std::fs::write(&file, padded).unwrap();
        assert!(read_icon_file(&file).is_none());
        let _ = std::fs::remove_file(&file);
        assert!(read_icon_file(&std::env::temp_dir()).is_none());
        assert!(read_icon_file(&file).is_none());
    }

    #[test]
    fn parse_hex_rgb_handles_six_digit_three_digit_and_fallback() {
        let (r, g, b) = parse_hex_rgb("#0A84FF");
        assert!((r - 10.0 / 255.0).abs() < 1e-6);
        assert!((g - 132.0 / 255.0).abs() < 1e-6);
        assert!((b - 1.0).abs() < 1e-6);

        let (wr, wg, wb) = parse_hex_rgb("#fff");
        assert!((wr - 1.0).abs() < 1e-6);
        assert!((wg - 1.0).abs() < 1e-6);
        assert!((wb - 1.0).abs() < 1e-6);

        let (fr, fg, fb) = parse_hex_rgb("not-a-color");
        assert!((fr - 10.0 / 255.0).abs() < 1e-6);
        assert!((fg - 132.0 / 255.0).abs() < 1e-6);
        assert!((fb - 1.0).abs() < 1e-6);
    }
}
