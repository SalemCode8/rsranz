use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use super::AppController;
use crate::ui::snippets::{open_snippet_dialog, SnippetAction, SnippetDialogAction};

impl AppController {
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
