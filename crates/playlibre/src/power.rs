//! Frame pacing on phones: at most 60 fps, and 30 while the phone is in
//! battery saver or battery game mode, or warm enough to slow itself down.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static SAVING: AtomicBool = AtomicBool::new(false);
static HALF: AtomicBool = AtomicBool::new(false);
static WARM: AtomicBool = AtomicBool::new(false);

pub fn saving() -> bool {
    SAVING.load(Ordering::Relaxed) || HALF.load(Ordering::Relaxed)
}

pub fn set_half(half: bool) {
    HALF.store(half, Ordering::Relaxed);
}

pub fn warm() -> bool {
    WARM.load(Ordering::Relaxed)
}

pub fn still_warm(was: bool, status: i32, headroom: f32) -> bool {
    let headroom = if headroom.is_nan() { 0.0 } else { headroom };
    status >= 1 || headroom >= if was { 0.6 } else { 0.75 }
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

pub fn next_start(last: i64, frame: i64, beat: i64, period: i64) -> i64 {
    if period <= 0 {
        return last + frame;
    }
    let target = last + ((frame + period / 2) / period).max(1) * period;
    beat + (target - beat + period / 2).div_euclid(period) * period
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
        let status = if sdk >= 29 {
            env.call_method(&manager, "getCurrentThermalStatus", "()I", &[]).and_then(|v| v.i()).unwrap_or(0)
        } else {
            0
        };
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        let hot = status >= THERMAL_MODERATE;
        let headroom = if sdk >= 30 {
            env.call_method(&manager, "getThermalHeadroom", "(I)F", &[JValue::Int(10)])
                .and_then(|v| v.f())
                .unwrap_or(f32::NAN)
        } else {
            f32::NAN
        };
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        WARM.store(still_warm(warm(), status, headroom), Ordering::Relaxed);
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
    fn warm_phones_cool_down_before_going_back() {
        assert!(!still_warm(false, 0, f32::NAN));
        assert!(still_warm(false, 1, 0.2));
        assert!(still_warm(false, 0, 0.8));
        assert!(!still_warm(false, 0, 0.7));
        assert!(still_warm(true, 0, 0.7));
        assert!(!still_warm(true, 0, 0.5));
    }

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
    fn frames_land_on_the_screen() {
        let p = 16_666_667;
        assert_eq!(next_start(0, 33_000_000, 0, p), 2 * p);
        assert_eq!(next_start(1_000_000, 33_000_000, 0, p), 2 * p);
        assert_eq!(next_start(9_000_000, 33_000_000, 0, p), 3 * p);
        assert_eq!(next_start(2 * p, 33_000_000, 5 * p + 300, p), 4 * p + 300);
        let fast = 8_333_333;
        assert_eq!(next_start(0, 15_166_000, 0, fast), 2 * fast);
        assert_eq!(next_start(0, 33_000_000, 0, fast), 4 * fast);
        assert_eq!(next_start(0, 33_000_000, -3 * 11_111_111, 11_111_111), 3 * 11_111_111);
        let mut at = 0;
        for _ in 0..200 {
            let next = next_start(at, 33_000_000, 0, p);
            assert_eq!(next - at, 2 * p);
            at = next;
        }
        assert_eq!(next_start(5, 33_000_000, 0, 0), 33_000_005);
    }

    #[test]
    fn fast_screens_stay_at_60() {
        assert_eq!(frame_time(false, 120_000, false), Some(Duration::from_micros(15_166)));
        assert_eq!(frame_time(false, 120_000, true), None);
        assert_eq!(frame_time(false, 60_000, false), None);
    }
}
