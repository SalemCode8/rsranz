//! Puts text into a page the way an input method does. No script writes it, and the clipboard stays as
//! it is.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use webkit2gtk::{
    EditorStateExt, InputHints, InputMethodContext, InputMethodContextExt, InputPurpose,
    JavascriptResult, LoadEvent, WebView, WebViewExt,
};

use super::{give_keyboard, match_shell_shortcut};
use crate::domain::snippets::InlineTrigger;

/// How long a page may take to report a field.
const MAX_WAIT: Duration = Duration::from_secs(2);
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// WebKit tells of a selection only with the next frame of the page.
const FRAME: Duration = Duration::from_millis(50);
/// In milliseconds. A page that is busy answers late.
const MAX_KEY_DELAY: u32 = 60_000;

/// WebKit never sets both. It writes the hints anew when the page reports a text field with the
/// cursor, and drops every text that comes before that.
const NO_FIELD_YET: InputHints = InputHints::LOWERCASE.union(InputHints::UPPERCASE_CHARS);

/// An empty Quill editor keeps only the first line of a text, but all lines of one that replaces
/// another. A field that is almost full can lose its last two characters to this.
const SEED: &str = ";;";

/// The page cannot change what the names in it mean.
pub const SCRIPT_WORLD: &str = "switchboard";
/// The number of the frame of another site that has the cursor. One inside a closed component is not
/// seen.
const FIND_FRAME: &str = "
    (function find(page) {
        let field = page.activeElement;
        while (field?.shadowRoot) field = field.shadowRoot.activeElement;
        if (field?.contentDocument) return find(field.contentDocument);
        const frames = field?.getRootNode().querySelectorAll('iframe, frame, object, embed');
        return Array.from(frames ?? []).indexOf(field);
    })(document)";
const NO_FRAME: &str = "-1";

type OnDone = Box<dyn FnOnce(bool)>;
/// The frame that had the cursor, once the page has told it.
pub type CursorFrame = Rc<RefCell<Option<String>>>;

struct Typing {
    view: glib::WeakRef<WebView>,
    is_on_site: Box<dyn Fn() -> bool>,
    typed: usize,
    had_selection: bool,
    frame: CursorFrame,
    text: String,
    report: RefCell<Option<(InputMethodContext, glib::SignalHandlerId)>>,
    /// They watch the window of the page until the first key after the end.
    handlers: RefCell<Vec<glib::SignalHandlerId>>,
    /// Whether that window has had the keyboard since the snippet was chosen.
    was_active: Cell<bool>,
    has_press: Cell<bool>,
    /// The keys that the user has pressed since then.
    held: RefCell<Vec<gdk::EventKey>>,
    is_seeded: Cell<bool>,
    /// `None` once the end is known. Steps that come later do nothing.
    on_done: RefCell<Option<OnDone>>,
}

/// Replaces the `typed` characters before the cursor of the page with `text`. `on_done(false)`:
/// nothing was inserted. The page must be on screen and gets the keyboard, unless the user has gone on
/// to something else by then. Nothing is inserted in that case, and `on_done` does not run.
/// `had_selection` tells whether the text also replaces what is selected, `frame` where the characters
/// were typed, and `is_on_site` whether the page has not moved to another site.
pub fn type_into(
    view: &WebView,
    typed: usize,
    had_selection: bool,
    frame: CursorFrame,
    text: &str,
    is_on_site: impl Fn() -> bool + 'static,
    on_done: impl FnOnce(bool) + 'static,
) {
    let typing = Rc::new(Typing {
        view: view.downgrade(),
        is_on_site: Box::new(is_on_site),
        typed,
        had_selection,
        frame,
        text: text.to_string(),
        report: RefCell::default(),
        handlers: RefCell::default(),
        was_active: Cell::default(),
        has_press: Cell::default(),
        held: RefCell::default(),
        is_seeded: Cell::default(),
        on_done: RefCell::new(Some(Box::new(on_done))),
    });
    if let Some(window) = window_of(view) {
        typing.watch(&window);
    }
    glib::timeout_add_local_once(MAX_WAIT, {
        let typing = Rc::clone(&typing);
        move || {
            // The page has taken a part, so that the rest must follow however long it needs.
            if !typing.is_seeded.get() {
                typing.end(false);
            }
        }
    });
    typing.start();
}

fn find_frame(view: &WebView, on_answer: impl FnOnce(Option<String>) + 'static) {
    let done = move |answer: Result<JavascriptResult, glib::Error>| {
        let frame = answer.ok().and_then(|answer| answer.js_value());
        on_answer(frame.map(|frame| frame.to_string()));
    };
    view.run_javascript_in_world(FIND_FRAME, SCRIPT_WORLD, gio::Cancellable::NONE, done);
}

/// Asks the page for the frame that has the cursor now.
pub fn note_frame(view: &WebView) -> CursorFrame {
    let noted = CursorFrame::default();
    find_frame(view, {
        let noted = Rc::clone(&noted);
        move |frame| {
            noted.replace(frame);
        }
    });
    noted
}

pub fn has_selected_text(view: &WebView) -> bool {
    view.editor_state().is_some_and(|state| state.is_cut_available())
}

fn window_of(view: &WebView) -> Option<gtk::Window> {
    view.toplevel().and_downcast()
}

impl Typing {
    fn watch(self: &Rc<Self>, window: &gtk::Window) {
        self.was_active.set(window.is_active());
        let on_active = window.connect_is_active_notify({
            let typing = Rc::clone(self);
            move |_| typing.was_active.set(true)
        });
        let on_press = window.connect_key_press_event({
            let typing = Rc::clone(self);
            move |window, event| {
                typing.has_press.set(true);
                if typing.on_done.borrow().is_none() {
                    for handler in typing.handlers.take() {
                        window.disconnect(handler);
                    }
                }
                typing.hold(window, event)
            }
        });
        let on_release = window.connect_key_release_event({
            let typing = Rc::clone(self);
            move |window, event| {
                // The key that chose the snippet. Some chats send when Enter is released.
                if !typing.has_press.get() {
                    return glib::Propagation::Stop;
                }
                typing.hold(window, event)
            }
        });
        self.handlers.replace(vec![on_active, on_press, on_release]);
    }

    /// Keeps a key for the page back until the text is there.
    fn hold(&self, window: &gtk::Window, event: &gdk::EventKey) -> glib::Propagation {
        let is_for_page = |view: WebView| {
            view.is_mapped() && window.focused_widget().is_none_or(|focus| focus == view)
        };
        let is_held = self.on_done.borrow().is_some()
            && self.view.upgrade().is_some_and(is_for_page)
            && match_shell_shortcut(event).is_none();
        if is_held {
            self.held.borrow_mut().push(event.clone());
        }
        is_held.into()
    }

    /// Ends the wait if the page is gone or has moved to another site.
    fn view(&self) -> Option<WebView> {
        let is_waiting = self.on_done.borrow().is_some();
        let view = self.view.upgrade().filter(|_| (self.is_on_site)());
        if view.is_none() {
            self.end(false);
        }
        view.filter(|_| is_waiting)
    }

    /// Returns whether it was still waiting.
    fn stop_listening(&self) -> bool {
        let report = self.report.take();
        let is_waiting = report.is_some();
        if let Some((context, handler)) = report {
            context.disconnect(handler);
        }
        is_waiting
    }

    fn end(&self, is_done: bool) {
        // A handler that stays would put the text into a later field.
        self.stop_listening();
        let on_done = self.on_done.take();
        let held = self.held.take();
        if let Some(view) = self.view.upgrade().filter(|_| is_done) {
            for key in held {
                view.event(&key);
            }
        }
        // A dialog would get what the user is typing elsewhere.
        if let Some(on_done) = on_done.filter(|_| is_done || !self.has_user_left()) {
            on_done(is_done);
        }
    }

    /// A slow page can keep the snippet waiting while the user goes on somewhere else.
    fn has_user_left(&self) -> bool {
        let Some(view) = self.view.upgrade() else {
            return false;
        };
        let Some(window) = window_of(&view).filter(|_| view.is_mapped()) else {
            return true;
        };
        // A second click on "Insert" leaves the keyboard on that button.
        let is_elsewhere = |focus: gtk::Widget| focus != view && !focus.is::<gtk::Button>();
        window.focused_widget().is_some_and(is_elsewhere)
            || (self.was_active.get() && !window.is_active())
    }

    /// Goes on when the page has handled everything until now.
    fn after_answer(self: Rc<Self>, step: impl FnOnce(Rc<Self>) + 'static) {
        if let Some(view) = self.view() {
            // The binding drops the answer, but it comes at the right time.
            let done = move |_| step(self);
            view.can_execute_editing_command("InsertText", gio::Cancellable::NONE, done);
        }
    }

    fn start(self: Rc<Self>) {
        // The page reports its field again only if it had lost the keyboard.
        if let Some(window) = self.view().as_ref().and_then(window_of) {
            window.set_focus(None::<&gtk::Widget>);
        }
        glib::idle_add_local_once(move || self.after_answer(Self::ask_for_field));
    }

    fn ask_for_field(self: Rc<Self>) {
        let Some(view) = self.view() else {
            return;
        };
        let context = view.input_method_context().filter(|_| !self.has_user_left());
        let Some(context) = context else {
            return self.end(false);
        };
        context.set_input_hints(NO_FIELD_YET);
        let typing = Rc::clone(&self);
        let handler = context.connect_input_hints_notify(move |context| {
            let (typing, purpose) = (Rc::clone(&typing), context.input_purpose());
            typing.stop_listening();
            // WebKit is not ready before it has handled the whole report.
            glib::timeout_add_local_once(FRAME, move || {
                typing.after_answer(move |typing| typing.insert(purpose));
            });
        });
        self.report.replace(Some((context, handler)));
        if let Some(window) = window_of(&view) {
            window.present();
        }
        give_keyboard(&view);
        // Nothing comes if a script had put the cursor into the field while the page was without the
        // keyboard. The page has it now, so that losing it again helps.
        glib::timeout_add_local_once(RETRY_AFTER, move || {
            let has_keyboard = self.view().is_some_and(|view| view.has_focus());
            if has_keyboard && self.stop_listening() {
                self.start();
            }
        });
    }

    fn insert(self: Rc<Self>, purpose: InputPurpose) {
        let Some(view) = self.view() else {
            return;
        };
        let is_plain = purpose == InputPurpose::FreeForm;
        // The page has moved the cursor. `;;` was typed into a plain field.
        let is_other_field = self.typed > 0 && !is_plain;
        // Some fields select all their text when they get the cursor.
        let is_selected_by_page = has_selected_text(&view) && !self.had_selection;
        if is_other_field || is_selected_by_page {
            return self.end(false);
        }
        if self.typed > 0 {
            return self.replace_trigger(&view);
        }
        if !is_plain || !self.text.contains('\n') {
            return self.replace(0);
        }
        commit(&view, SEED);
        self.is_seeded.set(true);
        self.after_answer(|typing| typing.replace(SEED.len()));
    }

    /// While the user chooses, a frame of another site can take the cursor from the page.
    fn replace_trigger(self: Rc<Self>, view: &WebView) {
        find_frame(view, move |frame| {
            let is_in_page = frame.as_deref() == Some(NO_FRAME);
            if is_in_page || (frame.is_some() && frame == *self.frame.borrow()) {
                self.replace(self.typed);
            } else {
                self.end(false);
            }
        });
    }

    /// Some editors lose text if the characters are deleted first.
    fn replace(&self, typed: usize) {
        if let Some(view) = self.view() {
            for _ in 0..typed {
                view.execute_editing_command("MoveBackwardAndModifySelection");
            }
            commit(&view, &self.text);
            self.end(true);
        }
    }
}

fn commit(view: &WebView, text: &str) {
    if let Some(context) = view.input_method_context() {
        context.emit_by_name::<()>("committed", &[&text]);
    }
}

/// Calls `on_trigger` when the user types `;;` into a text field of the page. Only the input method
/// reports what is typed, so that nothing a page does by itself can look like it.
pub fn watch_trigger(view: &WebView, on_trigger: impl Fn() + 'static) {
    let Some(context) = view.input_method_context() else {
        return;
    };
    let trigger = Rc::new(RefCell::new(InlineTrigger::default()));
    view.connect_event({
        let (trigger, last_key) = (Rc::clone(&trigger), Cell::new(0));
        move |_, event| {
            if moves_cursor(event, &last_key) {
                trigger.borrow_mut().interrupted();
            }
            glib::Propagation::Proceed
        }
    });
    view.connect_load_changed({
        let trigger = Rc::clone(&trigger);
        move |_, event| {
            if event == LoadEvent::Committed {
                trigger.borrow_mut().interrupted();
            }
        }
    });
    let view = view.downgrade();
    context.connect_committed(move |context, text| {
        if context.input_purpose() != InputPurpose::FreeForm {
            return trigger.borrow_mut().interrupted();
        }
        let is_hit = trigger.borrow_mut().typed(text);
        if is_hit && view.upgrade().is_some_and(|view| view.has_focus()) {
            // At once, so that the next key goes to the list and not to the page.
            on_trigger();
        }
    });
}

/// Whether the next character may come after another one than the last. `last_key` is the time of the
/// last key press.
fn moves_cursor(event: &gdk::Event, last_key: &Cell<u32>) -> bool {
    use gdk::EventType::{ButtonPress, FocusChange, KeyPress, TouchBegin};
    let key = match event.event_type() {
        ButtonPress | FocusChange | TouchBegin => return true,
        KeyPress => event.downcast_ref::<gdk::EventKey>(),
        _ => None,
    };
    let Some(key) = key else {
        return false;
    };
    if is_second_time(key.time(), last_key.get()) {
        return false;
    }
    last_key.set(key.time());
    // Some keyboards need them for a semicolon.
    let is_shift = key.keyval().name().is_some_and(|name| {
        name.starts_with("Shift_") || name.starts_with("ISO_Level") || name == "Mode_switch"
    });
    let has_text = key.keyval().to_unicode().is_some_and(|ch| !ch.is_control())
        && !key.state().intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::MOD1_MASK);
    !is_shift && !has_text
}

/// WebKit sends a key that the page did not use once more, with its old time and maybe after later
/// keys. The clock starts again at 0 after 49 days.
fn is_second_time(time: u32, last_key: u32) -> bool {
    last_key.wrapping_sub(time) < MAX_KEY_DELAY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_comes_late_is_told_from_a_new_one() {
        for (time, last_key, is_second) in [
            (5000, 5000, true),
            (4000, 5000, true),
            (5001, 5000, false),
            (1, 0, false),
            (u32::MAX - 10, 5, true),
            (5, u32::MAX - 10, false),
            // The first key, or one after many days.
            (3_000_000_000, 0, false),
            (3_000_000_000, 5000, false),
        ] {
            assert_eq!(is_second_time(time, last_key), is_second, "{time} after {last_key}");
        }
    }
}
