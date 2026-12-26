use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::{maximize_once_mapped, AppController};
use crate::domain::badge::total_badge;
use crate::platform::tray::{Tray, TrayEvent, TraySnapshot, TrayWorkspace};

const HIDDEN_CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// Checks in a row without an icon, so about 3 s. Changing the tray backend takes up to 2 s.
const MAX_MISSES: u32 = 4;

#[derive(Debug, PartialEq, Eq)]
enum Rescue {
    Wait,
    Iconify,
    Present,
}

/// Decides when a hidden window can no longer be reached through the tray.
struct HiddenGuard {
    /// Hidden since a minimized start, and no icon was seen yet.
    starting: bool,
    misses: u32,
}

impl HiddenGuard {
    fn new(starting: bool) -> Self {
        Self {
            starting,
            misses: 0,
        }
    }

    fn check(&mut self, icon_shown: bool) -> Rescue {
        if icon_shown {
            *self = Self::new(false);
            return Rescue::Wait;
        }
        self.misses += 1;
        match self.misses {
            ..MAX_MISSES => Rescue::Wait,
            _ if self.starting => Rescue::Iconify,
            _ => Rescue::Present,
        }
    }
}

fn is_iconified(window: &gtk::ApplicationWindow) -> bool {
    window
        .window()
        .is_some_and(|surface| surface.state().contains(gdk::WindowState::ICONIFIED))
}

fn is_on_screen(window: &gtk::ApplicationWindow) -> bool {
    window.is_visible() && !is_iconified(window)
}

/// Brings the window back, whether it is hidden, minimized or behind others.
pub fn show_window(window: &gtk::ApplicationWindow) {
    window.deiconify();
    window.present();
}

fn show_iconified(window: &gtk::ApplicationWindow) {
    window.iconify();
    window.show();
    // Some window managers ignore the initial state, so ask again once the window is mapped.
    window.iconify();
}

// Showing, hiding and iconifying emit signals at once, so no borrow is held around them.
impl AppController {
    pub(super) fn start_tray(ctrl: &Rc<RefCell<Self>>) {
        let (window, snapshot) = {
            let c = ctrl.borrow();
            (c.window.clone(), c.tray_snapshot())
        };
        let weak = Rc::downgrade(ctrl);
        let tray = Tray::new(snapshot, move |event| {
            if let Some(ctrl) = weak.upgrade() {
                AppController::on_tray_event(&ctrl, event);
            }
        });
        ctrl.borrow_mut().tray = Some(tray);

        let weak = Rc::downgrade(ctrl);
        window.connect_hide(move |_| AppController::guard_hidden_window(weak.clone(), false));

        let weak = Rc::downgrade(ctrl);
        window.connect_window_state_event(move |_, event| {
            let iconified = (event.changed_mask() & event.new_window_state())
                .contains(gdk::WindowState::ICONIFIED);
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(ctrl) = weak.upgrade() {
                    if iconified {
                        AppController::minimize_to_tray(&ctrl);
                    }
                    ctrl.borrow().sync_tray();
                }
            });
            glib::Propagation::Proceed
        });
    }

    fn tray_snapshot(&self) -> TraySnapshot {
        let runtime = self.pool.runtime_snapshot();
        let services = self.state.services.iter();
        let badge = total_badge(services.filter_map(|s| {
            Some(s.options.visible_badge(runtime.get(&s.id)?.badge))
        }));
        let workspaces = self.state.workspaces.iter();
        TraySnapshot {
            unread: badge.direct,
            indirect: badge.indirect,
            window_visible: is_on_screen(&self.window),
            do_not_disturb: self.state.settings.do_not_disturb,
            captured: self.all_captured(),
            workspaces: workspaces
                .map(|workspace| TrayWorkspace {
                    id: workspace.id.clone(),
                    name: workspace.name.clone(),
                    active: workspace.id == self.state.active_workspace_id,
                })
                .collect(),
        }
    }

    pub(super) fn sync_tray(&self) {
        if let Some(tray) = &self.tray {
            tray.update(self.tray_snapshot());
        }
    }

    fn tray_shown(&self) -> bool {
        self.tray.as_ref().is_some_and(Tray::is_shown)
    }

    fn on_tray_event(ctrl: &Rc<RefCell<Self>>, event: TrayEvent) {
        let window = ctrl.borrow().window.clone();
        match event {
            TrayEvent::ToggleWindow if is_on_screen(&window) => Self::hide_window(ctrl),
            TrayEvent::ToggleWindow => show_window(&window),
            TrayEvent::ActivateWorkspace(id) => {
                {
                    let mut c = ctrl.borrow_mut();
                    let _ = c.state.activate_workspace(&id);
                    c.save_and_render();
                }
                show_window(&window);
            }
            TrayEvent::ToggleDoNotDisturb => ctrl.borrow_mut().toggle_quiet(),
            TrayEvent::StopCapture => ctrl.borrow().stop_all_captures(),
            TrayEvent::Quit => {
                if !Self::ask_before_quit(ctrl) {
                    Self::quit(ctrl);
                }
            }
            // `guard_hidden_window` looks for itself: an icon can come and go without this event.
            TrayEvent::ShownChanged(_) => {}
        }
    }

    pub(super) fn quit(ctrl: &Rc<RefCell<Self>>) {
        let window = {
            let mut c = ctrl.borrow_mut();
            c.save_geometry();
            c.persist();
            c.shut_down();
            c.window.clone()
        };
        // Closing the window instead would ask close_to_tray, and GTK ignores that for a window
        // that was never shown.
        if let Some(app) = window.application() {
            app.quit();
        }
    }

    fn hide_window(ctrl: &Rc<RefCell<Self>>) {
        let (window, normal) = {
            let mut c = ctrl.borrow_mut();
            // The size of a hidden window is not saved later.
            c.save_geometry();
            (c.window.clone(), c.seen_geometry.clone())
        };
        // A window hidden while minimized comes back minimized under awesome.
        window.deiconify();
        window.hide();
        if let Some(normal) = normal.filter(|geometry| geometry.maximized) {
            window.unmaximize();
            window.resize(normal.width, normal.height);
            maximize_once_mapped(&window);
        }
    }

    /// Returns whether the window was hidden, so that it must not be closed.
    pub(super) fn close_to_tray(ctrl: &Rc<RefCell<Self>>) -> bool {
        let hide = {
            let c = ctrl.borrow();
            c.state.settings.close_to_tray && c.tray_shown()
        };
        if hide {
            Self::hide_window(ctrl);
        }
        hide
    }

    fn minimize_to_tray(ctrl: &Rc<RefCell<Self>>) {
        let hide = {
            let c = ctrl.borrow();
            c.state.settings.minimize_to_tray
                && c.window.is_visible()
                && is_iconified(&c.window)
                && c.tray_shown()
        };
        if hide {
            Self::hide_window(ctrl);
        }
    }

    /// Watches a hidden window until it is visible again, and shows it when the tray icon is gone.
    pub(super) fn guard_hidden_window(ctrl: Weak<RefCell<Self>>, starting: bool) {
        let mut guard = HiddenGuard::new(starting);
        glib::timeout_add_local(HIDDEN_CHECK_INTERVAL, move || {
            let Some(ctrl) = ctrl.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let (window, icon_shown) = {
                let c = ctrl.borrow();
                // self_ref is cleared at teardown.
                if c.self_ref.is_none() || c.window.is_visible() {
                    return glib::ControlFlow::Break;
                }
                (c.window.clone(), c.tray_shown())
            };
            match guard.check(icon_shown) {
                Rescue::Wait => return glib::ControlFlow::Continue,
                Rescue::Iconify => show_iconified(&window),
                Rescue::Present => show_window(&window),
            }
            glib::ControlFlow::Break
        });
    }

    pub(super) fn shut_down(&mut self) {
        self.stop_all_downloads();
        self.tray = None;
        if self.tabs_unsaved {
            self.persist();
        }
        self.pool.destroy_all();
        // Leaves one file behind instead of three.
        self.database = None;
        self.self_ref = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_window_is_rescued_only_when_the_icon_stays_away() {
        let mut guard = HiddenGuard::new(false);
        // A panel restart hides the icon briefly.
        for shown in [true, false, false, false, true, false, false, false] {
            assert_eq!(guard.check(shown), Rescue::Wait);
        }
        assert_eq!(guard.check(false), Rescue::Present);
    }

    #[test]
    fn a_minimized_start_without_an_icon_stays_minimized() {
        let mut guard = HiddenGuard::new(true);
        for _ in 0..3 {
            assert_eq!(guard.check(false), Rescue::Wait);
        }
        assert_eq!(guard.check(false), Rescue::Iconify);
    }

    #[test]
    fn a_minimized_start_that_reached_the_tray_is_presented_when_the_icon_is_lost() {
        let mut guard = HiddenGuard::new(true);
        for shown in [false, true, false, false, false] {
            assert_eq!(guard.check(shown), Rescue::Wait);
        }
        assert_eq!(guard.check(false), Rescue::Present);
    }
}
