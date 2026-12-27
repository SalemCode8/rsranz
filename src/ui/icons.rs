use std::f64::consts::PI;

use gtk::cairo::{self, LineCap, LineJoin};
use gtk::prelude::*;

use crate::ui::favicon::parse_hex_rgb;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Plus,
    Search,
    Moon,
    Sun,
    Settings,
    RailLeft,
    RailRight,
    Split,
    ExitSplit,
    Swap,
    PopOut,
    BringBack,
    Hibernate,
    Wake,
    Reload,
    Edit,
    Layers,
    ChevronDown,
    ChevronUp,
    Back,
    Forward,
    Close,
    Power,
    VolumeOff,
    VolumeOn,
    Camera,
    Microphone,
    Screen,
    MiniWindow,
    Bell,
    BellOff,
    Inbox,
    Download,
    Panel,
    Todo,
    Snippet,
    Translate,
    Home,
    Briefcase,
    Code,
    Chat,
    Mail,
    Globe,
    Star,
    User,
}

pub fn workspace_icon(id: &str) -> Icon {
    match id {
        "briefcase" => Icon::Briefcase,
        "code" => Icon::Code,
        "chat" => Icon::Chat,
        "mail" => Icon::Mail,
        "globe" => Icon::Globe,
        "star" => Icon::Star,
        "bolt" => Icon::Wake,
        "layers" => Icon::Layers,
        "user" => Icon::User,
        _ => Icon::Home,
    }
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn draw_icon(cr: &cairo::Context, icon: Icon) {
    cr.set_line_width(1.9);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    match icon {
        Icon::Plus => {
            cr.move_to(5.0, 12.0);
            cr.line_to(19.0, 12.0);
            cr.move_to(12.0, 5.0);
            cr.line_to(12.0, 19.0);
        }
        Icon::Search => {
            cr.arc(10.5, 10.5, 6.2, 0.0, 2.0 * PI);
            cr.new_sub_path();
            cr.move_to(15.2, 15.2);
            cr.line_to(20.0, 20.0);
        }
        Icon::Moon => {
            cr.move_to(19.5, 14.5);
            cr.curve_to(17.5, 18.8, 12.5, 20.8, 8.2, 18.8);
            cr.curve_to(3.9, 16.8, 2.2, 11.7, 4.4, 7.5);
            cr.curve_to(5.8, 4.8, 8.5, 3.2, 11.5, 3.2);
            cr.curve_to(9.5, 5.8, 9.8, 9.7, 12.2, 12.1);
            cr.curve_to(14.3, 14.2, 17.2, 14.9, 19.5, 14.5);
            cr.close_path();
        }
        Icon::Sun => {
            cr.arc(12.0, 12.0, 4.0, 0.0, 2.0 * PI);
            for i in 0..8 {
                let angle = (i as f64) * (PI / 4.0);
                let (sin, cos) = angle.sin_cos();
                cr.move_to(12.0 + cos * 7.2, 12.0 + sin * 7.2);
                cr.line_to(12.0 + cos * 9.8, 12.0 + sin * 9.8);
            }
        }
        Icon::Settings => {
            cr.arc(12.0, 12.0, 3.0, 0.0, 2.0 * PI);
            cr.new_sub_path();
            for i in 0..8 {
                let tooth = f64::from(i) * (PI / 4.0);
                for (offset, radius) in [(-0.27, 7.0), (-0.17, 9.7), (0.17, 9.7), (0.27, 7.0)] {
                    let (sin, cos) = (tooth + offset).sin_cos();
                    cr.line_to(12.0 + cos * radius, 12.0 + sin * radius);
                }
            }
            cr.close_path();
        }
        Icon::RailLeft | Icon::RailRight => {
            rounded_rect(cr, 3.0, 4.0, 18.0, 16.0, 2.5);
            let x = if icon == Icon::RailLeft { 9.0 } else { 15.0 };
            cr.move_to(x, 4.0);
            cr.line_to(x, 20.0);
        }
        Icon::Split => {
            rounded_rect(cr, 3.0, 4.0, 18.0, 16.0, 2.5);
            cr.move_to(12.0, 4.0);
            cr.line_to(12.0, 20.0);
        }
        Icon::ExitSplit => {
            rounded_rect(cr, 3.0, 4.0, 18.0, 16.0, 2.5);
            cr.move_to(16.0, 12.0);
            cr.line_to(9.0, 12.0);
            cr.move_to(12.0, 9.0);
            cr.line_to(9.0, 12.0);
            cr.line_to(12.0, 15.0);
        }
        Icon::Swap => {
            cr.move_to(4.0, 8.0);
            cr.line_to(20.0, 8.0);
            cr.move_to(16.0, 4.5);
            cr.line_to(20.0, 8.0);
            cr.line_to(16.0, 11.5);
            cr.move_to(20.0, 16.0);
            cr.line_to(4.0, 16.0);
            cr.move_to(8.0, 12.5);
            cr.line_to(4.0, 16.0);
            cr.line_to(8.0, 19.5);
        }
        Icon::PopOut => {
            cr.move_to(18.0, 13.0);
            cr.line_to(18.0, 19.0);
            cr.line_to(5.0, 19.0);
            cr.line_to(5.0, 6.0);
            cr.line_to(11.0, 6.0);
            cr.move_to(11.0, 13.0);
            cr.line_to(19.5, 4.5);
            cr.move_to(14.0, 4.5);
            cr.line_to(19.5, 4.5);
            cr.line_to(19.5, 10.0);
        }
        Icon::BringBack => {
            cr.move_to(18.0, 13.0);
            cr.line_to(18.0, 19.0);
            cr.line_to(5.0, 19.0);
            cr.line_to(5.0, 6.0);
            cr.line_to(11.0, 6.0);
            cr.move_to(19.5, 4.5);
            cr.line_to(11.0, 13.0);
            cr.move_to(11.0, 7.8);
            cr.line_to(11.0, 13.0);
            cr.line_to(16.2, 13.0);
        }
        Icon::Hibernate => {
            cr.arc(12.0, 12.0, 8.5, 0.0, 2.0 * PI);
            cr.move_to(9.5, 8.5);
            cr.line_to(9.5, 15.5);
            cr.move_to(14.5, 8.5);
            cr.line_to(14.5, 15.5);
        }
        Icon::Wake => {
            cr.move_to(13.5, 3.0);
            cr.line_to(5.5, 13.5);
            cr.line_to(12.0, 13.5);
            cr.line_to(10.5, 21.0);
            cr.line_to(18.5, 10.5);
            cr.line_to(12.0, 10.5);
            cr.close_path();
        }
        Icon::Reload => {
            let start = -0.35 * PI;
            let end = 1.35 * PI;
            cr.arc(12.0, 12.0, 7.5, start, end);
            let ax = 12.0 + 7.5 * start.cos();
            let ay = 12.0 + 7.5 * start.sin();
            cr.move_to(ax - 3.6, ay - 0.5);
            cr.line_to(ax, ay);
            cr.line_to(ax + 0.5, ay - 3.8);
        }
        Icon::Power => {
            cr.arc(12.0, 12.5, 7.5, -0.28 * PI, 1.28 * PI);
            cr.new_sub_path();
            cr.move_to(12.0, 3.5);
            cr.line_to(12.0, 11.5);
        }
        Icon::Edit => {
            cr.move_to(16.5, 4.5);
            cr.line_to(19.5, 7.5);
            cr.line_to(9.0, 18.0);
            cr.line_to(5.0, 19.0);
            cr.line_to(6.0, 15.0);
            cr.close_path();
            cr.move_to(14.0, 20.0);
            cr.line_to(20.0, 20.0);
        }
        Icon::Layers => {
            cr.move_to(12.0, 4.0);
            cr.line_to(20.0, 8.5);
            cr.line_to(12.0, 13.0);
            cr.line_to(4.0, 8.5);
            cr.close_path();
            cr.move_to(4.0, 13.0);
            cr.line_to(12.0, 17.5);
            cr.line_to(20.0, 13.0);
            cr.move_to(4.0, 17.0);
            cr.line_to(12.0, 21.5);
            cr.line_to(20.0, 17.0);
        }
        Icon::ChevronUp => {
            cr.move_to(6.0, 15.0);
            cr.line_to(12.0, 9.0);
            cr.line_to(18.0, 15.0);
        }
        Icon::Back | Icon::Forward => {
            let (tip, end) = if icon == Icon::Back { (5.0, 19.0) } else { (19.0, 5.0) };
            let wing = (tip + end) / 2.0;
            cr.move_to(end, 12.0);
            cr.line_to(tip, 12.0);
            cr.move_to(wing, 5.5);
            cr.line_to(tip, 12.0);
            cr.line_to(wing, 18.5);
        }
        Icon::Close => {
            cr.move_to(6.0, 6.0);
            cr.line_to(18.0, 18.0);
            cr.move_to(18.0, 6.0);
            cr.line_to(6.0, 18.0);
        }
        Icon::ChevronDown => {
            cr.move_to(6.0, 9.0);
            cr.line_to(12.0, 15.0);
            cr.line_to(18.0, 9.0);
        }
        Icon::VolumeOff | Icon::VolumeOn => {
            cr.move_to(4.0, 9.5);
            cr.line_to(8.0, 9.5);
            cr.line_to(13.0, 5.5);
            cr.line_to(13.0, 18.5);
            cr.line_to(8.0, 14.5);
            cr.line_to(4.0, 14.5);
            cr.close_path();
            if icon == Icon::VolumeOff {
                cr.move_to(16.5, 9.5);
                cr.line_to(21.0, 14.0);
                cr.move_to(21.0, 9.5);
                cr.line_to(16.5, 14.0);
            } else {
                cr.new_sub_path();
                cr.arc(13.0, 12.0, 4.0, -0.28 * PI, 0.28 * PI);
                cr.new_sub_path();
                cr.arc(13.0, 12.0, 8.0, -0.28 * PI, 0.28 * PI);
            }
        }
        Icon::Camera => {
            rounded_rect(cr, 2.5, 6.0, 13.0, 12.0, 2.5);
            cr.move_to(15.5, 11.0);
            cr.line_to(21.5, 7.5);
            cr.line_to(21.5, 16.5);
            cr.line_to(15.5, 13.0);
        }
        Icon::Microphone => {
            rounded_rect(cr, 9.0, 3.0, 6.0, 11.0, 3.0);
            cr.move_to(5.5, 11.0);
            cr.curve_to(5.5, 19.5, 18.5, 19.5, 18.5, 11.0);
            cr.move_to(12.0, 17.5);
            cr.line_to(12.0, 21.0);
        }
        Icon::Screen => {
            rounded_rect(cr, 3.0, 4.5, 18.0, 12.0, 2.0);
            cr.move_to(8.5, 20.5);
            cr.line_to(15.5, 20.5);
        }
        Icon::MiniWindow => {
            rounded_rect(cr, 3.0, 4.0, 18.0, 16.0, 2.5);
            rounded_rect(cr, 12.0, 12.0, 6.0, 5.0, 1.0);
        }
        Icon::Bell | Icon::BellOff => {
            cr.move_to(5.0, 17.0);
            cr.line_to(19.0, 17.0);
            cr.curve_to(17.4, 15.4, 17.0, 13.8, 17.0, 10.5);
            cr.curve_to(17.0, 6.8, 14.9, 4.5, 12.0, 4.5);
            cr.curve_to(9.1, 4.5, 7.0, 6.8, 7.0, 10.5);
            cr.curve_to(7.0, 13.8, 6.6, 15.4, 5.0, 17.0);
            cr.close_path();
            cr.move_to(10.0, 20.2);
            cr.curve_to(11.0, 21.2, 13.0, 21.2, 14.0, 20.2);
            if icon == Icon::BellOff {
                cr.move_to(3.5, 3.5);
                cr.line_to(20.5, 20.5);
            }
        }
        Icon::Inbox => {
            rounded_rect(cr, 3.5, 4.5, 17.0, 15.0, 2.5);
            cr.move_to(3.5, 13.0);
            cr.line_to(8.0, 13.0);
            cr.line_to(9.8, 15.8);
            cr.line_to(14.2, 15.8);
            cr.line_to(16.0, 13.0);
            cr.line_to(20.5, 13.0);
        }
        Icon::Download => {
            cr.move_to(12.0, 4.0);
            cr.line_to(12.0, 15.0);
            cr.move_to(7.5, 10.5);
            cr.line_to(12.0, 15.0);
            cr.line_to(16.5, 10.5);
            cr.move_to(4.5, 20.0);
            cr.line_to(19.5, 20.0);
        }
        Icon::Panel => {
            for (x, y) in [(4.0, 4.0), (13.5, 4.0), (4.0, 13.5), (13.5, 13.5)] {
                rounded_rect(cr, x, y, 6.5, 6.5, 1.5);
            }
        }
        Icon::Todo => {
            rounded_rect(cr, 4.0, 4.0, 16.0, 16.0, 3.0);
            cr.move_to(8.0, 12.2);
            cr.line_to(11.0, 15.2);
            cr.line_to(16.2, 9.0);
        }
        Icon::Snippet => {
            rounded_rect(cr, 4.5, 3.5, 15.0, 17.0, 2.5);
            for (y, end) in [(8.5, 15.5), (12.0, 15.5), (15.5, 12.5)] {
                cr.move_to(8.5, y);
                cr.line_to(end, y);
            }
        }
        Icon::Translate => {
            cr.move_to(3.0, 5.5);
            cr.line_to(13.0, 5.5);
            cr.move_to(8.0, 3.0);
            cr.line_to(8.0, 5.5);
            cr.move_to(11.0, 5.5);
            cr.curve_to(10.2, 9.5, 7.5, 12.5, 3.5, 14.5);
            cr.move_to(5.5, 8.5);
            cr.curve_to(6.6, 10.8, 8.4, 12.6, 11.0, 13.8);
            cr.move_to(11.5, 21.0);
            cr.line_to(16.25, 10.0);
            cr.line_to(21.0, 21.0);
            cr.move_to(13.2, 17.2);
            cr.line_to(19.3, 17.2);
        }
        Icon::Home => {
            cr.move_to(3.5, 10.5);
            cr.line_to(12.0, 3.5);
            cr.line_to(20.5, 10.5);
            cr.move_to(5.5, 9.2);
            cr.line_to(5.5, 19.5);
            cr.line_to(18.5, 19.5);
            cr.line_to(18.5, 9.2);
            cr.move_to(9.5, 19.5);
            cr.line_to(9.5, 13.5);
            cr.line_to(14.5, 13.5);
            cr.line_to(14.5, 19.5);
        }
        Icon::Briefcase => {
            rounded_rect(cr, 3.0, 7.5, 18.0, 12.5, 2.2);
            cr.move_to(8.5, 7.5);
            cr.line_to(8.5, 5.2);
            cr.line_to(15.5, 5.2);
            cr.line_to(15.5, 7.5);
            cr.move_to(3.0, 13.0);
            cr.line_to(21.0, 13.0);
        }
        Icon::Code => {
            cr.move_to(8.0, 7.0);
            cr.line_to(3.5, 12.0);
            cr.line_to(8.0, 17.0);
            cr.move_to(16.0, 7.0);
            cr.line_to(20.5, 12.0);
            cr.line_to(16.0, 17.0);
            cr.move_to(13.8, 5.5);
            cr.line_to(10.2, 18.5);
        }
        Icon::Chat => {
            cr.move_to(6.0, 4.5);
            cr.line_to(18.0, 4.5);
            cr.arc(18.0, 7.0, 2.5, -PI / 2.0, 0.0);
            cr.line_to(20.5, 14.0);
            cr.arc(18.0, 14.0, 2.5, 0.0, PI / 2.0);
            cr.line_to(9.5, 16.5);
            cr.line_to(4.5, 20.0);
            cr.line_to(4.5, 16.0);
            cr.line_to(3.5, 14.0);
            cr.line_to(3.5, 7.0);
            cr.arc(6.0, 7.0, 2.5, PI, 1.5 * PI);
            cr.close_path();
        }
        Icon::Mail => {
            rounded_rect(cr, 3.0, 5.5, 18.0, 13.0, 2.2);
            cr.move_to(3.5, 6.8);
            cr.line_to(12.0, 13.0);
            cr.line_to(20.5, 6.8);
        }
        Icon::Globe => {
            cr.arc(12.0, 12.0, 8.5, 0.0, 2.0 * PI);
            cr.new_sub_path();
            cr.move_to(3.5, 12.0);
            cr.line_to(20.5, 12.0);
            cr.move_to(12.0, 3.5);
            cr.curve_to(7.8, 7.8, 7.8, 16.2, 12.0, 20.5);
            cr.move_to(12.0, 3.5);
            cr.curve_to(16.2, 7.8, 16.2, 16.2, 12.0, 20.5);
        }
        Icon::Star => {
            let cx = 12.0;
            let cy = 12.2;
            let outer = 8.8;
            let inner = 3.9;
            for i in 0..10 {
                let r = if i % 2 == 0 { outer } else { inner };
                let angle = -PI / 2.0 + (i as f64) * (PI / 5.0);
                let x = cx + r * angle.cos();
                let y = cy + r * angle.sin();
                if i == 0 {
                    cr.move_to(x, y);
                } else {
                    cr.line_to(x, y);
                }
            }
            cr.close_path();
        }
        Icon::User => {
            cr.arc(12.0, 8.0, 3.8, 0.0, 2.0 * PI);
            cr.new_sub_path();
            cr.move_to(4.8, 20.0);
            cr.curve_to(4.8, 15.6, 8.0, 13.8, 12.0, 13.8);
            cr.curve_to(16.0, 13.8, 19.2, 15.6, 19.2, 20.0);
        }
    }

    let _ = cr.stroke();
}

pub fn build_icon(icon: Icon, size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    // With a window of its own, an icon put into a visible button would take the button's clicks.
    area.set_has_window(false);
    area.set_size_request(size, size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.connect_draw(move |widget, cr| {
        let alloc = widget.allocation();
        let w = alloc.width().max(1) as f64;
        let h = alloc.height().max(1) as f64;
        let scale = w.min(h) / 24.0;
        let dx = (w - 24.0 * scale) / 2.0;
        let dy = (h - 24.0 * scale) / 2.0;
        let rgba = widget.style_context().color(widget.state_flags());
        cr.translate(dx, dy);
        cr.scale(scale, scale);
        cr.set_source_rgba(rgba.red(), rgba.green(), rgba.blue(), rgba.alpha());
        draw_icon(cr, icon);
        gtk::glib::Propagation::Proceed
    });
    area
}

pub fn build_colored_icon(icon: Icon, size: i32, color_hex: &str) -> gtk::DrawingArea {
    let (r, g, b) = parse_hex_rgb(color_hex);
    let area = gtk::DrawingArea::new();
    area.set_size_request(size, size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.connect_draw(move |widget, cr| {
        let alloc = widget.allocation();
        let w = alloc.width().max(1) as f64;
        let h = alloc.height().max(1) as f64;
        let scale = w.min(h) / 24.0;
        let dx = (w - 24.0 * scale) / 2.0;
        let dy = (h - 24.0 * scale) / 2.0;
        cr.translate(dx, dy);
        cr.scale(scale, scale);
        cr.set_source_rgb(r, g, b);
        draw_icon(cr, icon);
        gtk::glib::Propagation::Proceed
    });
    area
}

pub fn build_workspace_badge(icon_id: &str, color_hex: &str, size: i32) -> gtk::DrawingArea {
    let (r, g, b) = parse_hex_rgb(color_hex);
    let icon = workspace_icon(icon_id);
    let area = gtk::DrawingArea::new();
    area.set_size_request(size, size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.connect_draw(move |widget, cr| {
        let alloc = widget.allocation();
        let w = alloc.width().max(1) as f64;
        let h = alloc.height().max(1) as f64;
        let side = w.min(h);
        let radius = side * 0.27;
        let x = (w - side) / 2.0;
        let y = (h - side) / 2.0;

        rounded_rect(cr, x + 0.5, y + 0.5, (side - 1.0).max(1.0), (side - 1.0).max(1.0), radius);
        cr.set_source_rgba(r, g, b, 0.16);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(r, g, b, 0.42);
        cr.set_line_width(1.0);
        let _ = cr.stroke();

        let icon_px = side * 0.62;
        let scale = icon_px / 24.0;
        let dx = (w - 24.0 * scale) / 2.0;
        let dy = (h - 24.0 * scale) / 2.0;
        cr.translate(dx, dy);
        cr.scale(scale, scale);
        cr.set_source_rgb(r, g, b);
        draw_icon(cr, icon);
        gtk::glib::Propagation::Proceed
    });
    area
}

pub fn icon_button(
    icon: Icon,
    icon_size: i32,
    label: Option<&str>,
    tooltip: Option<&str>,
) -> gtk::Button {
    let btn = gtk::Button::new();
    let inner = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    inner.set_halign(gtk::Align::Center);
    inner.set_valign(gtk::Align::Center);
    inner.pack_start(&build_icon(icon, icon_size), false, false, 0);
    if let Some(text) = label {
        inner.pack_start(&gtk::Label::new(Some(text)), false, false, 0);
    }
    btn.add(&inner);
    if let Some(tip) = tooltip {
        btn.set_tooltip_text(Some(tip));
    }
    btn
}

pub fn icon_row_button(icon: Icon, icon_size: i32, label: &str) -> gtk::Button {
    let btn = gtk::Button::new();
    let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    inner.set_halign(gtk::Align::Start);
    inner.set_valign(gtk::Align::Center);
    inner.pack_start(&build_icon(icon, icon_size), false, false, 0);
    let lbl = gtk::Label::new(Some(label));
    lbl.set_halign(gtk::Align::Start);
    inner.pack_start(&lbl, true, true, 0);
    btn.add(&inner);
    btn
}
