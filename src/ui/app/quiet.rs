use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk::glib;
use gtk::prelude::*;

use super::AppController;
use crate::domain::quiet::QuietChoice;
use crate::ui::icons::{build_icon, icon_row_button, Icon};
use crate::ui::popover::{attach_popover, close_and_run, popover_heading};

/// A timer for the exact end would run late after the computer slept.
const END_CHECK_INTERVAL: Duration = Duration::from_secs(5);

pub(super) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn tomorrow_at_eight(now: &glib::DateTime) -> Option<u64> {
    let (year, month, day) = now.add_days(1).ok()?.ymd();
    let morning = glib::DateTime::new(&now.timezone(), year, month, day, 8, 0, 0.0).ok()?;
    u64::try_from(morning.to_unix()).ok()
}

fn local_time(unix: u64) -> Option<glib::GString> {
    let time = glib::DateTime::from_unix_local(i64::try_from(unix).ok()?).ok()?;
    time.format("%a %H:%M").ok()
}

impl AppController {
    pub(super) fn start_quiet(ctrl: &Rc<RefCell<Self>>) {
        let button = ctrl.borrow().quiet_btn.clone();
        let weak = Rc::downgrade(ctrl);
        attach_popover(&button, move |pop, body| {
            let Some(ctrl) = weak.upgrade() else {
                return;
            };
            let (is_on, status) = {
                let c = ctrl.borrow();
                (c.state.settings.do_not_disturb, c.quiet_status())
            };
            body.set_size_request(210, -1);
            body.pack_start(&popover_heading("DO NOT DISTURB"), false, false, 0);
            let note = gtk::Label::new(Some(&status));
            note.set_xalign(0.0);
            note.style_context().add_class("header-subtitle");
            note.style_context().add_class("popover-note");
            body.pack_start(&note, false, false, 0);
            for choice in QuietChoice::ON.into_iter().chain([QuietChoice::Off]) {
                let turns_off = choice == QuietChoice::Off;
                let icon = if turns_off { Icon::Bell } else { Icon::BellOff };
                let row = icon_row_button(icon, 13, choice.label());
                row.style_context().add_class("popover-row");
                row.set_sensitive(is_on || !turns_off);
                let weak = weak.clone();
                close_and_run(pop, &row, move || {
                    if let Some(ctrl) = weak.upgrade() {
                        ctrl.borrow_mut().set_quiet(choice);
                    }
                });
                body.pack_start(&row, false, false, 0);
            }
        });
        let mut c = ctrl.borrow_mut();
        if c.state.settings.end_elapsed_quiet(unix_now()) {
            c.persist();
        }
        c.apply_quiet();
    }

    pub(super) fn set_quiet(&mut self, choice: QuietChoice) {
        let now = unix_now();
        let tomorrow = glib::DateTime::now_local()
            .ok()
            .and_then(|now| tomorrow_at_eight(&now))
            .unwrap_or(now);
        self.state.settings.set_quiet(choice, now, tomorrow);
        self.persist();
        self.apply_quiet();
    }

    pub(super) fn toggle_quiet(&mut self) {
        self.set_quiet(if self.state.settings.do_not_disturb {
            QuietChoice::Off
        } else {
            QuietChoice::UntilTurnedOff
        });
    }

    fn quiet_status(&self) -> String {
        let settings = &self.state.settings;
        if !settings.do_not_disturb {
            return "Off".to_string();
        }
        match settings.do_not_disturb_until.and_then(local_time) {
            Some(end) => format!("On until {end}"),
            None => "On until turned off".to_string(),
        }
    }

    /// Leaves the stage alone, so that a pause that ends does not disturb typing in a page.
    fn apply_quiet(&mut self) {
        let is_on = self.state.settings.do_not_disturb;
        self.pool.set_quiet(is_on, &self.state.services);
        for child in self.quiet_btn.children() {
            self.quiet_btn.remove(&child);
        }
        let icon = if is_on { Icon::BellOff } else { Icon::Bell };
        self.quiet_btn.add(&build_icon(icon, 15));
        self.quiet_btn.show_all();
        let tooltip = format!("Do not disturb: {}", self.quiet_status());
        self.quiet_btn.set_tooltip_text(Some(&tooltip));
        if is_on {
            self.quiet_btn.style_context().add_class("is-active");
        } else {
            self.quiet_btn.style_context().remove_class("is-active");
        }
        self.sync_tray();
        self.watch_quiet_end();
    }

    fn watch_quiet_end(&mut self) {
        let is_timed = self.state.settings.do_not_disturb_until.is_some();
        if self.watching_quiet_end || !is_timed {
            return;
        }
        let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) else {
            return;
        };
        self.watching_quiet_end = true;
        glib::timeout_add_local(END_CHECK_INTERVAL, move || {
            let Some(ctrl) = ctrl.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let Ok(mut c) = ctrl.try_borrow_mut() else {
                return glib::ControlFlow::Continue;
            };
            // self_ref is cleared at teardown.
            if c.self_ref.is_none() {
                return glib::ControlFlow::Break;
            }
            if c.state.settings.end_elapsed_quiet(unix_now()) {
                c.persist();
                c.apply_quiet();
            }
            if c.state.settings.do_not_disturb_until.is_some() {
                return glib::ControlFlow::Continue;
            }
            c.watching_quiet_end = false;
            glib::ControlFlow::Break
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tomorrow_morning_is_eight_by_the_local_clock() {
        let berlin = glib::TimeZone::from_identifier(Some("Europe/Berlin")).unwrap();
        // The second night has 25 hours, because summer time ends.
        for ((month, day, hour, minute), hours_left) in
            [((12, 31, 23, 30), 8.5), ((10, 24, 20, 0), 13.0), ((7, 1, 0, 0), 32.0)]
        {
            let now = glib::DateTime::new(&berlin, 2026, month, day, hour, minute, 0.0).unwrap();
            let left = tomorrow_at_eight(&now).unwrap() as f64 - now.to_unix() as f64;
            assert_eq!(left / 3600.0, hours_left);
        }
    }
}
