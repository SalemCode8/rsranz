//! The questions of a page that wants to use a camera, the location and the like.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{atk, gdk, glib};
use webkit2gtk::{
    DeviceInfoPermissionRequest, GeolocationPermissionRequest, LoadEvent, MediaCaptureState,
    PermissionRequest, PermissionRequestExt, ResponsePolicyDecision, ResponsePolicyDecisionExt, URIResponseExt,
    UserMediaPermissionRequest, UserMediaPermissionRequestExt, WebView, WebViewExt,
};

use super::activity::Sound;
use super::{set_class, AppController};
use crate::domain::permissions::{AskingPage, Verdict};
use crate::domain::types::{PermissionKind, SitePermission};
use crate::platform::media::{can_call, can_share_screen};
use crate::platform::webkit_features::{is_for_clipboard, is_for_screen, is_main_document};
use crate::ui::icons::{icon_button, Icon};
use crate::ui::webviews::give_keyboard;

/// A question can appear under a click or a key press that was meant for the page.
pub(super) const ANSWER_DELAY: Duration = Duration::from_secs(1);
const SYNC_DELAY: Duration = Duration::from_millis(100);
const BAR_MAX_WIDTH: i32 = 560;
const BAR_MARGIN: i32 = 8;

const NO_CALLS: &str = "Recording works, but calls do not: this computer lacks GStreamer's WebRTC \
                        plugin (gst-plugins-bad).";
const NO_SCREEN: &str = "Screen sharing does not work on this computer. It needs GStreamer's \
                         PipeWire plugin and a desktop portal that can share the screen.";

enum Question {
    Permission { request: PermissionRequest, kinds: Vec<PermissionKind> },
    /// Only tells the user about it. The page has its refusal already.
    NoScreenSharing,
}

impl Question {
    fn is_about(&self, wanted: &[PermissionKind]) -> bool {
        match self {
            Self::Permission { kinds, .. } => kinds == wanted,
            Self::NoScreenSharing => wanted == [PermissionKind::Screen],
        }
    }

    fn answer(self, allow: bool) {
        if let Self::Permission { request, .. } = self {
            if allow {
                request.allow();
            } else {
                request.deny();
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    NotNow,
    Once,
    Always,
    Block,
}

struct Bar {
    root: gtk::Box,
    name: gtk::Label,
    question: gtk::Label,
    note: gtk::Label,
    answers: gtk::FlowBox,
    block: gtk::Button,
    once: gtk::Button,
    always: gtk::Button,
    close: gtk::Button,
}

/// What the shell knows about the page in a view. Only the signal handlers of the view keep it.
pub(super) struct Page {
    ctrl: Weak<RefCell<AppController>>,
    id: String,
    service_id: Option<String>,
    view: glib::WeakRef<WebView>,
    /// WebKit must not be asked about a view that is being taken down.
    closed: Cell<bool>,
    site: RefCell<AskingPage>,
    loads: Cell<u32>,
    waiting: RefCell<VecDeque<Question>>,
    bar: Bar,
    answers_count_from: Cell<Instant>,
    pub(super) sound: Sound,
    sync_queued: Cell<bool>,
}

fn build_bar() -> Bar {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    root.style_context().add_class("permission-bar");
    root.set_no_show_all(true);
    if let Some(accessible) = root.accessible() {
        accessible.set_role(atk::Role::Alert);
    }

    let line = |class: &str| {
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_line_wrap(true);
        // A site is never shortened, because its end tells who it belongs to.
        label.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.style_context().add_class(class);
        label
    };
    let (name, question, note) =
        (line("permission-name"), line("permission-question"), line("permission-note"));
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 3);
    for label in [&name, &question, &note] {
        texts.pack_start(label, false, false, 0);
    }
    let close = icon_button(Icon::Close, 12, None, Some("Not now (Esc)"));
    close.style_context().add_class("pill-btn");
    close.style_context().add_class("is-icon");
    close.set_valign(gtk::Align::Start);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    top.pack_start(&texts, true, true, 0);
    top.pack_end(&close, false, false, 0);
    root.pack_start(&top, false, false, 0);

    let answers = gtk::FlowBox::new();
    answers.set_selection_mode(gtk::SelectionMode::None);
    answers.set_max_children_per_line(3);
    answers.set_column_spacing(6);
    answers.set_row_spacing(6);
    answers.set_homogeneous(true);
    let add_answer = |text: &str| {
        let button = gtk::Button::with_label(text);
        button.style_context().add_class("pill-btn");
        answers.add(&button);
        if let Some(cell) = button.parent() {
            cell.set_can_focus(false);
        }
        button
    };
    let block = add_answer("Block");
    let once = add_answer("Allow once");
    once.set_tooltip_text(Some("Allow until the page is closed or loaded again"));
    let always = add_answer("Always allow");
    always.set_tooltip_text(Some("Do not ask again for this site in this service"));
    root.pack_start(&answers, false, false, 0);
    top.show_all();
    answers.show_all();

    Bar { root, name, question, note, answers, block, once, always, close }
}

fn kinds_of(request: &PermissionRequest) -> Vec<PermissionKind> {
    if let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() {
        if is_for_screen(media) {
            return vec![PermissionKind::Screen];
        }
        let camera = media.is_for_video_device().then_some(PermissionKind::Camera);
        let microphone = media.is_for_audio_device().then_some(PermissionKind::Microphone);
        return camera.into_iter().chain(microphone).collect();
    }
    if request.is::<GeolocationPermissionRequest>() {
        vec![PermissionKind::Location]
    } else if is_for_clipboard(request) {
        vec![PermissionKind::Clipboard]
    } else {
        Vec::new()
    }
}

/// WebKit also forgets then what it was allowed, and otherwise a reloaded page keeps that.
fn end_capture(view: &WebView) {
    view.set_camera_capture_state(MediaCaptureState::None);
    view.set_microphone_capture_state(MediaCaptureState::None);
    view.set_display_capture_state(MediaCaptureState::None);
}

/// Puts a view in a frame that shows what its page asks for, and watches its sound, camera and
/// microphone. The frame goes wherever the view would go. `id` names the page among all pages of
/// the app, and `service_id` is the service that answers are remembered for, if there is one.
pub(super) fn attach(
    ctrl: &Weak<RefCell<AppController>>,
    view: &WebView,
    id: &str,
    service_id: Option<&str>,
) -> gtk::Overlay {
    let page = Rc::new(Page {
        ctrl: ctrl.clone(),
        id: id.to_string(),
        service_id: service_id.map(str::to_string),
        view: view.downgrade(),
        closed: Cell::new(false),
        site: RefCell::default(),
        loads: Cell::new(0),
        waiting: RefCell::default(),
        bar: build_bar(),
        answers_count_from: Cell::new(Instant::now()),
        sound: Sound::default(),
        sync_queued: Cell::new(false),
    });

    let frame = gtk::Overlay::new();
    frame.set_hexpand(true);
    frame.set_vexpand(true);
    frame.add(view);
    frame.add_overlay(&page.bar.root);
    // On its own the frame does not give wrapped text the height that it needs.
    let bar = page.bar.root.downgrade();
    frame.connect_get_child_position(move |frame, child| {
        let bar = bar.upgrade().filter(|bar| child == bar.upcast_ref::<gtk::Widget>())?;
        let room = (frame.allocated_width() - 2 * BAR_MARGIN).min(BAR_MAX_WIDTH);
        let width = room.max(bar.preferred_width().0);
        let height = bar.preferred_height_for_width(width).1;
        let x = ((frame.allocated_width() - width) / 2).max(0);
        Some(gdk::Rectangle::new(x, BAR_MARGIN, width, height))
    });
    frame.show();

    page.connect_bar();
    page.connect_view(view);
    page.watch_activity(view);
    frame
}

impl Page {
    fn connect_bar(self: &Rc<Self>) {
        let bar = &self.bar;
        for (button, answer) in [
            (&bar.close, Answer::NotNow),
            (&bar.block, Answer::Block),
            (&bar.once, Answer::Once),
            (&bar.always, Answer::Always),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.answer(answer);
                }
            });
            let weak = Rc::downgrade(self);
            button.connect_button_press_event(move |_, _| {
                if let Some(page) = weak.upgrade().filter(|page| page.is_too_early()) {
                    page.delay_answers();
                }
                glib::Propagation::Proceed
            });
        }
        let weak = Rc::downgrade(self);
        bar.root.connect_map(move |_| {
            if let Some(page) = weak.upgrade() {
                page.delay_answers();
            }
        });
        let weak = Rc::downgrade(self);
        bar.root.connect_key_press_event(move |_, event| {
            let page = weak.upgrade().filter(|_| event.keyval() == gdk::keys::constants::Escape);
            page.map_or(glib::Propagation::Proceed, |page| {
                page.answer(Answer::NotNow);
                glib::Propagation::Stop
            })
        });
    }

    fn connect_view(self: &Rc<Self>, view: &WebView) {
        let page = Rc::clone(self);
        view.connect_permission_request(move |_, request| {
            page.on_request(request);
            true
        });
        let page = Rc::clone(self);
        view.connect_decide_policy(move |_, decision, _| {
            if let Some(decision) = decision.downcast_ref::<ResponsePolicyDecision>() {
                let uri = decision.response().and_then(|response| response.uri());
                let is_main = is_main_document(decision);
                page.site.borrow_mut().document_received(&uri.unwrap_or_default(), is_main);
            }
            false
        });
        let page = Rc::clone(self);
        view.connect_load_changed(move |view, event| match event {
            LoadEvent::Started => page.site.borrow_mut().load_started(),
            LoadEvent::Committed => {
                page.site.borrow_mut().committed(&view.uri().unwrap_or_default());
                end_capture(view);
                page.drop_questions();
            }
            _ => {}
        });
        // A page that waits to read the clipboard cannot start to load until it has an answer.
        let page = Rc::clone(self);
        view.connect_is_loading_notify(move |view| {
            if view.is_loading() {
                page.drop_questions();
            }
        });
        let page = Rc::clone(self);
        view.connect_web_process_terminated(move |_, _| page.drop_questions());
        let page = Rc::clone(self);
        view.connect_destroy(move |_| {
            page.closed.set(true);
            page.drop_questions();
            page.queue_sync();
        });
        let page = Rc::clone(self);
        view.connect_key_press_event(move |_, event| {
            if page.waiting.borrow().is_empty() {
                return glib::Propagation::Proceed;
            }
            match event.keyval() {
                gdk::keys::constants::F6 => page.bar.close.grab_focus(),
                gdk::keys::constants::Escape => page.answer(Answer::NotNow),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
    }

    fn remembered(&self) -> Vec<SitePermission> {
        let ctrl = self.ctrl.upgrade();
        let state = ctrl.as_ref().and_then(|ctrl| ctrl.try_borrow().ok());
        let service = state.as_ref().and_then(|c| {
            c.state.services.iter().find(|s| Some(&s.id) == self.service_id.as_ref())
        });
        service.map(|s| s.options.permissions.clone()).unwrap_or_default()
    }

    fn on_request(self: &Rc<Self>, request: &PermissionRequest) {
        let remembered = self.remembered();
        if request.is::<DeviceInfoPermissionRequest>() {
            if self.site.borrow().may_list_devices(&remembered) {
                request.allow();
            } else {
                request.deny();
            }
            return;
        }
        // Everything that the user is not asked about is refused.
        let kinds = kinds_of(request);
        let verdict = self.site.borrow().verdict(&remembered, &kinds);
        let is_waiting = || self.waiting.borrow().iter().any(|q| q.is_about(&kinds));
        match verdict {
            Verdict::Allow => request.allow(),
            Verdict::Ask if !is_waiting() => self.ask(request.clone(), kinds),
            _ => request.deny(),
        }
    }

    fn ask(self: &Rc<Self>, request: PermissionRequest, kinds: Vec<PermissionKind>) {
        if kinds != [PermissionKind::Screen] {
            self.add_question(Question::Permission { request, kinds });
            return;
        }
        let ctrl = self.ctrl.upgrade();
        let bus = ctrl.and_then(|ctrl| ctrl.try_borrow().ok()?.session_bus());
        let (weak, load) = (Rc::downgrade(self), self.loads.get());
        glib::spawn_future_local(async move {
            let works = can_share_screen(bus).await;
            match weak.upgrade().filter(|page| page.loads.get() == load && !page.closed.get()) {
                Some(page) if works => {
                    page.add_question(Question::Permission { request, kinds });
                }
                Some(page) => {
                    request.deny();
                    page.add_question(Question::NoScreenSharing);
                }
                None => request.deny(),
            }
        });
    }

    fn add_question(self: &Rc<Self>, question: Question) {
        let is_first = {
            let mut waiting = self.waiting.borrow_mut();
            waiting.push_back(question);
            waiting.len() == 1
        };
        if is_first {
            self.show_question();
        }
    }

    pub(super) fn is_asking(&self) -> bool {
        !self.waiting.borrow().is_empty()
    }

    /// The site on screen. The view can already name the address of a page that is still to come.
    pub(super) fn origin(&self) -> Option<String> {
        self.site.borrow().origin().map(str::to_string)
    }

    pub(super) fn live_view(&self) -> Option<WebView> {
        self.view.upgrade().filter(|_| !self.closed.get())
    }

    /// The page that asked is gone.
    fn drop_questions(self: &Rc<Self>) {
        self.loads.set(self.loads.get().wrapping_add(1));
        let dropped = self.waiting.take();
        if !dropped.is_empty() {
            dropped.into_iter().for_each(|question| question.answer(false));
            self.show_question();
        }
    }

    fn service_name(&self) -> Option<String> {
        let ctrl = self.ctrl.upgrade()?;
        let c = ctrl.try_borrow().ok()?;
        let service = c.state.services.iter().find(|s| Some(&s.id) == self.service_id.as_ref());
        service.map(|s| s.name.clone())
    }

    /// Shows the question that waits longest, or hides the bar when there is none.
    fn show_question(self: &Rc<Self>) {
        let bar = &self.bar;
        let text = self.waiting.borrow().front().map(|question| {
            let site = self.site.borrow();
            match question {
                Question::Permission { kinds, .. } => {
                    let records = |kind| kinds.contains(&kind);
                    let no_calls = !can_call()
                        && (records(PermissionKind::Camera) || records(PermissionKind::Microphone));
                    let notes = site.doubt().into_iter().chain(no_calls.then(|| NO_CALLS.into()));
                    let can_always = site.can_always_allow(kinds) && self.service_id.is_some();
                    let note = notes.collect::<Vec<_>>().join("\n");
                    (site.question(kinds), note, true, can_always)
                }
                Question::NoScreenSharing => {
                    let question = site.question(&[PermissionKind::Screen]);
                    (question, NO_SCREEN.to_string(), false, false)
                }
            }
        });
        if let Some((question, note, can_answer, can_always)) = text {
            // GTK takes text as a C string.
            let name = self.service_name().unwrap_or_default().replace('\0', "");
            bar.name.set_text(&name);
            bar.name.set_visible(!name.is_empty());
            bar.question.set_text(&question);
            bar.question.show();
            bar.note.set_text(&note);
            bar.note.set_visible(!note.is_empty());
            bar.answers.set_visible(can_answer);
            if let Some(cell) = bar.always.parent() {
                cell.set_visible(can_always);
            }
            let (label, tooltip) = if self.service_id.is_some() {
                ("Block", "Refuse now and do not ask again for this site in this service")
            } else {
                ("Don't allow", "Refuse this time")
            };
            bar.block.set_label(label);
            bar.block.set_tooltip_text(Some(tooltip));
            if let Some(accessible) = bar.root.accessible() {
                accessible.set_name(&format!("{name}: {question}"));
                accessible.set_description("Press F6 in the page to answer.");
            }
            self.delay_answers();
            bar.root.show();
            bar.root.queue_resize();
        } else {
            let top = bar.root.toplevel().and_then(|top| top.downcast::<gtk::Window>().ok());
            let focus = top.and_then(|window| window.focused_widget());
            let had_focus = focus.is_some_and(|focus| focus.is_ancestor(&bar.root));
            bar.root.hide();
            if let Some(view) = self.live_view().filter(|_| had_focus) {
                give_keyboard(&view);
            }
        }
        self.queue_sync();
    }

    fn is_too_early(&self) -> bool {
        Instant::now() < self.answers_count_from.get()
    }

    fn delay_answers(self: &Rc<Self>) {
        self.answers_count_from.set(Instant::now() + ANSWER_DELAY);
        set_class(&self.bar.answers, "is-too-early", true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(ANSWER_DELAY + Duration::from_millis(20), move || {
            if let Some(page) = weak.upgrade().filter(|page| !page.is_too_early()) {
                set_class(&page.bar.answers, "is-too-early", false);
            }
        });
    }

    fn answer(self: &Rc<Self>, answer: Answer) {
        if answer != Answer::NotNow && self.is_too_early() {
            self.delay_answers();
            return;
        }
        let Some(question) = self.waiting.borrow_mut().pop_front() else {
            return;
        };
        if let Question::Permission { kinds, .. } = &question {
            if matches!(answer, Answer::Always | Answer::Block) {
                self.remember(kinds, answer == Answer::Always);
            }
        }
        question.answer(matches!(answer, Answer::Once | Answer::Always));
        self.show_question();
    }

    fn remember(&self, kinds: &[PermissionKind], allowed: bool) {
        let site = self.site.borrow();
        let (Some(ctrl), Some(origin)) = (self.ctrl.upgrade(), site.origin()) else {
            return;
        };
        let Ok(mut c) = ctrl.try_borrow_mut() else {
            return;
        };
        let service =
            c.state.services.iter_mut().find(|s| Some(&s.id) == self.service_id.as_ref());
        if let Some(service) = service {
            service.options.remember_permission(origin, kinds, allowed);
            c.persist();
        }
    }

    /// Ends the use of the camera, the microphone and the screen by the page.
    pub(super) fn stop_capture(&self) {
        self.site.borrow_mut().stopped_by_user();
        if let Some(view) = self.live_view() {
            end_capture(&view);
        }
    }

    /// Tells the shell about a change, a little later: signals of WebKit come in groups, and they
    /// can come while the controller is in use.
    pub(super) fn queue_sync(self: &Rc<Self>) {
        if self.sync_queued.replace(true) {
            return;
        }
        let page = Rc::clone(self);
        glib::timeout_add_local_once(SYNC_DELAY, move || {
            page.sync_queued.set(false);
            let Some(ctrl) = page.ctrl.upgrade() else {
                return;
            };
            let Ok(mut c) = ctrl.try_borrow_mut() else {
                page.queue_sync();
                return;
            };
            let this = Rc::downgrade(&page);
            if !page.closed.get() {
                c.pages.insert(page.id.clone(), this);
            } else if c.pages.get(&page.id).is_some_and(|known| known.ptr_eq(&this)) {
                c.pages.remove(&page.id);
            }
            c.show_activity(&page.id);
        });
    }
}
