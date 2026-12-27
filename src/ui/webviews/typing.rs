//! Puts text into a page the way an input method does. No script runs, and the clipboard stays as
//! it is.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use webkit2gtk::{
    InputHints, InputMethodContext, InputMethodContextExt, InputPurpose, WebView, WebViewExt,
};

use super::give_keyboard;
use crate::domain::permissions::origin_of;

const MAX_WAIT: Duration = Duration::from_secs(2);
const RETRY_AFTER: Duration = Duration::from_secs(1);

/// WebKit never sets both. It writes the hints anew when the page reports a text field with the
/// cursor, and drops every text that comes before that.
const NO_FIELD_YET: InputHints = InputHints::LOWERCASE.union(InputHints::UPPERCASE_CHARS);

/// An empty Quill editor keeps only the first line of a text, but all lines of one that replaces
/// another. A field that is almost full can lose its last two characters to this.
const SEED: &str = ";;";

type OnDone = Box<dyn FnOnce(bool)>;

struct Typing {
    view: glib::WeakRef<WebView>,
    origin: Option<String>,
    typed: usize,
    text: String,
    report: RefCell<Option<(InputMethodContext, glib::SignalHandlerId)>>,
    /// `None` once the end is known. Steps that come later do nothing.
    on_done: RefCell<Option<OnDone>>,
}

/// Replaces the `typed` characters before the cursor of the page with `text`. `on_done(false)`:
/// nothing was inserted. The page must be on screen and gets the keyboard.
pub fn type_into(view: &WebView, typed: usize, text: &str, on_done: impl FnOnce(bool) + 'static) {
    let typing = Rc::new(Typing {
        view: view.downgrade(),
        origin: origin(view),
        typed,
        text: text.to_string(),
        report: RefCell::default(),
        on_done: RefCell::new(Some(Box::new(on_done))),
    });
    glib::timeout_add_local_once(MAX_WAIT, {
        let typing = Rc::clone(&typing);
        move || typing.end(false)
    });
    typing.start();
}

fn origin(view: &WebView) -> Option<String> {
    origin_of(&view.uri()?)
}

fn window_of(view: &WebView) -> Option<gtk::Window> {
    view.toplevel().and_downcast()
}

impl Typing {
    /// Ends the wait if the page is gone or has moved to another site.
    fn view(&self) -> Option<WebView> {
        let is_waiting = self.on_done.borrow().is_some();
        let view = self.view.upgrade().filter(|view| origin(view) == self.origin);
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
        if let Some(on_done) = on_done {
            on_done(is_done);
        }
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
        let Some(context) = view.input_method_context() else {
            return self.end(false);
        };
        context.set_input_hints(NO_FIELD_YET);
        let typing = Rc::clone(&self);
        let handler = context.connect_input_hints_notify(move |context| {
            let (typing, purpose) = (Rc::clone(&typing), context.input_purpose());
            typing.stop_listening();
            // WebKit is not ready before it has handled the whole report.
            glib::idle_add_local_once(move || typing.insert(purpose));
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
        let needs_seed =
            self.typed == 0 && self.text.contains('\n') && purpose == InputPurpose::FreeForm;
        if !needs_seed {
            let typed = self.typed;
            return self.replace(typed);
        }
        if let Some(view) = self.view() {
            commit(&view, SEED);
            self.after_answer(|typing| typing.replace(SEED.len()));
        }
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
