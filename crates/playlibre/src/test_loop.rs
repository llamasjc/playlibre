//! Firebase Test Lab game loop: plays the place it was given, then quits.

use bevy::prelude::*;

const SECONDS: &str = "180";

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn args() -> Vec<String> {
    use jni::JavaVM;
    use jni::objects::{JObject, JString};

    let Some(app) = bevy::android::ANDROID_APP.get() else { return Vec::new() };
    let Ok(vm) = (unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }) else { return Vec::new() };
    let Ok(mut env) = vm.attach_current_thread() else { return Vec::new() };
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let place = env.call_method(&activity, "getTestPlace", "()Ljava/lang/String;", &[]).and_then(|v| v.l());
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    let Some(place) = place.ok().filter(|p| !p.is_null()) else { return Vec::new() };
    let Ok(path) = env.get_string(&JString::from(place)).map(String::from) else { return Vec::new() };
    if std::env::var_os("PLAYLIBRE_SMOKE_SECONDS").is_none() {
        unsafe { std::env::set_var("PLAYLIBRE_SMOKE_SECONDS", SECONDS) };
    }
    vec![path]
}

#[cfg(not(target_os = "android"))]
pub fn args() -> Vec<String> {
    let _ = SECONDS;
    Vec::new()
}

pub fn add(app: &mut App) {
    app.add_systems(Update, start);
}

fn start(
    mut frames: Local<u32>,
    mut engine: NonSendMut<playlibre_engine::view::EngineState>,
    mut editor: NonSendMut<crate::Editor>,
    time: Res<Time>,
) {
    *frames += 1;
    if *frames == 10 && editor.resume_play {
        crate::ui::resume(&mut engine, &mut editor, time.elapsed_secs_f64());
    }
}
