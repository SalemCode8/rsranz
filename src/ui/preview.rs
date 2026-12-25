use std::fs;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use webkit2gtk::{
    DownloadExt, NavigationPolicyDecision, NavigationPolicyDecisionExt, PolicyDecisionExt,
    SettingsExt, URIRequestExt, URISchemeRequest, URISchemeRequestExt, UserContentInjectedFrames,
    UserContentManager, UserContentManagerExt, UserScript, UserScriptInjectionTime, UserStyleLevel,
    UserStyleSheet, WebContext, WebContextExt, WebView, WebViewExt,
};

use crate::domain::downloads::PreviewKind;

const SCHEME: &str = "switchboard-preview";
const PAGE: &str = "/page";
const FILE: &str = "/file";
/// As the source of a picture even an SVG can neither load anything nor run a script.
const IMAGE_PAGE: &str = "<!DOCTYPE html><img src='file' alt='This picture cannot be shown.'>";
/// WebKit shows a PDF with scripts of its own, so scripts are on there. The scripts in the PDF
/// itself need WebAssembly, which the policy below does not allow, and are turned off as well.
const PDF_SETUP: &str = "addEventListener('webviewerloaded', () => {
    PDFViewerApplicationOptions.set('enableScripting', false);
}, true);";
/// Hides what would lead out of the preview, or change a file that cannot be saved.
const PDF_STYLE: &str = "#editorModeButtons, #editorModeSeparator, #viewBookmarkSeparator,
    #viewsManagerStatus, [data-l10n-id=pdfjs-print-button], [data-l10n-id=pdfjs-save-button],
    [data-l10n-id=pdfjs-open-file-button], [data-l10n-id=pdfjs-bookmark-button],
    [data-l10n-id=pdfjs-views-manager-add-file-button] { display: none !important; }";

fn policy(kind: PreviewKind) -> &'static str {
    match kind {
        PreviewKind::Pdf => "default-src webkit-pdfjs-viewer: blob: data: 'unsafe-inline'",
        _ => "default-src 'none'; img-src switchboard-preview:; style-src 'unsafe-inline'",
    }
}

fn style(kind: PreviewKind, is_dark: bool) -> String {
    let (back, text) = if is_dark { ("#11151d", "#e5e9f0") } else { ("#ffffff", "#111827") };
    match kind {
        PreviewKind::Pdf => PDF_STYLE.to_string(),
        PreviewKind::Text => format!(
            "html {{ background: {back}; color: {text}; }}
            pre {{ font: 13px/1.5 monospace; margin: 16px; overflow-wrap: anywhere; }}"
        ),
        // The white behind a transparent picture keeps dark lines visible.
        PreviewKind::Image(_) => format!(
            "html {{ background: {back}; color: {text}; font: 13px sans-serif; }}
            body {{ align-items: center; display: flex; height: 100vh; justify-content: center;
                margin: 0; }}
            img {{ background: #ffffff; max-height: 100%; max-width: 100%; }}"
        ),
    }
}

/// Answers with the one file that the preview may read, whatever is asked for.
fn serve(request: &URISchemeRequest, path: &str, kind: PreviewKind) {
    let content_type = match kind {
        PreviewKind::Image(content_type) => content_type,
        PreviewKind::Text => "text/plain",
        PreviewKind::Pdf => "application/pdf",
    };
    if request.path().is_some_and(|asked| asked == PAGE) {
        let page = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_static(IMAGE_PAGE.as_bytes()));
        request.finish(&page, IMAGE_PAGE.len() as i64, Some("text/html"));
        return;
    }
    let size = fs::metadata(path).map_or(0, |meta| meta.len());
    match gio::File::for_path(path).read(gio::Cancellable::NONE) {
        Ok(stream) => {
            request.finish(&stream, i64::try_from(size).unwrap_or(-1), Some(content_type));
        }
        Err(mut err) => request.finish_error(&mut err),
    }
}

/// Shows a file in a window of its own, without the session of any service, without network and
/// without access to other files.
pub fn open_preview(parent: &gtk::ApplicationWindow, path: &str, name: &str, kind: PreviewKind) {
    let is_dark = parent.style_context().has_class("theme-dark");
    let context = WebContext::new_ephemeral();
    {
        let path = path.to_string();
        context.register_uri_scheme(SCHEME, move |request| serve(request, &path, kind));
    }
    context.connect_download_started(|_, download| download.cancel());

    let content = UserContentManager::new();
    let frames = UserContentInjectedFrames::AllFrames;
    let level = UserStyleLevel::User;
    content.add_style_sheet(&UserStyleSheet::new(&style(kind, is_dark), frames, level, &[], &[]));
    if kind == PreviewKind::Pdf {
        let time = UserScriptInjectionTime::Start;
        content.add_script(&UserScript::new(PDF_SETUP, frames, time, &[], &[]));
    }

    let settings = webkit2gtk::Settings::new();
    settings.set_enable_javascript(kind == PreviewKind::Pdf);
    settings.set_enable_webgl(false);
    settings.set_default_charset("utf-8");

    let view = WebView::builder()
        .web_context(&context)
        .user_content_manager(&content)
        .settings(&settings)
        .default_content_security_policy(policy(kind))
        .build();
    let page = if matches!(kind, PreviewKind::Image(_)) { PAGE } else { FILE };
    let start = format!("{SCHEME}://{page}");
    view.connect_decide_policy({
        let start = start.clone();
        move |_, decision, _| {
            let Some(navigation) = decision.downcast_ref::<NavigationPolicyDecision>() else {
                return false;
            };
            let target = navigation.navigation_action().and_then(|action| action.request()?.uri());
            let leaves = target.is_none_or(|target| target != start);
            if leaves {
                decision.ignore();
            }
            leaves
        }
    });
    view.connect_context_menu(|_, _, _, _| true);
    view.connect_run_file_chooser(|_, request| {
        webkit2gtk::FileChooserRequestExt::cancel(request);
        true
    });
    view.connect_permission_request(|_, request| {
        webkit2gtk::PermissionRequestExt::deny(request);
        true
    });
    view.load_uri(&start);

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title(name);
    window.set_default_size(900, 700);
    window.set_transient_for(Some(parent));
    window.set_destroy_with_parent(true);
    if is_dark {
        window.style_context().add_class("theme-dark");
    }
    window.connect_key_press_event(|window, event| {
        if event.keyval() == gdk::keys::constants::Escape {
            window.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add(&view);
    window.show_all();
    view.grab_focus();
}
