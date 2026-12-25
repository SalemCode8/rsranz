//! When the mini window opens and closes by itself.
//!
//! A user leaves a call when its service is no longer on the stage of the main window: they chose
//! another service, a browser tab or another workspace, or its split view ended. A service beside
//! another one in a split view is still on the stage. Hiding or minimizing the main window leaves
//! nothing, so no window opens then, and one that is open stays on screen. Do not disturb silences
//! the mini window like every other page and does not keep it from opening.

use super::types::{AppState, DomainError, MiniWindow};

/// What has to be done with the page of a service.
#[derive(Debug, PartialEq, Eq)]
pub enum MiniMove {
    Open(String),
    Return(String),
}

impl AppState {
    pub fn is_in_mini_window(&self, service_id: &str) -> bool {
        self.mini_window.as_ref().is_some_and(|mini| mini.service_id == service_id)
    }

    /// Moves a service to the mini window at the request of the user, and returns the service
    /// that has to leave it.
    pub fn open_mini_window(&mut self, service_id: &str) -> Result<Option<String>, DomainError> {
        // Has the same checks and leaves the split view and hibernation too.
        self.popout_service(service_id)?;
        self.popped_out_ids.retain(|id| id != service_id);
        let mini = MiniWindow { service_id: service_id.to_string(), follows_call: false };
        Ok(self.mini_window.replace(mini).map(|previous| previous.service_id))
    }

    /// The services whose pages the main window shows.
    pub fn on_stage(&self) -> Vec<String> {
        if self.active_tab_id.is_some() {
            return Vec::new();
        }
        let shown = if self.is_split_shown() {
            [&self.split.primary_id, &self.split.secondary_id]
        } else {
            [&self.active_service_id, &None]
        };
        shown.into_iter().flatten().filter(|id| self.has_page_in_main_window(id)).cloned().collect()
    }

    /// Whether the split view is what a service shows. A disabled one shows a card instead.
    pub fn is_split_shown(&self) -> bool {
        self.split.enabled && self.active_service().is_none_or(|service| service.options.enabled)
    }

    fn has_page_in_main_window(&self, service_id: &str) -> bool {
        self.is_enabled(service_id)
            && !self.is_popped_out(service_id)
            && !self.is_hibernated(service_id)
    }

    /// Lets the mini window follow a call after a change. `before` is what was on the stage.
    pub fn follow_call(
        &mut self,
        before: &[String],
        in_call: impl Fn(&str) -> bool,
    ) -> Vec<MiniMove> {
        let mut moves = Vec::new();
        let is_shown = |id: &String| {
            self.active_service_id.as_ref() == Some(id)
                || self.is_split_shown() && self.split_involves(id)
        };
        let is_back = self.active_tab_id.is_none()
            && self.mini_window.as_ref().is_some_and(|mini| is_shown(&mini.service_id));
        if let Some(mini) = self.mini_window.take_if(|mini| mini.follows_call && is_back) {
            moves.push(MiniMove::Return(mini.service_id));
        }
        if !self.settings.auto_mini_window || self.mini_window.is_some() {
            return moves;
        }
        let stage = self.on_stage();
        let left = before.iter().find(|id| {
            !stage.contains(id) && self.has_page_in_main_window(id) && in_call(id)
        });
        if let Some(id) = left {
            self.mini_window = Some(MiniWindow { service_id: id.clone(), follows_call: true });
            moves.push(MiniMove::Open(id.clone()));
        }
        moves
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::state::sanitize_loaded_state;
    use crate::domain::types::{BrowserTab, RailEntry};

    /// Services a, b and c in the first workspace, d in the second; a is active.
    fn state() -> AppState {
        let mut state = AppState::initial_with_id(|| "one".to_string());
        let other = state.create_workspace("Other", "", "", || "two".to_string()).unwrap();
        for (id, workspace) in [("a", "one"), ("b", "one"), ("c", "one"), ("d", other.as_str())] {
            let make_id = || id.to_string();
            state.create_service(id, "x.test", Some(workspace), "", "", false, make_id).unwrap();
        }
        state.activate_service("a").unwrap();
        state.settings.auto_mini_window = true;
        state
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn open(id: &str) -> MiniMove {
        MiniMove::Open(id.to_string())
    }

    fn back(id: &str) -> MiniMove {
        MiniMove::Return(id.to_string())
    }

    /// Makes a change while `calls` use a camera, and lets the mini window follow.
    fn change(state: &mut AppState, calls: &[&str], act: impl FnOnce(&mut AppState)) -> Vec<MiniMove> {
        let before = state.on_stage();
        act(state);
        state.follow_call(&before, |id| calls.contains(&id))
    }

    #[test]
    fn a_call_moves_out_when_left_and_back_when_opened() {
        let mut state = state();
        let mut go = |calls: &[&str], id: &str| {
            change(&mut state, calls, |s| s.activate_service(id).unwrap())
        };
        assert_eq!(go(&[], "b"), []);
        assert_eq!(go(&["c"], "a"), []);
        for _ in 0..3 {
            assert_eq!(go(&["a"], "b"), [open("a")]);
            assert_eq!(go(&["a"], "c"), []);
            // It comes back even when the call has ended.
            assert_eq!(go(&[], "a"), [back("a")]);
        }
        assert_eq!(state.on_stage(), ids(&["a"]));
    }

    #[test]
    fn a_change_that_leaves_no_call_moves_nothing() {
        let mut state = state();
        assert_eq!(change(&mut state, &["a"], |s| { s.toggle_theme(); }), []);
        assert_eq!(change(&mut state, &["a"], |s| s.popout_service("a").unwrap()), []);
        assert_eq!(change(&mut state, &["a"], |s| s.bring_back_service("a")), []);
        assert_eq!(change(&mut state, &["a"], |s| s.hibernate_service("a").unwrap()), []);
        assert_eq!(change(&mut state, &["a"], |s| s.activate_service("a").unwrap()), []);
        assert_eq!(change(&mut state, &["a"], |s| s.set_service_enabled("a", false).unwrap()), []);
        assert_eq!(change(&mut state, &["b"], |s| s.activate_service("b").unwrap()), []);
        assert_eq!(change(&mut state, &["b"], |s| s.delete_service("b").unwrap()), []);
    }

    #[test]
    fn nothing_opens_while_the_setting_is_off() {
        let mut state = state();
        state.settings.auto_mini_window = false;
        assert_eq!(change(&mut state, &["a"], |s| s.activate_service("b").unwrap()), []);
        state.settings.auto_mini_window = true;
        state.activate_service("a").unwrap();
        assert_eq!(change(&mut state, &["a"], |s| s.activate_service("b").unwrap()), [open("a")]);
        // One that is open still returns.
        state.settings.auto_mini_window = false;
        assert_eq!(change(&mut state, &["a"], |s| s.activate_service("a").unwrap()), [back("a")]);
    }

    #[test]
    fn a_split_view_keeps_both_calls_on_the_stage() {
        let mut state = state();
        let calls = ["a", "b"];
        let split = |s: &mut AppState| s.enable_split("a", "b", None).unwrap();
        assert_eq!(change(&mut state, &calls, split), []);
        assert_eq!(change(&mut state, &calls, AppState::swap_split), []);
        // The pane that stays is the active one, which is b after the swap.
        assert_eq!(change(&mut state, &calls, AppState::disable_split), [open("a")]);
        assert_eq!(
            change(&mut state, &calls, |s| s.activate_service("a").unwrap()),
            [back("a"), open("b")]
        );
        assert_eq!(change(&mut state, &["c"], |s| s.activate_service("c").unwrap()), []);
        assert_eq!(state.on_stage(), ids(&["c"]));
    }

    #[test]
    fn a_workspace_switch_leaves_and_returns() {
        let mut state = state();
        let go = |id: &'static str| move |s: &mut AppState| s.activate_workspace(id).unwrap();
        assert_eq!(change(&mut state, &["a"], go("two")), [open("a")]);
        assert_eq!(change(&mut state, &["a"], go("one")), [back("a")]);
        let entry = RailEntry::Service("a".to_string());
        let moved = |s: &mut AppState| s.place_in_rail(&entry, "two", None);
        assert_eq!(change(&mut state, &["a"], moved), [open("a")]);
    }

    #[test]
    fn a_browser_tab_covers_the_stage() {
        let mut state = state();
        state.tabs.push(BrowserTab {
            id: "tab".to_string(),
            workspace_id: "one".to_string(),
            service_id: None,
            url: "https://x.test".to_string(),
            title: String::new(),
        });
        let show = |s: &mut AppState| s.active_tab_id = Some("tab".to_string());
        assert_eq!(change(&mut state, &["a"], show), [open("a")]);
        assert_eq!(change(&mut state, &["a"], |_| {}), []);
        assert_eq!(change(&mut state, &["a"], |s| s.active_tab_id = None), [back("a")]);
    }

    #[test]
    fn a_call_returns_to_its_split_view_when_the_other_half_is_opened() {
        let mut state = state();
        state.enable_split("a", "b", None).unwrap();
        let show = |s: &mut AppState| s.active_tab_id = Some("tab".to_string());
        assert_eq!(change(&mut state, &["a"], show), [open("a")]);
        assert_eq!(change(&mut state, &["a"], |s| s.activate_service("b").unwrap()), [back("a")]);
        assert_eq!(state.on_stage(), ids(&["a", "b"]));
    }

    #[test]
    fn a_disabled_service_covers_the_split_view() {
        let mut state = state();
        state.set_service_enabled("c", false).unwrap();
        state.enable_split("a", "b", None).unwrap();
        let mut go = |id: &str| change(&mut state, &["a"], |s| s.activate_service(id).unwrap());
        assert_eq!(go("c"), [open("a")]);
        assert_eq!(go("c"), []);
        assert_eq!(go("b"), [back("a")]);
    }

    #[test]
    fn a_window_the_user_opened_stays_until_they_close_it() {
        let mut state = state();
        assert_eq!(state.open_mini_window("a"), Ok(None));
        assert!(state.is_popped_out("a") && state.popped_out_ids.is_empty());
        assert_eq!(change(&mut state, &["a"], |s| s.activate_service("b").unwrap()), []);
        // There is one mini window, and a call does not take it from the user.
        assert_eq!(change(&mut state, &["b"], |s| s.activate_service("a").unwrap()), []);
        assert!(state.is_in_mini_window("a") && state.on_stage().is_empty());
        assert_eq!(state.open_mini_window("b"), Ok(Some("a".to_string())));
        assert!(!state.is_popped_out("a"));
        state.bring_back_service("b");
        assert_eq!(state.mini_window, None);
    }

    #[test]
    fn a_window_that_was_closed_during_a_call_stays_closed() {
        let mut state = state();
        assert_eq!(change(&mut state, &["a"], |s| s.activate_service("b").unwrap()), [open("a")]);
        assert_eq!(change(&mut state, &["a"], |s| s.bring_back_service("a")), []);
        assert_eq!(change(&mut state, &["a"], |s| s.activate_service("c").unwrap()), []);
    }

    #[test]
    fn the_mini_window_ends_with_its_page_and_is_not_saved() {
        type Act = fn(&mut AppState);
        let endings: [Act; 4] = [
            |s| s.hibernate_service("a").unwrap(),
            |s| s.set_service_enabled("a", false).unwrap(),
            |s| s.delete_service("a").unwrap(),
            |s| s.popout_service("a").unwrap(),
        ];
        for end in endings {
            let mut state = state();
            state.open_mini_window("a").unwrap();
            end(&mut state);
            assert_eq!(state.mini_window, None);
        }
        let mut state = state();
        state.popout_service("a").unwrap();
        state.open_mini_window("a").unwrap();
        let saved = serde_json::to_string(&state).unwrap();
        let loaded = sanitize_loaded_state(serde_json::from_str(&saved).unwrap()).unwrap();
        assert!(!loaded.is_popped_out("a"));
        state.set_service_enabled("b", false).unwrap();
        assert_eq!(state.open_mini_window("b"), Err(DomainError::ServiceDisabled));
        assert!(state.is_in_mini_window("a"));
    }

    #[test]
    fn opening_the_mini_window_ends_a_split_view_with_that_service() {
        let mut state = state();
        state.enable_split("a", "b", None).unwrap();
        state.open_mini_window("b").unwrap();
        assert!(!state.split.enabled);
        assert_eq!(state.enable_split("a", "b", None), Err(DomainError::SplitPoppedOut));
    }
}
