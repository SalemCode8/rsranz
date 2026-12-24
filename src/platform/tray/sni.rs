use std::cell::Cell;
use std::io::Write;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use gtk::gio;
use gtk::prelude::*;
use ksni::blocking::TrayMethods;
use ksni::menu::{RadioGroup, RadioItem, StandardItem, Submenu};
use ksni::{Category, Icon, MenuItem, ToolTip};

use super::{
    description, render, visibility_label, Message, Queue, TrayEvent, TraySnapshot,
    SNI_ANSWER_TIMEOUT,
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const RETRY_INTERVAL: Duration = Duration::from_secs(2);
const ICON_SIZES: [i32; 5] = [16, 22, 24, 32, 48];

/// Every ksni call can wait for the session bus, so a thread of its own makes them.
/// Dropping this ends that thread, which removes the item from the bus.
pub(super) struct Sni {
    snapshots: mpsc::Sender<TraySnapshot>,
}

impl Sni {
    pub(super) fn start(snapshot: TraySnapshot, queue: Arc<Queue>) -> Self {
        let (snapshots, receiver) = mpsc::channel();
        let worker_queue = Arc::clone(&queue);
        let spawned = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || keep_running(snapshot, &receiver, &worker_queue));
        if spawned.is_err() {
            queue.send(Message::SniAvailable(false));
        }
        Self { snapshots }
    }

    pub(super) fn update(&self, snapshot: TraySnapshot) {
        // Fails only when the worker thread could not be started.
        let _ = self.snapshots.send(snapshot);
    }
}

/// Asks the watcher directly, with a time limit, whether a host is registered.
pub(super) async fn host_answers() -> bool {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    let reply = bus
        .call_future(
            Some(WATCHER),
            "/StatusNotifierWatcher",
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&(WATCHER, "IsStatusNotifierHostRegistered").to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            SNI_ANSWER_TIMEOUT.as_millis() as i32,
        )
        .await;
    reply
        .ok()
        .and_then(|reply| reply.try_child_value(0)?.as_variant()?.get())
        .unwrap_or(false)
}

/// Starts over after a failed bus call, because ksni then stops following the watcher.
fn keep_running(
    mut snapshot: TraySnapshot,
    snapshots: &mpsc::Receiver<TraySnapshot>,
    queue: &Arc<Queue>,
) {
    let mut reported = false;
    while let Err(err) = run(&mut snapshot, snapshots, queue) {
        queue.send(Message::SniAvailable(false));
        if !reported {
            let _ = writeln!(
                std::io::stderr(),
                "No StatusNotifier tray icon yet: {err:#}"
            );
            reported = true;
        }
        std::thread::sleep(RETRY_INTERVAL);
        loop {
            match snapshots.try_recv() {
                Ok(newer) => snapshot = newer,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
    }
}

/// Returns `Ok` once the `Sni` is dropped.
fn run(
    snapshot: &mut TraySnapshot,
    snapshots: &mpsc::Receiver<TraySnapshot>,
    queue: &Arc<Queue>,
) -> anyhow::Result<()> {
    let item = Item {
        icons: icons(snapshot)?,
        snapshot: snapshot.clone(),
        available: Cell::new(true),
        queue: Arc::clone(queue),
    };
    let handle = item.assume_sni_available(true).spawn()?;
    // Inside `update` so that it cannot overtake a `tray_unavailable` call.
    let mut running = handle.update(|item| {
        if item.available.get() {
            item.queue.send(Message::SniAvailable(true));
        }
    });
    while running.is_some() {
        match snapshots.recv_timeout(RETRY_INTERVAL) {
            Ok(newer) => *snapshot = newer,
            Err(mpsc::RecvTimeoutError::Timeout) if handle.is_stopped() => break,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                handle.shutdown().wait();
                return Ok(());
            }
        }
        while let Ok(newer) = snapshots.try_recv() {
            *snapshot = newer;
        }
        let redrawn = icons(snapshot);
        let current = snapshot.clone();
        running = handle.update(|item| {
            if let Ok(icons) = redrawn {
                item.icons = icons;
            }
            item.snapshot = current;
        });
    }
    anyhow::bail!("the watcher refused the item")
}

fn icons(snapshot: &TraySnapshot) -> anyhow::Result<Vec<Icon>> {
    ICON_SIZES
        .into_iter()
        .map(|size| {
            let surface = render(size, snapshot.unread, snapshot.indirect)?;
            Ok(Icon {
                width: size,
                height: size,
                data: network_argb(&surface.take_data()?),
            })
        })
        .collect()
}

/// Cairo keeps premultiplied pixels in native byte order; StatusNotifier wants neither.
fn network_argb(premultiplied: &[u8]) -> Vec<u8> {
    premultiplied
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|bytes| {
            let pixel = u32::from_ne_bytes(*bytes);
            let [alpha, red, green, blue] = pixel.to_be_bytes();
            let straight = |channel: u8| match u32::from(alpha) {
                0 => 0,
                a => ((u32::from(channel) * 255 + a / 2) / a).min(255) as u8,
            };
            [alpha, straight(red), straight(green), straight(blue)]
        })
        .collect()
}

struct Item {
    snapshot: TraySnapshot,
    icons: Vec<Icon>,
    available: Cell<bool>,
    queue: Arc<Queue>,
}

impl Item {
    fn set_available(&self, available: bool) {
        self.available.set(available);
        self.queue.send(Message::SniAvailable(available));
    }

    fn emit(&self, event: TrayEvent) {
        self.queue.send(Message::User(event));
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "switchboard-native".into()
    }

    fn category(&self) -> Category {
        Category::Communications
    }

    fn title(&self) -> String {
        description(&self.snapshot)
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: description(&self.snapshot),
            ..Default::default()
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        self.emit(TrayEvent::ToggleWindow);
    }

    fn tray_available(&self) {
        self.set_available(true);
    }

    fn tray_unavailable(&self, reason: ksni::Error) -> bool {
        self.set_available(false);
        matches!(reason, ksni::Error::NoWatcher | ksni::Error::NoHost)
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let workspaces = &self.snapshot.workspaces;
        vec![
            StandardItem {
                label: visibility_label(&self.snapshot).into(),
                activate: Box::new(|item: &mut Self, _| item.emit(TrayEvent::ToggleWindow)),
                ..Default::default()
            }
            .into(),
            Submenu {
                label: "Switch workspace".into(),
                submenu: vec![RadioGroup {
                    selected: workspaces
                        .iter()
                        .position(|workspace| workspace.active)
                        .unwrap_or(usize::MAX),
                    select: Box::new(|item: &mut Self, index, _| {
                        if let Some(workspace) = item.snapshot.workspaces.get(index) {
                            item.emit(TrayEvent::ActivateWorkspace(workspace.id.clone()));
                        }
                    }),
                    options: workspaces
                        .iter()
                        .map(|workspace| RadioItem {
                            // A single underscore would mark an access key.
                            label: workspace.name.replace('_', "__"),
                            ..Default::default()
                        })
                        .collect(),
                }
                .into()],
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|item: &mut Self, _| item.emit(TrayEvent::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::super::TrayWorkspace;
    use super::*;
    use ksni::Tray;

    fn workspace(id: &str, name: &str, active: bool) -> TrayWorkspace {
        TrayWorkspace {
            id: id.into(),
            name: name.into(),
            active,
        }
    }

    fn item(window_visible: bool) -> Item {
        Item {
            snapshot: TraySnapshot {
                window_visible,
                workspaces: vec![
                    workspace("a", "Home", false),
                    workspace("b", "my_work <b>&co</b>", true),
                ],
                ..Default::default()
            },
            icons: Vec::new(),
            available: Cell::new(true),
            queue: Arc::default(),
        }
    }

    #[test]
    fn pixels_become_big_endian_straight_alpha() {
        let pixels = [0x80_40_20_00_u32, 0xFF_01_02_03, 0x00_00_00_00];
        let native: Vec<u8> = pixels.iter().flat_map(|p| p.to_ne_bytes()).collect();
        assert_eq!(
            network_argb(&native),
            [0x80, 0x80, 0x40, 0x00, 0xFF, 1, 2, 3, 0, 0, 0, 0]
        );
    }

    #[test]
    fn menu_shows_names_literally_and_marks_the_active_workspace() {
        let menu = item(true).menu();
        let submenu = menu.iter().find_map(|entry| match entry {
            MenuItem::Submenu(submenu) => Some(submenu),
            _ => None,
        });
        let Some(MenuItem::RadioGroup(group)) = submenu.and_then(|s| s.submenu.first()) else {
            panic!("no workspace choices");
        };
        assert_eq!(group.selected, 1);
        assert_eq!(group.options[0].label, "Home");
        assert_eq!(group.options[1].label, "my__work <b>&co</b>");
    }

    #[test]
    fn menu_offers_hide_or_show_then_quit() {
        for (visible, expected) in [(true, "Hide"), (false, "Show")] {
            let labels: Vec<String> = item(visible)
                .menu()
                .into_iter()
                .filter_map(|entry| match entry {
                    MenuItem::Standard(entry) => Some(entry.label),
                    _ => None,
                })
                .collect();
            assert_eq!(labels, [expected, "Quit"]);
        }
    }
}
