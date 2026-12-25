use std::ffi::{c_char, c_int, c_void, CStr};

use gtk::prelude::*;
use webkit2gtk::{
    PermissionRequest, ResponsePolicyDecision, SettingsExt, UserMediaPermissionRequest,
};

use super::media::can_call;

const WORKER_NOTIFICATIONS: &CStr = c"NotificationEvent";

// The bindings have no wrapper for these, which WebKitGTK has since 2.42 or longer.
#[link(name = "webkit2gtk-4.1")]
extern "C" {
    fn webkit_settings_get_all_features() -> *mut c_void;
    fn webkit_settings_set_feature_enabled(settings: *mut c_void, feature: *mut c_void, on: c_int);
    fn webkit_feature_list_get_length(list: *mut c_void) -> usize;
    fn webkit_feature_list_get(list: *mut c_void, index: usize) -> *mut c_void;
    fn webkit_feature_list_unref(list: *mut c_void);
    fn webkit_feature_get_identifier(feature: *mut c_void) -> *const c_char;
    fn webkit_user_media_permission_is_for_display_device(request: *mut c_void) -> c_int;
    fn webkit_response_policy_decision_is_main_frame_main_resource(decision: *mut c_void) -> c_int;
}

/// Settings for a new view. WebKit sends the notifications of service workers to the desktop by
/// itself, past do not disturb and without the name of the service, so workers get none. They
/// take this setting from the view as it is created; a later change does not reach them.
pub fn settings_without_worker_notifications() -> webkit2gtk::Settings {
    let settings = webkit2gtk::Settings::new();
    // SAFETY: `settings` is a live WebKitSettings. The list is owned here and released once; its
    // features belong to it and have identifiers that are valid C strings.
    unsafe {
        let features = webkit_settings_get_all_features();
        for index in 0..webkit_feature_list_get_length(features) {
            let feature = webkit_feature_list_get(features, index);
            if CStr::from_ptr(webkit_feature_get_identifier(feature)) == WORKER_NOTIFICATIONS {
                webkit_settings_set_feature_enabled(settings.as_ptr().cast(), feature, 0);
            }
        }
        webkit_feature_list_unref(features);
    }
    // A page that finds no calls says so. One that finds calls which fail does not.
    settings.set_enable_webrtc(can_call());
    settings
}

pub fn is_for_screen(request: &UserMediaPermissionRequest) -> bool {
    // SAFETY: `request` is a live WebKitUserMediaPermissionRequest.
    unsafe { webkit_user_media_permission_is_for_display_device(request.as_ptr().cast()) != 0 }
}

pub fn is_for_clipboard(request: &PermissionRequest) -> bool {
    request.type_().name() == "WebKitClipboardPermissionRequest"
}

/// Whether the document is the page itself and not one that is embedded in it.
pub fn is_main_document(decision: &ResponsePolicyDecision) -> bool {
    // SAFETY: `decision` is a live WebKitResponsePolicyDecision.
    unsafe {
        webkit_response_policy_decision_is_main_frame_main_resource(decision.as_ptr().cast()) != 0
    }
}
