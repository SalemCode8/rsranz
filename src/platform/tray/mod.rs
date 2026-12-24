mod sni;
mod xembed;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::future::poll_fn;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};
use std::time::Duration;

use gtk::cairo::{Context, FontOptions, FontSlant, FontWeight, Format, HintMetrics, ImageSurface};
use gtk::gdk::prelude::*;
use gtk::{gdk, glib};

use sni::Sni;
use xembed::XembedIcon;

/// How long a silent session bus may hold back the XEmbed icon.
const SNI_ANSWER_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayWorkspace {
    pub id: String,
    pub name: String,
    pub active: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TraySnapshot {
    pub unread: u32,
    pub indirect: bool,
    pub window_visible: bool,
    pub workspaces: Vec<TrayWorkspace>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    ToggleWindow,
    ActivateWorkspace(String),
    Quit,
    /// An icon became visible to the user, or stopped being visible.
    ShownChanged(bool),
}

/// The tray icon. Lives on the GTK main thread; dropping it removes the icon.
pub struct Tray {
    inner: Rc<RefCell<Inner>>,
    task: glib::JoinHandle<()>,
}

impl Tray {
    /// `on_event` always runs from the main loop, never from inside a call to `Tray`.
    pub fn new(snapshot: TraySnapshot, on_event: impl Fn(TrayEvent) + 'static) -> Self {
        let queue = Arc::new(Queue::default());
        let inner = Rc::new(RefCell::new(Inner {
            sni: Sni::start(snapshot.clone(), Arc::clone(&queue)),
            sni_available: None,
            xembed: None,
            notified_shown: false,
            snapshot,
            queue: Arc::clone(&queue),
        }));

        let timeout_queue = Arc::clone(&queue);
        glib::timeout_add_local_once(SNI_ANSWER_TIMEOUT, move || {
            timeout_queue.send(Message::SniTimeout);
        });

        let weak = Rc::downgrade(&inner);
        let task = glib::spawn_future_local(async move {
            loop {
                let message = queue.recv().await;
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let event = match message {
                    Message::User(event) => Some(event),
                    change => inner.borrow_mut().backend_changed(change),
                };
                drop(inner);
                if let Some(event) = event {
                    on_event(event);
                }
            }
        });
        Self { inner, task }
    }

    /// Does nothing when the snapshot equals the previous one.
    pub fn update(&self, snapshot: TraySnapshot) {
        let mut inner = self.inner.borrow_mut();
        if inner.snapshot == snapshot {
            return;
        }
        inner.sni.update(snapshot.clone());
        if let Some(icon) = &inner.xembed {
            icon.update(snapshot.clone());
        }
        inner.snapshot = snapshot;
    }

    /// Whether a panel is displaying the icon right now.
    pub fn is_shown(&self) -> bool {
        self.inner.borrow().is_shown()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Inner {
    sni: Sni,
    /// `None` until the session bus has answered.
    sni_available: Option<bool>,
    xembed: Option<XembedIcon>,
    notified_shown: bool,
    snapshot: TraySnapshot,
    queue: Arc<Queue>,
}

impl Inner {
    fn is_shown(&self) -> bool {
        self.sni_available == Some(true)
            || self.xembed.as_ref().is_some_and(XembedIcon::is_embedded)
    }

    fn backend_changed(&mut self, message: Message) -> Option<TrayEvent> {
        self.sni_available = next_sni_available(self.sni_available, &message);
        if self.sni_available != Some(false) {
            self.xembed = None;
        } else if self.xembed.is_none() && is_x11() {
            self.xembed = XembedIcon::new(self.snapshot.clone(), &self.queue);
        }

        let shown = self.is_shown();
        let changed = shown != self.notified_shown;
        self.notified_shown = shown;
        changed.then_some(TrayEvent::ShownChanged(shown))
    }
}

fn next_sni_available(current: Option<bool>, message: &Message) -> Option<bool> {
    match message {
        Message::SniAvailable(available) => Some(*available),
        Message::SniTimeout => current.or(Some(false)),
        Message::User(_) | Message::EmbeddingChanged => current,
    }
}

fn is_x11() -> bool {
    gdk::Display::default().is_some_and(|display| display.backend().is_x11())
}

#[derive(Debug, PartialEq)]
enum Message {
    User(TrayEvent),
    SniAvailable(bool),
    SniTimeout,
    EmbeddingChanged,
}

/// Carries messages from any thread to the one task that awaits them.
#[derive(Default)]
struct Queue(Mutex<(VecDeque<Message>, Option<Waker>)>);

impl Queue {
    fn send(&self, message: Message) {
        let waker = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.0.push_back(message);
            state.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    async fn recv(&self) -> Message {
        poll_fn(|cx| {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match state.0.pop_front() {
                Some(message) => Poll::Ready(message),
                None => {
                    state.1 = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

fn badge_text(unread: u32) -> String {
    if unread > 99 {
        "99+".into()
    } else {
        unread.to_string()
    }
}

fn description(snapshot: &TraySnapshot) -> String {
    match snapshot.unread {
        0 if snapshot.indirect => "Switchboard: new activity".into(),
        0 => "Switchboard".into(),
        unread => format!("Switchboard: {unread} unread"),
    }
}

fn visibility_label(snapshot: &TraySnapshot) -> &'static str {
    if snapshot.window_visible {
        "Hide"
    } else {
        "Show"
    }
}

fn rounded_square(cr: &Context, x: f64, y: f64, side: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + side - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + side - r, y + side - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + side - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// A blue tile with four squares; a red tile with the count while something is unread.
fn render(size: i32, unread: u32, indirect: bool) -> anyhow::Result<ImageSurface> {
    let surface = ImageSurface::create(Format::ARgb32, size, size)?;
    let cr = Context::new(&surface)?;
    let scale = f64::from(size) / 16.0;
    cr.scale(scale, scale);

    rounded_square(&cr, 0.0, 0.0, 16.0, 4.0);
    if unread > 0 {
        cr.set_source_rgb(0.84, 0.0, 0.08);
        cr.fill()?;
        let text = badge_text(unread);
        cr.select_font_face("Sans", FontSlant::Normal, FontWeight::Bold);
        cr.set_font_size(12.0);
        // Metrics hinted for 12 px would push the text off centre at other sizes.
        let mut options = FontOptions::new()?;
        options.set_hint_metrics(HintMetrics::Off);
        cr.set_font_options(&options);
        let extents = cr.text_extents(&text)?;
        if extents.width() > 0.0 && extents.height() > 0.0 {
            // Stretched upwards so that three characters stay readable at 16 px.
            let sx = (14.0 / extents.width()).min(1.15);
            let sy = (11.0 / extents.height()).min(sx * 1.6);
            cr.translate(8.0, 8.0);
            cr.scale(sx, sy);
            cr.move_to(
                -extents.x_bearing() - extents.width() / 2.0,
                -extents.y_bearing() - extents.height() / 2.0,
            );
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.show_text(&text)?;
        }
        return Ok(surface);
    }

    cr.set_source_rgb(0.04, 0.45, 0.93);
    cr.fill()?;
    cr.set_source_rgb(1.0, 1.0, 1.0);
    for (x, y) in [(3.0, 3.0), (9.0, 3.0), (3.0, 9.0), (9.0, 9.0)] {
        rounded_square(&cr, x, y, 4.0, 1.0);
    }
    cr.fill()?;
    if indirect {
        cr.arc(12.0, 12.0, 4.0, 0.0, 2.0 * PI);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.fill()?;
        cr.arc(12.0, 12.0, 3.0, 0.0, 2.0 * PI);
        cr.set_source_rgb(0.84, 0.0, 0.08);
        cr.fill()?;
    }
    Ok(surface)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(unread: u32, indirect: bool) -> TraySnapshot {
        TraySnapshot {
            unread,
            indirect,
            ..Default::default()
        }
    }

    fn pixel(surface: &mut gtk::cairo::ImageSurface, x: usize, y: usize) -> u32 {
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let at = y * stride + x * 4;
        u32::from_ne_bytes(data[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn badge_text_caps_above_ninety_nine() {
        assert_eq!(badge_text(1), "1");
        assert_eq!(badge_text(99), "99");
        assert_eq!(badge_text(100), "99+");
        assert_eq!(badge_text(u32::MAX), "99+");
    }

    #[test]
    fn description_gives_the_exact_unread_total() {
        assert_eq!(description(&snapshot(0, false)), "Switchboard");
        assert_eq!(description(&snapshot(0, true)), "Switchboard: new activity");
        assert_eq!(description(&snapshot(120, true)), "Switchboard: 120 unread");
    }

    #[test]
    fn rendered_icon_tells_idle_activity_and_unread_apart() {
        for size in [16, 22, 24] {
            let mut idle = render(size, 0, false).unwrap();
            let mut activity = render(size, 0, true).unwrap();
            let mut unread = render(size, 7, true).unwrap();
            let (dot, edge) = (size as usize * 13 / 16, size as usize / 2);
            assert_eq!(pixel(&mut idle, 0, 0), 0, "corner must stay transparent");
            assert_ne!(pixel(&mut idle, dot, dot), pixel(&mut activity, dot, dot));
            assert_ne!(pixel(&mut idle, edge, 1), pixel(&mut unread, edge, 1));
        }
    }

    #[test]
    fn a_timeout_never_overrides_an_answer_from_the_bus() {
        let next = next_sni_available;
        assert_eq!(next(None, &Message::EmbeddingChanged), None);
        assert_eq!(next(None, &Message::SniTimeout), Some(false));
        assert_eq!(next(Some(true), &Message::SniTimeout), Some(true));
        assert_eq!(next(Some(false), &Message::SniAvailable(true)), Some(true));
        assert_eq!(next(Some(true), &Message::SniAvailable(false)), Some(false));
    }

    #[test]
    fn queue_delivers_messages_from_other_threads_in_order() {
        let queue = Arc::new(Queue::default());
        let sender = Arc::clone(&queue);
        let thread = std::thread::spawn(move || {
            sender.send(Message::SniAvailable(true));
            std::thread::sleep(std::time::Duration::from_millis(50));
            sender.send(Message::User(TrayEvent::Quit));
        });
        let context = gtk::glib::MainContext::new();
        assert_eq!(context.block_on(queue.recv()), Message::SniAvailable(true));
        assert_eq!(
            context.block_on(queue.recv()),
            Message::User(TrayEvent::Quit)
        );
        thread.join().unwrap();
    }
}
