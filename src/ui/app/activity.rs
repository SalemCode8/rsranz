//! Shows which pages play sound, use a camera, a microphone or the screen, or wait for an answer.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use webkit2gtk::{MediaCaptureState, WebView, WebViewExt};

use super::permissions::Page;
use super::rail::connect_context_menu;
use super::AppController;
use crate::domain::tabs::ShownAddress;
use crate::domain::types::{RailEntry, ServiceItem};
use crate::ui::icons::{build_icon, icon_button, Icon};

/// So that the speaker of a page with many short sounds stays where the user wants to click.
const SOUND_LINGERS: Duration = Duration::from_secs(2);
const MIN_NAME_CHARS: i32 = 6;
const MAX_NAME_CHARS: i32 = 24;

pub(super) type Pages = HashMap<String, Weak<Page>>;

#[derive(Default)]
pub(super) struct Sound {
    is_playing: Cell<bool>,
    last: Cell<Option<Instant>>,
    check_queued: Cell<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Activity {
    pub asking: bool,
    pub audible: bool,
    pub camera: bool,
    pub microphone: bool,
    pub screen: bool,
}

impl Activity {
    pub fn is_capturing(self) -> bool {
        self.camera || self.microphone || self.screen
    }

    pub fn with(self, other: Self) -> Self {
        Self {
            asking: self.asking || other.asking,
            audible: self.audible || other.audible,
            camera: self.camera || other.camera,
            microphone: self.microphone || other.microphone,
            screen: self.screen || other.screen,
        }
    }

    /// For example "camera and microphone".
    pub fn captured(self) -> String {
        let parts = [(self.camera, "camera"), (self.microphone, "microphone"), (self.screen, "screen")];
        let parts: Vec<_> = parts.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect();
        match parts.as_slice() {
            [first, second, third] => format!("{first}, {second} and {third}"),
            parts => parts.join(" and "),
        }
    }

    fn capture_icons(self) -> impl Iterator<Item = Icon> {
        let icons = [
            (self.screen, Icon::Screen),
            (self.camera, Icon::Camera),
            (self.microphone, Icon::Microphone),
        ];
        icons.into_iter().filter(|(on, _)| *on).map(|(_, icon)| icon)
    }
}

/// One entry beside the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Status {
    id: String,
    name: String,
    activity: Activity,
}

impl Page {
    pub(super) fn watch_activity(self: &Rc<Self>, view: &WebView) {
        let changed = |page: &Rc<Self>| {
            let page = Rc::clone(page);
            move |_: &WebView| page.queue_sync()
        };
        view.connect_camera_capture_state_notify(changed(self));
        view.connect_microphone_capture_state_notify(changed(self));
        view.connect_display_capture_state_notify(changed(self));
        view.connect_is_muted_notify(changed(self));
        let page = Rc::clone(self);
        view.connect_is_playing_audio_notify(move |view| {
            let is_playing = view.is_playing_audio();
            if page.sound.is_playing.replace(is_playing) || is_playing {
                page.sound.last.set(Some(Instant::now()));
                page.queue_sync();
            }
        });
        self.queue_sync();
    }

    pub(super) fn activity(&self) -> Activity {
        let Some(view) = self.live_view() else {
            return Activity::default();
        };
        let heard = self.sound.last.get().is_some_and(|last| last.elapsed() < SOUND_LINGERS);
        Activity {
            asking: self.is_asking(),
            audible: self.sound.is_playing.get() || heard,
            camera: view.camera_capture_state() != MediaCaptureState::None,
            microphone: view.microphone_capture_state() != MediaCaptureState::None,
            screen: view.display_capture_state() != MediaCaptureState::None,
        }
    }

    /// Looks again once a sound that has ended is no longer shown.
    fn await_silence(self: &Rc<Self>) {
        if self.sound.is_playing.get() || self.sound.check_queued.replace(true) {
            return;
        }
        let page = Rc::clone(self);
        glib::timeout_add_local_once(SOUND_LINGERS, move || {
            page.sound.check_queued.set(false);
            page.queue_sync();
        });
    }
}

fn capture_mark(activity: Activity) -> Option<(&'static str, Icon)> {
    let icon = activity.capture_icons().next()?;
    let name = match icon {
        Icon::Screen => "mark-screen",
        Icon::Camera => "mark-camera",
        _ => "mark-microphone",
    };
    Some((name, icon))
}

impl AppController {
    pub(super) fn page(&self, id: &str) -> Option<Rc<Page>> {
        self.pages.get(id).and_then(Weak::upgrade)
    }

    pub(super) fn activity(&self, id: &str) -> Activity {
        self.page(id).map(|page| page.activity()).unwrap_or_default()
    }

    /// The devices that any page uses.
    pub(super) fn all_captured(&self) -> String {
        let any = |uses: fn(Activity) -> bool| self.pages.keys().any(|id| uses(self.activity(id)));
        let used = Activity {
            camera: any(|page| page.camera),
            microphone: any(|page| page.microphone),
            screen: any(|page| page.screen),
            ..Activity::default()
        };
        used.captured()
    }

    pub(super) fn stop_all_captures(&self) {
        for page in self.pages.values().filter_map(Weak::upgrade) {
            if page.activity().is_capturing() {
                page.stop_capture();
            }
        }
    }

    pub(super) fn stop_capture(&self, id: &str) {
        if let Some(page) = self.page(id) {
            page.stop_capture();
        }
    }

    pub(super) fn toggle_mute(&mut self, service_id: &str) {
        if let Ok(muted) = self.state.toggle_service_muted(service_id) {
            self.pool.set_muted(service_id, muted);
            self.persist();
            self.render_rail();
            self.render_header();
        }
    }

    /// Changes only the marks of one tile: a page can change what it does very often, and
    /// building the rail anew would take the tile from under the pointer.
    pub(super) fn show_activity(&mut self, id: &str) {
        self.render_status();
        if let Some(page) = self.page(id).filter(|page| page.activity().audible) {
            page.await_silence();
        }
        if self.rail_drag.is_some() || self.rail_pressed.get() {
            self.rail_outdated = true;
            return;
        }
        let Some(service) = self.state.services.iter().find(|s| s.id == id) else {
            return;
        };
        let entry = RailEntry::Service(id.to_string());
        let index = self.rail_shown.1.iter().position(|shown| *shown == entry);
        let slot = index.and_then(|index| self.services_box.children().into_iter().nth(index));
        let slot = slot.and_then(|slot| slot.downcast::<gtk::Box>().ok());
        let tile = slot.and_then(|slot| {
            slot.children().into_iter().find_map(|child| child.downcast::<gtk::Overlay>().ok())
        });
        if let Some(tile) = tile {
            self.mark_tile(&tile, service);
        }
    }

    /// Brings the marks on a tile up to date and leaves those alone that stay as they are.
    pub(super) fn mark_tile(&self, tile: &gtk::Overlay, service: &ServiceItem) {
        let activity = self.activity(&service.id);
        if let Some(button) = tile.child() {
            button.set_tooltip_text(Some(&self.tile_tooltip(service)));
        }
        let quiet = self.state.settings.do_not_disturb;
        let sound = activity.audible.then_some(match (service.muted, quiet) {
            (true, _) => "mark-muted",
            (false, true) => "mark-quiet",
            (false, false) => "mark-sound",
        });
        let capture = capture_mark(activity).filter(|_| !activity.asking);
        let asking = activity.asking.then_some("mark-asking");
        let mut wanted: Vec<&str> =
            sound.into_iter().chain(asking).chain(capture.map(|(name, _)| name)).collect();
        for child in tile.children() {
            let name = child.widget_name();
            if let Some(index) = wanted.iter().position(|wanted| *wanted == name) {
                wanted.remove(index);
            } else if name.starts_with("mark-") {
                tile.remove(&child);
            }
        }
        for name in wanted {
            let mark: gtk::Widget = if Some(name) == sound {
                self.build_speaker(service).upcast()
            } else {
                let mark = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                match capture {
                    Some((_, icon)) => mark.pack_start(&build_icon(icon, self.mark_icon_size()), true, true, 0),
                    None => mark.pack_start(&gtk::Label::new(Some("?")), true, true, 0),
                }
                let class = if capture.is_some() { "capture-mark" } else { "asking-mark" };
                mark.style_context().add_class(class);
                // The tag of a separate window is on the right, and the one of a split view left.
                let split = &self.state.split;
                let is_split = split.enabled
                    && [&split.primary_id, &split.secondary_id].contains(&&Some(service.id.clone()));
                mark.set_halign(match (self.state.is_popped_out(&service.id), is_split) {
                    (true, _) => gtk::Align::Start,
                    (false, true) => gtk::Align::End,
                    (false, false) => gtk::Align::Center,
                });
                mark.set_valign(gtk::Align::End);
                mark.upcast()
            };
            mark.set_widget_name(name);
            super::set_class(&mark, "is-compact", self.state.settings.compact_tiles);
            tile.add_overlay(&mark);
            tile.set_overlay_pass_through(&mark, Some(name) != sound);
            mark.show_all();
        }
    }

    fn mark_icon_size(&self) -> i32 {
        if self.state.settings.compact_tiles { 8 } else { 11 }
    }

    fn build_speaker(&self, service: &ServiceItem) -> gtk::Button {
        let quiet = self.state.settings.do_not_disturb;
        let is_silent = service.muted || quiet;
        let icon = if is_silent { Icon::VolumeOff } else { Icon::VolumeOn };
        let tooltip = if service.muted {
            format!("{} is muted. Click to unmute.", service.name)
        } else if quiet {
            format!("{} is silenced by do not disturb", service.name)
        } else {
            format!("{} plays sound. Click to mute.", service.name)
        };
        let speaker = icon_button(icon, self.mark_icon_size(), None, Some(&tooltip));
        speaker.style_context().add_class("sound-mark");
        super::set_class(&speaker, "is-silent", is_silent);
        speaker.set_halign(gtk::Align::Start);
        speaker.set_valign(gtk::Align::Start);
        let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) else {
            return speaker;
        };
        {
            let (ctrl, service_id) = (ctrl.clone(), service.id.clone());
            speaker.connect_clicked(move |_| {
                if let Some(ctrl) = ctrl.upgrade() {
                    ctrl.borrow_mut().toggle_mute(&service_id);
                }
            });
        }
        let menu_of = service.clone();
        connect_context_menu(&speaker, move |speaker| {
            if let Some(ctrl) = ctrl.upgrade() {
                AppController::show_service_context_menu(&ctrl, &menu_of, speaker.upcast_ref());
            }
        });
        // The rail then waits for the end of a press here as well, and the tile can be dragged.
        self.make_draggable(&speaker, RailEntry::Service(service.id.clone()));
        speaker
    }

    /// A tab or a preview is called by its site, because it can give itself any title.
    fn page_name(&self, id: &str) -> String {
        let service = self.service_name(Some(id)).map(|name| name.replace('\0', ""));
        let site = || {
            let status = self.pool.page_status(id)?;
            Some(ShownAddress::new(status.address()).site().to_string())
        };
        let name = service.or_else(site).unwrap_or_default();
        if name.trim().is_empty() { "A page".to_string() } else { name }
    }

    /// Shows beside the header which pages use a device, wherever they are, and which ones wait
    /// for an answer that the rail cannot tell about. It is separate from the header, which is
    /// built anew so often that a page could make its buttons impossible to click.
    pub(super) fn render_status(&mut self) {
        let in_rail = |id: &str| {
            !self.state.settings.rail_collapsed
                && self.rail_shown.1.contains(&RailEntry::Service(id.to_string()))
        };
        let stage = self.state.on_stage();
        let mut statuses: Vec<Status> = Vec::new();
        for id in self.pages.keys() {
            let mut activity = Activity { audible: false, ..self.activity(id) };
            activity.asking &= !in_rail(id) && !stage.contains(id) && !self.is_page_shown(id);
            if activity != Activity::default() {
                statuses.push(Status { id: id.clone(), name: self.page_name(id), activity });
            }
        }
        statuses.sort_by(|a, b| {
            let key = |s: &Status| (!s.activity.is_capturing(), s.name.clone(), s.id.clone());
            key(a).cmp(&key(b))
        });
        if statuses == self.status_shown {
            return;
        }
        self.sync_tray();
        for child in self.status_box.children() {
            self.status_box.remove(&child);
        }
        for status in &statuses {
            if status.activity.is_capturing() {
                self.add_capture_status(status);
            }
            if status.activity.asking {
                self.add_asking_status(status);
            }
        }
        self.status_box.set_visible(!statuses.is_empty());
        self.status_shown = statuses;
    }

    fn add_capture_status(&self, status: &Status) {
        let captured = status.activity.captured();
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        chip.style_context().add_class("capture-chip");
        chip.set_valign(gtk::Align::Center);
        chip.set_tooltip_text(Some(&format!("{} is using your {captured}", status.name)));
        for icon in status.activity.capture_icons() {
            chip.pack_start(&build_icon(icon, 13), false, false, 0);
        }
        chip.pack_start(&status_label(&status.name), false, false, 0);
        let stop = gtk::Button::with_label("Stop");
        stop.style_context().add_class("capture-stop");
        stop.set_tooltip_text(Some(&format!("Stop the {captured} of {}", status.name)));
        if let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) {
            let id = status.id.clone();
            stop.connect_clicked(move |_| {
                if let Some(ctrl) = ctrl.upgrade() {
                    ctrl.borrow().stop_capture(&id);
                }
            });
        }
        chip.pack_start(&stop, false, false, 0);
        self.status_box.pack_start(&chip, false, false, 0);
        chip.show_all();
    }

    fn add_asking_status(&self, status: &Status) {
        let button = gtk::Button::new();
        button.add(&status_label(&format!("{} is asking", status.name)));
        button.style_context().add_class("pill-btn");
        button.set_valign(gtk::Align::Center);
        button.set_tooltip_text(Some(&format!("Open {} to answer", status.name)));
        if let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) {
            let id = status.id.clone();
            button.connect_clicked(move |_| {
                if let Some(ctrl) = ctrl.upgrade() {
                    AppController::open_page(&ctrl, &id);
                }
            });
        }
        self.status_box.pack_start(&button, false, false, 0);
        button.show_all();
    }
}

fn status_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    // The end of a site tells who it belongs to.
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_width_chars(MIN_NAME_CHARS);
    label.set_max_width_chars(MAX_NAME_CHARS);
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_devices_are_listed_as_a_sentence() {
        let activity = |camera, microphone, screen| Activity {
            camera,
            microphone,
            screen,
            ..Activity::default()
        };
        assert_eq!(activity(true, false, false).captured(), "camera");
        assert_eq!(activity(false, true, true).captured(), "microphone and screen");
        assert_eq!(activity(true, true, true).captured(), "camera, microphone and screen");
        assert!(!activity(false, false, false).is_capturing());
    }
}
