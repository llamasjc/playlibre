//! Push notifications: the phone's token, handed to the Hub for the
//! signed-in account.

use playlibre_hub::PushPlatform;

/// This phone's push token, once it has one.
pub fn token() -> Option<(PushPlatform, String)> {
    #[cfg(target_os = "android")]
    {
        let home = std::env::var_os("HOME")?;
        let token = std::fs::read_to_string(std::path::Path::new(&home).join("push-token")).ok()?;
        let token = token.trim();
        return (!token.is_empty()).then(|| (PushPlatform::Android, token.to_owned()));
    }
    #[cfg(target_os = "ios")]
    {
        return ios::TOKEN.lock().unwrap().clone().map(|t| (PushPlatform::Ios, t));
    }
    #[allow(unreachable_code)]
    None
}

#[cfg(target_os = "ios")]
pub fn start(_main_thread: bevy::ecs::system::NonSendMarker) {
    ios::start();
}

#[cfg(target_os = "ios")]
#[allow(unsafe_code)]
mod ios {
    use std::ffi::c_void;
    use std::sync::Mutex;

    use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
    use objc2::{msg_send, sel};

    pub static TOKEN: Mutex<Option<String>> = Mutex::new(None);

    type Handler = extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject);

    #[link(name = "UserNotifications", kind = "framework")]
    unsafe extern "C" {}

    extern "C" fn registered(_this: *mut AnyObject, _cmd: Sel, _app: *mut AnyObject, data: *mut AnyObject) {
        if data.is_null() {
            return;
        }
        let (bytes, length): (*const c_void, usize) =
            unsafe { (msg_send![data, bytes], msg_send![data, length]) };
        if bytes.is_null() {
            return;
        }
        let bytes = unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), length) };
        *TOKEN.lock().unwrap() = Some(bytes.iter().map(|b| format!("{b:02x}")).collect());
    }

    extern "C" fn failed(_this: *mut AnyObject, _cmd: Sel, _app: *mut AnyObject, _error: *mut AnyObject) {}

    pub fn start() {
        let (Some(application), Some(center)) =
            (AnyClass::get("UIApplication"), AnyClass::get("UNUserNotificationCenter"))
        else {
            return;
        };
        unsafe {
            let app: *mut AnyObject = msg_send![application, sharedApplication];
            if app.is_null() {
                return;
            }
            let delegate: *mut AnyObject = msg_send![app, delegate];
            if delegate.is_null() {
                return;
            }
            let class = (*delegate).class() as *const AnyClass as *mut objc2::ffi::objc_class;
            let add = |name: Sel, imp: objc2::runtime::Imp| {
                objc2::ffi::class_addMethod(class, name.as_ptr(), Some(imp), c"v@:@@".as_ptr());
            };
            add(
                sel!(application:didRegisterForRemoteNotificationsWithDeviceToken:),
                std::mem::transmute::<Handler, objc2::runtime::Imp>(registered),
            );
            add(
                sel!(application:didFailToRegisterForRemoteNotificationsWithError:),
                std::mem::transmute::<Handler, objc2::runtime::Imp>(failed),
            );
            let center: *mut AnyObject = msg_send![center, currentNotificationCenter];
            if !center.is_null() {
                let done = block2::RcBlock::new(|_granted: Bool, _error: *mut AnyObject| {});
                let _: () =
                    msg_send![center, requestAuthorizationWithOptions: 7usize, completionHandler: &*done];
            }
            let _: () = msg_send![app, registerForRemoteNotifications];
        }
    }
}
