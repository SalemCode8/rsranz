use std::ffi::{c_char, c_int, c_void, CStr};

use gtk::prelude::*;
use webkit2gtk::ResponsePolicyDecision;

const WORKER_NOTIFICATIONS: &CStr = c"NotificationEvent";

// These came with WebKitGTK 2.40 and 2.42, which the enabled bindings do not cover.
#[link(name = "webkit2gtk-4.1")]
extern "C" {
    fn webkit_settings_get_all_features() -> *mut c_void;
    fn webkit_settings_set_feature_enabled(settings: *mut c_void, feature: *mut c_void, on: c_int);
    fn webkit_feature_list_get_length(list: *mut c_void) -> usize;
    fn webkit_feature_list_get(list: *mut c_void, index: usize) -> *mut c_void;
    fn webkit_feature_list_unref(list: *mut c_void);
    fn webkit_feature_get_identifier(feature: *mut c_void) -> *const c_char;
    fn webkit_response_policy_decision_is_main_frame_main_resource(decision: *mut c_void) -> c_int;
}

/// Whether the response is the page itself, and not one of its frames.
pub fn is_page_response(decision: &ResponsePolicyDecision) -> bool {
    // SAFETY: `decision` is a live WebKitResponsePolicyDecision.
    unsafe {
        webkit_response_policy_decision_is_main_frame_main_resource(decision.as_ptr().cast()) != 0
    }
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
    settings
}
