use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use webkit2gtk::{
    Notification, NotificationExt, NotificationPermissionRequest, PermissionRequestExt,
    SecurityOrigin, WebContextExt, WebView, WebViewExt,
};

use super::quiet::unix_now;
use super::{show_window, AppController};
use crate::domain::notification::page_text;
use crate::domain::types::ServiceItem;
use crate::domain::unread::unread_groups;
use crate::ui::popover::attach_popover;
use crate::ui::unread::fill_unread_popover;

const DESKTOP: &str = "org.freedesktop.Notifications";
const DESKTOP_PATH: &str = "/org/freedesktop/Notifications";
const CALL_TIMEOUT_MS: i32 = 5000;
/// Between two notifications of a service. Only the newest of those that a page sends meanwhile
/// is shown.
const MIN_INTERVAL: Duration = Duration::from_secs(1);

/// The one desktop notification that a service can have; a newer one replaces it.
///
/// WebKit drops its notifications with the view and crashes when one is used after that, so only
/// WebKit keeps them alive.
#[derive(Default)]
pub(super) struct Slot {
    /// Given by the desktop; 0 while there is none.
    id: u32,
    shown: glib::WeakRef<Notification>,
    next: glib::WeakRef<Notification>,
    delivering: bool,
}

pub(super) type Slots = HashMap<String, Slot>;

struct Message {
    source: glib::WeakRef<Notification>,
    service_name: String,
    title: String,
    body: String,
    silent: bool,
    replaces: u32,
}

/// Lets the page of a new view send notifications. Each one is checked against the settings before
/// it is shown, because WebKit cannot change the permission of a page that is already open.
pub(super) fn connect_view(
    ctrl: &Weak<RefCell<AppController>>,
    service: &ServiceItem,
    view: &WebView,
) {
    // WebKit refuses a page that asks without a click, so the service starts with permission.
    if let Some(context) = view.context() {
        let url = service.url.clone();
        context.connect_initialize_notification_permissions(move |context| {
            context.initialize_notification_permissions(&[&SecurityOrigin::for_uri(&url)], &[]);
        });
    }
    view.connect_permission_request(|_, request| {
        let is_ours = request.is::<NotificationPermissionRequest>();
        if is_ours {
            request.allow();
        }
        is_ours
    });
    let (weak, id) = (ctrl.clone(), service.id.clone());
    view.connect_show_notification(move |_, notification| {
        if let Some(ctrl) = weak.upgrade() {
            AppController::queue_notification(&ctrl, &id, notification);
        }
        true
    });
}

async fn call_desktop(
    bus: &gio::DBusConnection,
    method: &str,
    args: Option<&glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    let flags = gio::DBusCallFlags::NONE;
    bus.call_future(Some(DESKTOP), DESKTOP_PATH, DESKTOP, method, args, None, flags, CALL_TIMEOUT_MS)
        .await
}

/// Whether the desktop says that it reads tags. Fails if nothing can show a notification.
pub(super) async fn reads_tags(bus: &gio::DBusConnection) -> Result<bool, glib::Error> {
    let capabilities = call_desktop(bus, "GetCapabilities", None).await?;
    let capabilities: Vec<String> =
        capabilities.try_child_value(0).and_then(|list| list.get()).unwrap_or_default();
    Ok(capabilities.iter().any(|name| name == "body-markup"))
}

/// Returns the id that the desktop gave. `replaces` is the id of an older notification or 0, and
/// `expires_ms` is 0 for one that stays until it is closed, or -1 to let the desktop decide.
pub(super) async fn notify(
    bus: &gio::DBusConnection,
    replaces: u32,
    title: &str,
    text: String,
    silent: bool,
    expires_ms: i32,
) -> Result<u32, glib::Error> {
    let hints = HashMap::from([
        ("desktop-entry", "switchboard-native".to_variant()),
        ("suppress-sound", silent.to_variant()),
    ]);
    let args = (
        "Switchboard",
        replaces,
        "switchboard-native",
        title,
        text,
        vec!["default", "Open"],
        hints,
        expires_ms,
    );
    let reply = call_desktop(bus, "Notify", Some(&args.to_variant())).await?;
    Ok(reply.try_child_value(0).and_then(|id| id.get()).unwrap_or_default())
}

async fn show_on_desktop(
    bus: &gio::DBusConnection,
    message: &Message,
) -> Result<u32, glib::Error> {
    let text = page_text(&message.title, &message.body, reads_tags(bus).await?);
    // Only the service name: a page could make its own title look like another service.
    notify(bus, message.replaces, &message.service_name, text, message.silent, -1).await
}

fn withdraw(bus: &gio::DBusConnection, id: u32) {
    bus.call(
        Some(DESKTOP),
        DESKTOP_PATH,
        DESKTOP,
        "CloseNotification",
        Some(&(id,).to_variant()),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        CALL_TIMEOUT_MS,
        gio::Cancellable::NONE,
        |_| {},
    );
}

// Closing a WebKit notification emits its `closed` signal at once, so no borrow is held around it.
impl AppController {
    pub(super) fn start_notifications(ctrl: &Rc<RefCell<Self>>) {
        let (unread_btn, bus) = {
            let c = ctrl.borrow();
            (c.unread_btn.clone(), c.session_bus())
        };
        let weak = Rc::downgrade(ctrl);
        attach_popover(&unread_btn, move |pop, body| {
            let Some(ctrl) = weak.upgrade() else {
                return;
            };
            let (groups, favicons) = {
                let c = ctrl.borrow();
                let groups = unread_groups(&c.state, &c.pool.runtime_snapshot());
                (groups, c.pool.favicons_snapshot())
            };
            let weak = weak.clone();
            fill_unread_popover(pop, body, &groups, &favicons, move |id| {
                if let Some(ctrl) = weak.upgrade() {
                    AppController::open_service(&ctrl, id);
                }
            });
        });

        let Some(bus) = bus else {
            return;
        };
        // A desktop that starts again counts its ids from 1, so the old ones mean nothing to it.
        let weak = Rc::downgrade(ctrl);
        bus.signal_subscribe(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(DESKTOP),
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, _| {
                if let Some(ctrl) = weak.upgrade() {
                    let mut c = ctrl.borrow_mut();
                    c.reminders.clear();
                    for slot in c.notifications.values_mut() {
                        slot.id = 0;
                    }
                }
            },
        );
        let weak = Rc::downgrade(ctrl);
        bus.signal_subscribe(
            Some(DESKTOP),
            Some(DESKTOP),
            None,
            Some(DESKTOP_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, signal, args| {
                let id = args.try_child_value(0).and_then(|id| id.get::<u32>());
                let (Some(ctrl), Some(id)) = (weak.upgrade(), id.filter(|id| *id != 0)) else {
                    return;
                };
                match signal {
                    "ActionInvoked" => AppController::notification_clicked(&ctrl, id),
                    "NotificationClosed" => AppController::notification_dismissed(&ctrl, id),
                    _ => {}
                }
            },
        );
    }

    pub(super) fn session_bus(&self) -> Option<gio::DBusConnection> {
        self.window.application()?.dbus_connection()
    }

    /// Shows the service in the window it lives in. Does nothing when it was deleted.
    pub(super) fn open_service(ctrl: &Rc<RefCell<Self>>, service_id: &str) {
        let (window, popout) = {
            let mut c = ctrl.borrow_mut();
            if c.state.activate_service(service_id).is_err() {
                return;
            }
            c.save_and_render();
            (c.window.clone(), c.pool.popout_window(service_id))
        };
        match popout {
            Some(popout) => {
                popout.deiconify();
                popout.present();
            }
            None => show_window(&window),
        }
    }

    fn queue_notification(ctrl: &Rc<RefCell<Self>>, service_id: &str, source: &Notification) {
        let weak = Rc::downgrade(ctrl);
        let id = service_id.to_string();
        source.connect_closed(move |source| {
            if let Some(ctrl) = weak.upgrade() {
                AppController::notification_closed(&ctrl, &id, source);
            }
        });
        let (outdated, idle) = {
            let Ok(mut c) = ctrl.try_borrow_mut() else {
                return;
            };
            let slot = c.notifications.entry(service_id.to_string()).or_default();
            let outdated = slot.next.upgrade();
            slot.next.set(Some(source));
            (outdated, !std::mem::replace(&mut slot.delivering, true))
        };
        if let Some(outdated) = outdated {
            outdated.close();
        }
        if idle {
            let deliver = Self::deliver_notifications(Rc::downgrade(ctrl), service_id.to_string());
            glib::spawn_future_local(deliver);
        }
    }

    async fn deliver_notifications(ctrl: Weak<RefCell<Self>>, service_id: String) {
        while let Some((bus, message)) =
            ctrl.upgrade().and_then(|ctrl| Self::next_notification(&ctrl, &service_id))
        {
            let sent = show_on_desktop(&bus, &message).await;
            if let Err(err) = &sent {
                let _ = writeln!(std::io::stderr(), "Could not show a notification: {err}");
            }
            let Some(ctrl) = ctrl.upgrade() else {
                return;
            };
            // The strong reference must be gone before the wait, in which the view can go.
            match (sent, message.source.upgrade()) {
                // The page closed it meanwhile.
                (Ok(id), None) => withdraw(&bus, id),
                (Ok(id), Some(_)) => {
                    let mut c = ctrl.borrow_mut();
                    c.notifications.entry(service_id.clone()).or_default().id = id;
                }
                (Err(_), Some(source)) => source.close(),
                (Err(_), None) => {}
            }
            drop(ctrl);
            glib::timeout_future(MIN_INTERVAL).await;
        }
    }

    /// Takes the newest notification of a service, or ends its delivery when there is none to show.
    fn next_notification(
        ctrl: &Rc<RefCell<Self>>,
        service_id: &str,
    ) -> Option<(gio::DBusConnection, Message)> {
        let (delivery, unwanted) = {
            let mut c = ctrl.borrow_mut();
            let c = &mut *c;
            let bus = c.session_bus();
            let service = c.state.services.iter().find(|s| {
                s.id == service_id
                    && s.options.enabled
                    && s.options.notifications
                    && !c.state.settings.is_quiet(unix_now())
                    && !c.pool.is_in_focus(service_id)
            });
            let slot = c.notifications.get_mut(service_id)?;
            let next = slot.next.upgrade();
            slot.next.set(None);
            match (next, service, bus) {
                (Some(source), Some(service), Some(bus)) => {
                    let message = Message {
                        source: source.downgrade(),
                        service_name: service.name.clone(),
                        title: source.title().unwrap_or_default().into(),
                        body: source.body().unwrap_or_default().into(),
                        silent: service.muted,
                        replaces: std::mem::take(&mut slot.id),
                    };
                    let outdated = slot.shown.upgrade();
                    slot.shown.set(Some(&source));
                    (Some((bus, message)), outdated)
                }
                (next, _, _) => {
                    slot.delivering = false;
                    (None, next)
                }
            }
        };
        if let Some(unwanted) = unwanted {
            unwanted.close();
        }
        delivery
    }

    /// The page closed its notification.
    fn notification_closed(ctrl: &Rc<RefCell<Self>>, service_id: &str, source: &Notification) {
        let Ok(mut c) = ctrl.try_borrow_mut() else {
            return;
        };
        let bus = c.session_bus();
        let Some(slot) = c.notifications.get_mut(service_id) else {
            return;
        };
        if slot.shown.upgrade().as_ref() == Some(source) {
            slot.shown.set(None);
            let id = std::mem::take(&mut slot.id);
            if let Some(bus) = bus.filter(|_| id != 0) {
                withdraw(&bus, id);
            }
        }
    }

    fn notification_clicked(ctrl: &Rc<RefCell<Self>>, id: u32) {
        let (todo, clicked, bus) = {
            let c = ctrl.borrow();
            let slot = c.notifications.iter().find(|(_, slot)| slot.id == id);
            let clicked = slot.map(|(service_id, slot)| (service_id.clone(), slot.shown.clone()));
            (c.reminders.get(&id).copied(), clicked, c.session_bus())
        };
        if let Some(todo) = todo {
            Self::show_todo(ctrl, todo);
        } else if let Some((service_id, source)) = clicked {
            Self::open_service(ctrl, &service_id);
            // Pages call focus() for this, but they cannot take the keyboard themselves.
            Self::focus_stage(ctrl);
            if let Some(source) = source.upgrade() {
                source.clicked();
            }
        } else {
            return;
        }
        // Some desktops keep it on screen after a click.
        if let Some(bus) = bus {
            withdraw(&bus, id);
        }
    }

    fn notification_dismissed(ctrl: &Rc<RefCell<Self>>, id: u32) {
        let source = {
            let mut c = ctrl.borrow_mut();
            c.reminders.remove(&id);
            let slot = c.notifications.values_mut().find(|slot| slot.id == id);
            slot.and_then(|slot| {
                slot.id = 0;
                slot.shown.upgrade()
            })
        };
        if let Some(source) = source {
            source.close();
        }
    }
}
