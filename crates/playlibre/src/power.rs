//! Frame pacing on phones: at most 60 fps, and 30 while the phone is in
//! battery saver or battery game mode, or warm enough to slow itself down.

#![cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering};
use std::time::Duration;

static SAVER: AtomicBool = AtomicBool::new(false);
static HALF: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicI32 = AtomicI32::new(0);
static HEADROOM: AtomicU32 = AtomicU32::new(0x7fc0_0000);
static HEAT: AtomicU8 = AtomicU8::new(0);

pub fn saving() -> bool {
    SAVER.load(Ordering::Relaxed)
        || HALF.load(Ordering::Relaxed)
        || hot(heat(), STATUS.load(Ordering::Relaxed))
}

pub fn set_half(half: bool) {
    HALF.store(half, Ordering::Relaxed);
}

/// How hot the phone is getting, 0 to 3.
pub fn heat() -> u8 {
    HEAT.load(Ordering::Relaxed)
}

const MODERATE: i32 = 2;

fn hot(heat: u8, status: i32) -> bool {
    heat >= 3 || status >= MODERATE
}

const HEAT_AT: [f32; 3] = [0.75, 0.85, 0.95];
const COOLER: f32 = 0.15;

/// From the thermal status (0 none to 6 shutdown) and the headroom forecast
/// (1 where the phone slows itself down), going down only once the headroom
/// is well below where it went up.
pub fn next_heat(was: u8, status: i32, headroom: f32) -> u8 {
    let from_status = status.clamp(0, 3) as u8;
    let headroom = if headroom.is_nan() { 0.0 } else { headroom };
    let from_headroom = (1..=3u8)
        .take_while(|&level| {
            let at = HEAT_AT[usize::from(level - 1)];
            headroom >= if level <= was { at - COOLER } else { at }
        })
        .last()
        .unwrap_or(0);
    from_status.max(from_headroom)
}

fn update() {
    let headroom = f32::from_bits(HEADROOM.load(Ordering::Relaxed));
    HEAT.store(next_heat(heat(), STATUS.load(Ordering::Relaxed), headroom), Ordering::Relaxed);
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

pub fn ios_status(state: isize) -> i32 {
    match state {
        ..=0 => 0,
        1 => 1,
        2 => MODERATE,
        _ => 4,
    }
}

#[cfg(target_os = "ios")]
pub fn start() {
    let _ = std::thread::Builder::new().name("power".into()).spawn(watch_ios);
}

#[cfg(target_os = "ios")]
#[allow(unsafe_code)]
fn watch_ios() {
    use std::ffi::{c_char, c_void};

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }
    // SAFETY: objc_msgSend called with the signatures of NSProcessInfo's
    // processInfo, thermalState and isLowPowerModeEnabled.
    unsafe {
        let object: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let integer: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let flag: unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let class = objc_getClass(c"NSProcessInfo".as_ptr());
        if class.is_null() {
            return;
        }
        let info = object(class, sel_registerName(c"processInfo".as_ptr()));
        if info.is_null() {
            return;
        }
        let thermal = sel_registerName(c"thermalState".as_ptr());
        let low_power = sel_registerName(c"isLowPowerModeEnabled".as_ptr());
        loop {
            STATUS.store(ios_status(integer(info, thermal)), Ordering::Relaxed);
            SAVER.store(flag(info, low_power), Ordering::Relaxed);
            update();
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

#[cfg(target_os = "android")]
pub fn start() {
    let _ = std::thread::Builder::new().name("power".into()).spawn(watch);
}

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
mod thermal {
    use std::ffi::c_void;

    type Acquire = unsafe extern "C" fn() -> *mut c_void;
    type Status = unsafe extern "C" fn(*mut c_void) -> i32;
    type Headroom = unsafe extern "C" fn(*mut c_void, i32) -> f32;
    type Callback = unsafe extern "C" fn(*mut c_void, i32);
    type Listen = unsafe extern "C" fn(*mut c_void, Callback, *mut c_void) -> i32;

    pub struct Thermal {
        manager: *mut c_void,
        status: Status,
        headroom: Option<Headroom>,
    }

    unsafe extern "C" fn changed(_: *mut c_void, status: i32) {
        super::STATUS.store(status, std::sync::atomic::Ordering::Relaxed);
        super::update();
    }

    impl Thermal {
        pub fn load() -> Option<Thermal> {
            // SAFETY: the NDK's signatures for these symbols (API 30, headroom 31).
            unsafe {
                let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
                if lib.is_null() {
                    return None;
                }
                let sym = |name: &std::ffi::CStr| {
                    let p = libc::dlsym(lib, name.as_ptr());
                    (!p.is_null()).then_some(p)
                };
                let acquire: Acquire = std::mem::transmute(sym(c"AThermal_acquireManager")?);
                let status: Status = std::mem::transmute(sym(c"AThermal_getCurrentThermalStatus")?);
                let listen: Listen = std::mem::transmute(sym(c"AThermal_registerThermalStatusListener")?);
                let headroom = sym(c"AThermal_getThermalHeadroom")
                    .map(|p| std::mem::transmute::<*mut c_void, Headroom>(p));
                let manager = acquire();
                if manager.is_null() {
                    return None;
                }
                listen(manager, changed, std::ptr::null_mut());
                Some(Thermal { manager, status, headroom })
            }
        }

        pub fn status(&self) -> i32 {
            // SAFETY: a manager from AThermal_acquireManager, never released.
            unsafe { (self.status)(self.manager) }
        }

        pub fn headroom(&self, seconds: i32) -> f32 {
            // SAFETY: as above.
            self.headroom.map_or(f32::NAN, |h| unsafe { h(self.manager, seconds) })
        }
    }
}

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn watch() {
    use jni::JavaVM;
    use jni::objects::{JObject, JValue};

    const GAME_MODE_BATTERY: i32 = 3;
    const FORECAST: i32 = 10;
    let thermal = thermal::Thermal::load();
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
    let mut tick = 0u32;
    loop {
        let (status, headroom) = if let Some(thermal) = &thermal {
            (thermal.status(), thermal.headroom(FORECAST))
        } else {
            let status = if sdk >= 29 {
                env.call_method(&manager, "getCurrentThermalStatus", "()I", &[])
                    .and_then(|v| v.i())
                    .unwrap_or(0)
            } else {
                0
            };
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            let headroom = if sdk >= 30 {
                env.call_method(&manager, "getThermalHeadroom", "(I)F", &[JValue::Int(FORECAST)])
                    .and_then(|v| v.f())
                    .unwrap_or(f32::NAN)
            } else {
                f32::NAN
            };
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            (status, headroom)
        };
        STATUS.store(status, Ordering::Relaxed);
        if !headroom.is_nan() {
            HEADROOM.store(headroom.to_bits(), Ordering::Relaxed);
        }
        update();
        if tick.is_multiple_of(3) {
            let saver =
                env.call_method(&manager, "isPowerSaveMode", "()Z", &[]).and_then(|v| v.z()).unwrap_or(false);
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
            SAVER.store(saver || battery_mode, Ordering::Relaxed);
        }
        tick = tick.wrapping_add(1);
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_phones_cool_down_before_going_back() {
        assert_eq!(next_heat(0, 0, f32::NAN), 0);
        assert_eq!(next_heat(0, 1, 0.2), 1);
        assert_eq!(next_heat(0, 0, 0.8), 1);
        assert_eq!(next_heat(0, 0, 0.7), 0);
        assert_eq!(next_heat(1, 0, 0.7), 1);
        assert_eq!(next_heat(1, 0, 0.5), 0);
    }

    #[test]
    fn hotter_phones_get_hotter_levels() {
        assert_eq!(next_heat(0, 0, 0.9), 2);
        assert_eq!(next_heat(0, 0, 0.97), 3);
        assert_eq!(next_heat(3, 0, 0.82), 3);
        assert_eq!(next_heat(3, 0, 0.75), 2);
        assert_eq!(next_heat(2, 0, 0.65), 1);
        assert_eq!(next_heat(1, 0, 0.55), 0);
        assert_eq!(next_heat(0, 2, 0.1), 2);
        assert_eq!(next_heat(0, 5, f32::NAN), 3);
        assert!(!hot(2, 0));
        assert!(hot(3, 0));
        assert!(hot(0, MODERATE));
    }

    #[test]
    fn ios_thermal_states() {
        assert_eq!(next_heat(0, ios_status(0), f32::NAN), 0);
        assert_eq!(next_heat(0, ios_status(1), f32::NAN), 1);
        assert!(!hot(next_heat(0, ios_status(1), f32::NAN), ios_status(1)));
        assert!(hot(next_heat(0, ios_status(2), f32::NAN), ios_status(2)));
        assert_eq!(next_heat(0, ios_status(3), f32::NAN), 3);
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
