use gtk::gio::prelude::*;
use gtk::{gio, glib};

/// The installer puts it there. Without it, no other program can open a link in this one.
const DESKTOP_ENTRY: &str = "switchboard-native.desktop";

/// The program that opens the links of an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Nobody,
    Switchboard,
    Another,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Claim,
    Release,
}

/// Links of another program stay with it. Only the user can take them, in the settings.
fn next_step(owner: Owner, has_service: bool, is_refused: bool) -> Option<Step> {
    match owner {
        Owner::Nobody if has_service && !is_refused => Some(Step::Claim),
        Owner::Switchboard if !has_service => Some(Step::Release),
        _ => None,
    }
}

fn content_type(scheme: &str) -> String {
    format!("x-scheme-handler/{scheme}")
}

fn is_switchboard(app: &gio::AppInfo) -> bool {
    app.id().is_some_and(|id| id == DESKTOP_ENTRY)
}

/// The user's own list of programs. GLib would replace a list that it cannot read by an empty one.
fn user_list() -> Result<glib::KeyFile, String> {
    let list = glib::KeyFile::new();
    let path = glib::user_config_dir().join("mimeapps.list");
    match list.load_from_file(&path, glib::KeyFileFlags::NONE) {
        Err(err) if err.is::<glib::KeyFileError>() => {
            Err(format!("Repair {} first: {err}", path.display()))
        }
        _ => Ok(list),
    }
}

fn names_another(list: &glib::KeyFile, content_type: &str) -> bool {
    let programs = list.string("Default Applications", content_type);
    programs.is_ok_and(|ids| ids.split(';').any(|id| !id.is_empty() && id != DESKTOP_ENTRY))
}

fn owner(scheme: &str) -> Result<Owner, String> {
    let content_type = content_type(scheme);
    Ok(match gio::AppInfo::default_for_type(&content_type, false) {
        Some(app) if is_switchboard(&app) => Owner::Switchboard,
        Some(_) => Owner::Another,
        // It may be missing only for now, for example during its update.
        None if names_another(&user_list()?, &content_type) => Owner::Another,
        None => Owner::Nobody,
    })
}

pub fn is_ours(scheme: &str) -> bool {
    owner(scheme) == Ok(Owner::Switchboard)
}

/// Makes this app open the links, instead of any other program.
pub fn claim(scheme: &str) -> Result<(), String> {
    let entry = gio::DesktopAppInfo::new(DESKTOP_ENTRY);
    let entry = entry.ok_or("Install Switchboard first, so that other programs can find it.")?;
    user_list()?;
    let content_type = content_type(scheme);
    let earlier = gio::AppInfo::default_for_type(&content_type, false);
    if let Some(earlier) = earlier.filter(|app| !is_switchboard(app)) {
        // `hand_back` finds it there.
        let _ = earlier.set_as_last_used_for_type(&content_type);
    }
    let claimed = entry.set_as_default_for_type(&content_type);
    claimed.map_err(|err| format!("Cannot change which program opens these links: {err}"))?;
    if is_ours(scheme) {
        return Ok(());
    }
    hand_back(&content_type);
    Err("Another setting of your desktop keeps these links with a different program.".to_string())
}

/// Gives the links back to the program that had them before, if there is one.
pub fn release(scheme: &str) -> Result<(), String> {
    if !is_ours(scheme) {
        return Ok(());
    }
    user_list()?;
    hand_back(&content_type(scheme));
    if is_ours(scheme) {
        return Err("Cannot change which program opens these links.".to_string());
    }
    Ok(())
}

fn hand_back(content_type: &str) {
    let programs = gio::AppInfo::recommended_for_type(content_type);
    let earlier = programs.into_iter().find(|app| !is_switchboard(app));
    // `remove_supports_type` would leave this app as the default.
    gio::AppInfo::reset_type_associations(content_type);
    if let Some(earlier) = earlier {
        let now = gio::AppInfo::default_for_type(content_type, false);
        if now.and_then(|app| app.id()) != earlier.id() {
            let _ = earlier.set_as_default_for_type(content_type);
        }
    }
}

/// Follows a change of the services: takes links that nobody opens, and gives up those without a
/// service.
pub fn follow_services(scheme: &str, has_service: bool, is_refused: bool) -> Result<(), String> {
    if gio::DesktopAppInfo::new(DESKTOP_ENTRY).is_none() {
        return Ok(());
    }
    match next_step(owner(scheme)?, has_service, is_refused) {
        Some(Step::Claim) => claim(scheme),
        Some(Step::Release) => release(scheme),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_only_taken_from_nobody_and_kept_with_a_service() {
        for (owner, has_service, is_refused, step) in [
            (Owner::Nobody, true, false, Some(Step::Claim)),
            (Owner::Nobody, true, true, None),
            (Owner::Nobody, false, false, None),
            (Owner::Another, true, false, None),
            (Owner::Another, false, false, None),
            (Owner::Switchboard, true, false, None),
            (Owner::Switchboard, false, false, Some(Step::Release)),
            (Owner::Switchboard, false, true, Some(Step::Release)),
        ] {
            assert_eq!(next_step(owner, has_service, is_refused), step, "{owner:?} {has_service} {is_refused}");
        }
    }

    #[test]
    fn a_program_that_the_user_chose_counts_even_if_it_is_missing() {
        for (programs, expected) in [
            ("x/wa=other.desktop", true),
            ("x/wa=switchboard-native.desktop;other.desktop;", true),
            ("x/wa=switchboard-native.desktop;", false),
            ("x/wa=", false),
            ("x/tg=other.desktop", false),
        ] {
            let list = glib::KeyFile::new();
            let text = format!("[Default Applications]\n{programs}\n");
            list.load_from_data(&text, glib::KeyFileFlags::NONE).unwrap();
            assert_eq!(names_another(&list, "x/wa"), expected, "{programs}");
        }
        assert!(!names_another(&glib::KeyFile::new(), "x/wa"));
    }
}
