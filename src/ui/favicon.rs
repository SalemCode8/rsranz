use gtk::cairo;
use gtk::prelude::*;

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
