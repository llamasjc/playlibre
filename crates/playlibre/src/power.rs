//! Frame pacing on phones: at most 60 fps, and 30 while the phone is in
//! battery saver or battery game mode, or warm enough to slow itself down.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static SAVING: AtomicBool = AtomicBool::new(false);

pub fn saving() -> bool {
    SAVING.load(Ordering::Relaxed)
}

/// The shortest time a frame may take, if longer than the screen's own.
/// Fast screens get two of their frames, less a little for the sleep
/// running over, except while a list scrolls.
pub fn frame_time(saving: bool, millihertz: u32, scrolling: bool) -> Option<Duration> {
    if saving {
        Some(Duration::from_micros(33_000))
    } else if millihertz >= 110_000 && !scrolling {
        Some(
            Duration::from_micros(2_000_000_000 / millihertz as u64)
                .saturating_sub(Duration::from_micros(1_500)),
        )
    } else {
        None
    }
}

pub fn frame_nanos(saving: bool, millihertz: u32) -> i64 {
    let screen = 1_000_000_000_000 / i64::from(millihertz.max(1));
    frame_time(saving, millihertz, false).map_or(screen, |t| screen.max(t.as_nanos() as i64))
}

#[cfg(target_os = "android")]
pub fn start() {
    let _ = std::thread::Builder::new().name("power".into()).spawn(watch);
}

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn watch() {
    use jni::JavaVM;
    use jni::objects::{JObject, JValue};

    const THERMAL_MODERATE: i32 = 2;
    const GAME_MODE_BATTERY: i32 = 3;
    let Some(app) = bevy::android::ANDROID_APP.get() else { return };
    // SAFETY: the Java VM and activity Android gave the app, alive for as
    // long as it runs.
    let Ok(vm) = (unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }) else { return };
    let Ok(mut env) = vm.attach_current_thread_permanently() else { return };
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let sdk =
        env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I").and_then(|v| v.i()).unwrap_or(0);
    let manager = env.new_string("power").and_then(|name| {
        env.call_method(
            &activity,
            "getSystemService",
            "(Ljava/lang/String;)Ljava/lang/Object;",
            &[JValue::Object(&name)],
        )
        .and_then(|v| v.l())
    });
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    let Ok(manager) = manager else { return };
    if manager.is_null() {
        return;
    }
    let games = if sdk >= 31 {
        let games = env.new_string("game").and_then(|name| {
            env.call_method(
                &activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[JValue::Object(&name)],
            )
            .and_then(|v| v.l())
        });
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        games.ok().filter(|g| !g.is_null())
    } else {
        None
    };
    loop {
        let saver =
            env.call_method(&manager, "isPowerSaveMode", "()Z", &[]).and_then(|v| v.z()).unwrap_or(false);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        let hot = sdk >= 29
            && env
                .call_method(&manager, "getCurrentThermalStatus", "()I", &[])
                .and_then(|v| v.i())
                .is_ok_and(|status| status >= THERMAL_MODERATE);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        let battery_mode = games.as_ref().is_some_and(|games| {
            env.call_method(games, "getGameMode", "()I", &[])
                .and_then(|v| v.i())
                .is_ok_and(|mode| mode == GAME_MODE_BATTERY)
        });
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        SAVING.store(saver || hot || battery_mode, Ordering::Relaxed);
        std::thread::sleep(Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_halves_the_frame_rate() {
        assert_eq!(frame_time(true, 60_000, false), Some(Duration::from_micros(33_000)));
        assert_eq!(frame_time(true, 120_000, true), Some(Duration::from_micros(33_000)));
    }

    #[test]
    fn the_processor_is_asked_for_the_paced_rate() {
        assert_eq!(frame_nanos(false, 60_000), 16_666_666);
        assert_eq!(frame_nanos(false, 120_000), 15_166_000);
        assert_eq!(frame_nanos(true, 120_000), 33_000_000);
    }

    #[test]
    fn fast_screens_stay_at_60() {
        assert_eq!(frame_time(false, 120_000, false), Some(Duration::from_micros(15_166)));
        assert_eq!(frame_time(false, 120_000, true), None);
        assert_eq!(frame_time(false, 60_000, false), None);
    }
}
