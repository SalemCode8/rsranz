use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib};
use webkit2gtk::WebView;

use super::permissions::{Page, ANSWER_DELAY};
use super::AppController;
use crate::domain::magic_bar::{snippet_item, MagicBarItem};
use crate::domain::snippets::{fits, Template};
use crate::domain::types::PanelPage;
use crate::ui::dialogs::open_question_dialog;
use crate::ui::snippets::{
    open_fill_dialog, open_snippet_dialog, SnippetAction, SnippetDialogAction,
};
use crate::ui::webviews::{has_selected_text, type_into, CursorFrame};

/// The page that gets a snippet. It is fixed before the user chooses one.
#[derive(Clone)]
pub(super) struct SnippetTarget {
    view: glib::WeakRef<WebView>,
    page: Weak<Page>,
    pub(super) name: String,
    origin: String,
    /// How many characters before the cursor the snippet replaces.
    pub(super) typed: usize,
    /// Whether it also replaces what the user had selected.
    pub(super) had_selection: bool,
    /// Where `;;` was typed.
    pub(super) frame: CursorFrame,
}

impl SnippetTarget {
    /// `None` if the user does not see it any more, or if it moved to another site.
    pub(super) fn view(&self) -> Option<WebView> {
        self.view.upgrade().filter(|view| view.is_mapped() && self.is_on_site())
    }

    fn is_on_site(&self) -> bool {
        self.page.upgrade().and_then(|page| page.origin()).as_ref() == Some(&self.origin)
    }

    /// The window that the user is in after `;;`. The main one can be minimized, and with it all that
    /// belongs to it.
    pub(super) fn own_window(&self) -> Option<gtk::Window> {
        let view = self.view.upgrade().filter(|_| self.typed > 0)?;
        view.toplevel().and_downcast()
    }
}

impl AppController {
    /// The page that the user is on.
    pub(super) fn snippet_target(&self) -> Option<SnippetTarget> {
        let view = self.page_in_use()?;
        let id = self.pool.id_of(view)?;
        let name = self.name_of(&id)?;
        let page = self.page(id.name())?;
        let origin = page.origin()?;
        let had_selection = has_selected_text(view);
        let (view, page) = (view.downgrade(), Rc::downgrade(&page));
        let frame = CursorFrame::default();
        Some(SnippetTarget { view, page, name, origin, typed: 0, had_selection, frame })
    }

    /// All snippets for the Magic Bar. The panel tells why there are none if reading them fails.
    pub(super) fn snippet_items(&mut self, target: &SnippetTarget) -> Vec<MagicBarItem> {
        let snippets = self.with_database(|database| database.snippets()).unwrap_or_default();
        snippets.iter().map(|snippet| snippet_item(snippet, &target.name)).collect()
    }

    fn window_over(&self, target: &SnippetTarget) -> gtk::Window {
        target.own_window().unwrap_or_else(|| self.window.clone().upcast())
    }

    /// Asks for what the snippet leaves open, and puts it where the cursor of the page is.
    pub(super) fn insert_snippet(ctrl: &Rc<RefCell<Self>>, id: &str, target: SnippetTarget) {
        let read = ctrl.borrow_mut().with_database(|database| database.snippet(id));
        let snippet = match read {
            Ok(Some(snippet)) => snippet,
            Ok(None) => return,
            Err(reason) => {
                Self::open_panel(ctrl, PanelPage::Snippets);
                ctrl.borrow().snippets.say(Some(&reason));
                return;
            }
        };
        let template = Template::parse(&snippet.body);
        let questions = template.questions();
        if questions.is_empty() {
            return Self::fill_snippet(ctrl, template, Vec::new(), target);
        }
        let window = ctrl.borrow().window_over(&target);
        let ctrl = Rc::clone(ctrl);
        open_fill_dialog(&window, &snippet.name, &questions, move |answers| {
            Self::fill_snippet(&ctrl, template, answers, target);
        });
    }

    fn fill_snippet(
        ctrl: &Rc<RefCell<Self>>,
        template: Template,
        answers: Vec<(String, String)>,
        target: SnippetTarget,
    ) {
        let uses_clipboard = template.uses_clipboard();
        let window = ctrl.borrow().window_over(&target);
        let insert = {
            let ctrl = Rc::clone(ctrl);
            move |clipboard: &str| {
                let today = glib::DateTime::now_local().and_then(|now| now.format("%x"));
                let today = today.map(String::from).unwrap_or_default();
                Self::insert_text(&ctrl, template.fill(&today, clipboard, &answers), target.clone());
            }
        };
        if !uses_clipboard {
            return insert("");
        }
        let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        clipboard.request_text(move |_, text| {
            if let Some(text) = text.filter(|text| !text.is_empty()) {
                return insert(text);
            }
            let title = "There is no text in the clipboard";
            let message = "The snippet has a place for it.";
            let labels = ["Insert without it", "Cancel"];
            let insert = Rc::new(insert);
            let on_answer = move |yes| {
                if yes {
                    // The page can only take the keyboard when the dialog is closed.
                    let insert = Rc::clone(&insert);
                    glib::idle_add_local_once(move || insert(""));
                }
            };
            let class = "btn-primary";
            open_question_dialog(&window, title, message, labels, class, ANSWER_DELAY, on_answer);
        });
    }

    fn insert_text(ctrl: &Rc<RefCell<Self>>, text: String, target: SnippetTarget) {
        if text.is_empty() {
            return;
        }
        if !fits(&text) {
            let reason = "It has more than 100,000 characters or more than 500 lines.";
            return Self::offer_copy(ctrl, reason, text, &target);
        }
        let (view, typed, typed_text) = (target.view(), target.typed, text.clone());
        let (had_selection, frame) = (target.had_selection, Rc::clone(&target.frame));
        let is_on_site = {
            let target = target.clone();
            move || target.is_on_site()
        };
        let on_done = {
            let ctrl = Rc::clone(ctrl);
            move |is_done| {
                if is_done {
                    return;
                }
                let name = &target.name;
                let reason = match target.view() {
                    Some(_) => format!(
                        "Click into a text field of {name} first, or copy the text and paste it there."
                    ),
                    None => format!("The page of {name} is gone or has moved to another site."),
                };
                Self::offer_copy(&ctrl, &reason, text, &target);
            }
        };
        match view {
            Some(view) => {
                type_into(&view, typed, had_selection, frame, &typed_text, is_on_site, on_done);
            }
            None => on_done(false),
        }
    }

    /// Only this puts a snippet into the clipboard, and only if the user wants it.
    fn offer_copy(
        ctrl: &Rc<RefCell<Self>>,
        reason: &str,
        text: String,
        target: &SnippetTarget,
    ) {
        let window = ctrl.borrow().window_over(target);
        let title = "The snippet was not inserted";
        let labels = ["Copy text", "Close"];
        let on_answer = move |yes| {
            if yes {
                gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&text);
            }
        };
        let class = "btn-primary";
        open_question_dialog(&window, title, reason, labels, class, ANSWER_DELAY, on_answer);
    }

    pub(super) fn show_snippets(ctrl: &Rc<RefCell<Self>>) {
        let page = Rc::clone(&ctrl.borrow().snippets);
        page.turn_on();
        let read = ctrl.borrow_mut().with_database(|database| database.snippets());
        match read {
            Ok(snippets) => page.show(snippets),
            Err(reason) => page.turn_off(&reason),
        }
    }

    pub(super) fn run_snippet_action(ctrl: &Rc<RefCell<Self>>, action: SnippetAction) {
        let page = Rc::clone(&ctrl.borrow().snippets);
        page.say(None);
        let done = match action {
            SnippetAction::New => Self::edit_snippet(ctrl, None),
            SnippetAction::Edit(id) => Self::edit_snippet(ctrl, Some(&id)),
            SnippetAction::Insert(id) => {
                let target = ctrl.borrow().snippet_target();
                let target = target.ok_or("There is no web page to insert it into.".to_string());
                target.map(|target| Self::insert_snippet(ctrl, &id, target))
            }
        };
        if let Err(reason) = done {
            page.say(Some(&reason));
        }
    }

    /// Opens the dialog for a new one, or for the one with this `id`.
    fn edit_snippet(ctrl: &Rc<RefCell<Self>>, id: Option<&str>) -> Result<(), String> {
        let snippet = match id {
            Some(id) => ctrl.borrow_mut().with_database(|database| database.snippet(id))?,
            None => None,
        };
        if id.is_some() && snippet.is_none() {
            return Ok(());
        }
        let window = ctrl.borrow().window.clone();
        let ctrl = Rc::clone(ctrl);
        open_snippet_dialog(window.upcast_ref(), snippet, move |action| {
            ctrl.borrow_mut().with_database(|database| match action {
                SnippetDialogAction::Save(snippet) => database.save_snippet(snippet),
                SnippetDialogAction::Delete(id) => database.delete_snippet(id),
            })?;
            Self::show_snippets(&ctrl);
            Ok(())
        });
        Ok(())
    }
}
