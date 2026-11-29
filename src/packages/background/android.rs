use crate::android::jni as jni_helpers;
use jni::objects::{JObject, JValue};
use std::ffi::c_void;

const HELPER_CLASS: &str = "dev.gpui.mobile.GpuiBackground";

/// Native entry point called by `dev.gpui.mobile.GpuiBackground` (WorkManager / ContentObserver).
#[no_mangle]
pub unsafe extern "system" fn Java_dev_gpui_mobile_GpuiBackground_nativeOnTaskTriggered(
    env: *mut c_void,
    _class: *mut c_void,
    task_id: *mut c_void,
) {
    if env.is_null() || task_id.is_null() {
        return;
    }
    let env_ref = unsafe { &mut *(env as *mut jni::Env<'_>) };
    let task_obj = unsafe { JObject::from_raw(env_ref, task_id as jni::sys::jobject) };
    let task_id = jni_helpers::get_string(env_ref, &task_obj);
    std::mem::forget(task_obj);
    super::dispatch_task_trigger(&task_id);
}

pub fn register_directory_observer(tree_uri: &str, task_id: &str) -> Result<(), String> {
    let tree_uri = tree_uri.to_owned();
    let task_id = task_id.to_owned();
    jni_helpers::with_env(|env| {
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let activity = jni_helpers::activity(env)?;
        let j_uri = env.new_string(&tree_uri).map_err(|e| e.to_string())?;
        let j_id = env.new_string(&task_id).map_err(|e| e.to_string())?;
        env.call_static_method(
            &class,
            jni::jni_str!("registerDirectoryObserver"),
            jni::jni_sig!("(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)V"),
            &[
                JValue::Object(&activity),
                JValue::Object(&j_uri),
                JValue::Object(&j_id),
            ],
        )
        .map(|_| ())
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })
    })
}

pub fn unregister_directory_observer(task_id: &str) -> Result<(), String> {
    let task_id = task_id.to_owned();
    jni_helpers::with_env(|env| {
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let activity = jni_helpers::activity(env)?;
        let j_id = env.new_string(&task_id).map_err(|e| e.to_string())?;
        env.call_static_method(
            &class,
            jni::jni_str!("unregisterDirectoryObserver"),
            jni::jni_sig!("(Landroid/content/Context;Ljava/lang/String;)V"),
            &[JValue::Object(&activity), JValue::Object(&j_id)],
        )
        .map(|_| ())
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })
    })
}

pub fn schedule_periodic_task(
    task_id: &str,
    interval_mins: u32,
    requires_network: bool,
) -> Result<(), String> {
    let task_id = task_id.to_owned();
    jni_helpers::with_env(|env| {
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let activity = jni_helpers::activity(env)?;
        let j_id = env.new_string(&task_id).map_err(|e| e.to_string())?;
        env.call_static_method(
            &class,
            jni::jni_str!("schedulePeriodicTask"),
            jni::jni_sig!("(Landroid/content/Context;Ljava/lang/String;IZ)V"),
            &[
                JValue::Object(&activity),
                JValue::Object(&j_id),
                JValue::Int(interval_mins as i32),
                JValue::Bool(requires_network),
            ],
        )
        .map(|_| ())
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })
    })
}

pub fn cancel_task(task_id: &str) -> Result<(), String> {
    let task_id = task_id.to_owned();
    jni_helpers::with_env(|env| {
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let activity = jni_helpers::activity(env)?;
        let j_id = env.new_string(&task_id).map_err(|e| e.to_string())?;
        env.call_static_method(
            &class,
            jni::jni_str!("cancelTask"),
            jni::jni_sig!("(Landroid/content/Context;Ljava/lang/String;)V"),
            &[JValue::Object(&activity), JValue::Object(&j_id)],
        )
        .map(|_| ())
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })
    })
}
