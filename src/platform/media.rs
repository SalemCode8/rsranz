use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::null_mut;
use std::sync::OnceLock;

use gtk::gio;
use gtk::prelude::*;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_TIMEOUT_MS: i32 = 3000;

// WebKitGTK plays and records with GStreamer, so this library is always there.
#[link(name = "gstreamer-1.0")]
extern "C" {
    fn gst_init_check(argc: *mut c_int, argv: *mut *mut *mut c_char, error: *mut *mut c_void)
        -> c_int;
    fn gst_element_factory_find(name: *const c_char) -> *mut c_void;
    fn gst_object_unref(object: *mut c_void);
}

fn has_elements(names: &[&CStr]) -> bool {
    // SAFETY: GStreamer allows repeated initialization, and no arguments or error are passed. The
    // names are C strings, and each factory that is found is released once.
    unsafe {
        gst_init_check(null_mut(), null_mut(), null_mut()) != 0
            && names.iter().all(|name| {
                let factory = gst_element_factory_find(name.as_ptr());
                if !factory.is_null() {
                    gst_object_unref(factory);
                }
                !factory.is_null()
            })
    }
}

/// Whether GStreamer has what WebKit needs for a WebRTC call. Without it WebKit still offers
/// calls to pages, and each one fails.
pub fn can_call() -> bool {
    static ANSWER: OnceLock<bool> = OnceLock::new();
    *ANSWER.get_or_init(|| has_elements(&[c"webrtcbin", c"nicesrc", c"dtlsdec", c"srtpdec"]))
}

/// Whether WebKit can record a screen: the desktop has to offer it, and GStreamer to read it.
pub async fn can_share_screen(bus: Option<gio::DBusConnection>) -> bool {
    static CAN_READ: OnceLock<bool> = OnceLock::new();
    let Some(bus) = bus.filter(|_| *CAN_READ.get_or_init(|| has_elements(&[c"pipewiresrc"]))) else {
        return false;
    };
    let property = ("org.freedesktop.portal.ScreenCast", "version").to_variant();
    let interface = "org.freedesktop.DBus.Properties";
    let flags = gio::DBusCallFlags::NONE;
    bus.call_future(
        Some(PORTAL),
        PORTAL_PATH,
        interface,
        "Get",
        Some(&property),
        None,
        flags,
        PORTAL_TIMEOUT_MS,
    )
    .await
    .is_ok()
}
