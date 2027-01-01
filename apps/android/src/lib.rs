//! JNI boundary for the Android NativeActivity SDK example.
#![cfg(target_os = "android")]

use jni::{
    JNIEnv, JavaVM,
    errors::Result,
    objects::{GlobalRef, JObject, JString, JValue},
    sys::{jboolean, jint},
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use winit::platform::android::activity::AndroidApp;

struct Host {
    vm: JavaVM,
    activity: GlobalRef,
}

// NativeActivity and android_main run on separate threads. Never hold the lock
// across calls into Java, which can schedule another callback on the UI thread.
static HOST: Mutex<Option<Arc<Host>>> = Mutex::new(None);

fn call<T>(f: impl FnOnce(&mut JNIEnv, &JObject) -> Result<T>) -> Option<T> {
    let host = HOST.lock().ok()?.clone()?;
    let mut env = host.vm.attach_current_thread().ok()?;
    match env.with_local_frame(8, |env| f(env, host.activity.as_obj())) {
        Ok(value) => Some(value),
        Err(err) => {
            let _ = env.exception_clear();
            eprintln!("Android platform request failed: {err}");
            None
        }
    }
}

fn pick(folder: bool, zip_only: bool) {
    call(|env, activity| {
        let args = [JValue::Bool(folder.into()), JValue::Bool(zip_only.into())];
        env.call_method(activity, "pick", "(ZZ)V", &args)?.v()
    });
}

fn open_website() -> bool {
    call(|env, activity| env.call_method(activity, "openWebsite", "()Z", &[])?.z()).unwrap_or(false)
}

fn paste() -> Option<String> {
    call(|env, activity| {
        let text = env
            .call_method(activity, "paste", "()Ljava/lang/String;", &[])?
            .l()?;
        if text.is_null() {
            return Ok(None);
        }
        let value: String = env.get_string(&JString::from(text))?.into();
        Ok(Some(value))
    })?
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rera21_android_MainActivity_nativeAttach(
    env: JNIEnv,
    activity: JObject,
) -> jboolean {
    let (Ok(vm), Ok(activity), Ok(mut slot)) =
        (env.get_java_vm(), env.new_global_ref(activity), HOST.lock())
    else {
        return false.into();
    };
    *slot = Some(Arc::new(Host { vm, activity }));
    rera21_engine_core::set_android_resumed(false);
    true.into()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rera21_android_MainActivity_nativeResumed(
    env: JNIEnv,
    activity: JObject,
    resumed: jboolean,
) {
    if let Ok(slot) = HOST.lock()
        && let Some(host) = slot.as_ref()
        && env
            .is_same_object(host.activity.as_obj(), activity)
            .unwrap_or(false)
    {
        rera21_engine_core::set_android_resumed(resumed != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rera21_android_MainActivity_nativeDetach(
    env: JNIEnv,
    activity: JObject,
) {
    if let Ok(mut slot) = HOST.lock()
        && let Some(host) = slot.as_ref()
        && env
            .is_same_object(host.activity.as_obj(), activity)
            .unwrap_or(false)
    {
        rera21_engine_core::set_android_resumed(false);
        *slot = None;
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rera21_android_MainActivity_nativeInsets(
    _env: JNIEnv,
    _activity: JObject,
    left: jint,
    top: jint,
    right: jint,
    bottom: jint,
) {
    rera21_engine_core::set_touch_insets([left, top, right, bottom]);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rera21_android_MainActivity_nativePicked(
    mut env: JNIEnv,
    _activity: JObject,
    path: JString,
) {
    if let Ok(value) = env.get_string(&path) {
        rera21_engine_core::push_picked_path(PathBuf::from(String::from(value)));
    }
}

#[unsafe(no_mangle)]
pub fn android_main(app: AndroidApp) {
    rera21_engine_core::set_file_picker(pick);
    rera21_engine_core::set_clipboard_reader(paste);
    rera21_engine_core::set_website_opener(open_website);
    if let Err(err) = rera21_engine_core::run_android(app) {
        eprintln!("Android client stopped: {err}");
    }
}
