use super::{ArAnchor, ArConfig, ArPose, ArRaycastHit, ArSessionHandle, TrackingState};
use crate::android::jni::{self as jni_helpers, JniExt};
use jni::objects::{JFloatArray, JValue};

const HELPER_CLASS: &str = "dev.gpui.mobile.GpuiAr";

pub fn is_supported() -> bool {
    jni_helpers::with_env(|env| {
        let act = jni_helpers::activity(env)?;
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        env.call_static_method(
            &cls,
            jni::jni_str!("isSupported"),
            jni::jni_sig!("(Landroid/app/Activity;)Z"),
            &[JValue::Object(&act)],
        )
        .and_then(|v| v.z())
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })
    })
    .unwrap_or(false)
}

pub fn start_session(config: ArConfig) -> Result<ArSessionHandle, String> {
    jni_helpers::with_env(|env| {
        let act = jni_helpers::activity(env)?;
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let id = env
            .call_static_method(
                &cls,
                jni::jni_str!("startSession"),
                jni::jni_sig!("(Landroid/app/Activity;II)I"),
                &[
                    JValue::Object(&act),
                    JValue::Int(config.world_alignment as i32),
                    JValue::Int(config.plane_detection as i32),
                ],
            )
            .and_then(|v| v.i())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        if id <= 0 {
            Err("ARCore session unavailable or failed to start".into())
        } else {
            Ok(ArSessionHandle { id: id as usize })
        }
    })
}

pub fn pause_session(handle: &ArSessionHandle) -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        env.call_static_method(
            &cls,
            jni::jni_str!("pauseSession"),
            jni::jni_sig!("(I)V"),
            &[JValue::Int(handle.id as i32)],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        Ok(())
    })
}

pub fn resume_session(handle: &ArSessionHandle) -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let ok = env
            .call_static_method(
                &cls,
                jni::jni_str!("resumeSession"),
                jni::jni_sig!("(I)Z"),
                &[JValue::Int(handle.id as i32)],
            )
            .and_then(|v| v.z())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        if ok {
            Ok(())
        } else {
            Err("Failed to resume ARCore session".into())
        }
    })
}

pub fn latest_pose(
    handle: &ArSessionHandle,
    viewport_w: f32,
    viewport_h: f32,
) -> Result<ArPose, String> {
    jni_helpers::with_env(|env| {
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let obj = env
            .call_static_method(
                &cls,
                jni::jni_str!("latestPose"),
                jni::jni_sig!("(IFF)[F"),
                &[
                    JValue::Int(handle.id as i32),
                    JValue::Float(viewport_w),
                    JValue::Float(viewport_h),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        if obj.is_null() {
            return Err("No ARCore frame available yet".into());
        }
        let arr = unsafe { JFloatArray::from_raw(env, obj.into_raw() as _) };
        let mut buf = [0.0f32; 35];
        arr.get_region(env, 0, &mut buf).map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        let mut cam = [0.0f32; 16];
        let mut proj = [0.0f32; 16];
        cam.copy_from_slice(&buf[0..16]);
        proj.copy_from_slice(&buf[16..32]);
        Ok(ArPose {
            camera_transform: cam,
            projection_matrix: proj,
            tracking_state: TrackingState::from_codes(buf[32] as i32, buf[33] as i32),
            timestamp_ns: (buf[34].max(0.0) as f64 * 1_000_000.0) as u64,
        })
    })
}

pub fn raycast_ground_plane(
    handle: &ArSessionHandle,
    norm_x: f32,
    norm_y: f32,
) -> Result<Option<ArRaycastHit>, String> {
    jni_helpers::with_env(|env| {
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let obj = env
            .call_static_method(
                &cls,
                jni::jni_str!("raycastPlane"),
                jni::jni_sig!("(IFF)[F"),
                &[
                    JValue::Int(handle.id as i32),
                    JValue::Float(norm_x),
                    JValue::Float(norm_y),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        if obj.is_null() {
            return Ok(None);
        }
        let arr = unsafe { JFloatArray::from_raw(env, obj.into_raw() as _) };
        let mut buf = [0.0f32; 17];
        arr.get_region(env, 0, &mut buf).map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        let mut transform = [0.0f32; 16];
        transform.copy_from_slice(&buf[0..16]);
        Ok(Some(ArRaycastHit {
            world_position: [transform[12], transform[13], transform[14]],
            transform,
            distance_m: buf[16],
        }))
    })
}

pub fn create_anchor(handle: &ArSessionHandle, transform: [f32; 16]) -> Result<ArAnchor, String> {
    jni_helpers::with_env(|env| {
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let arr = env.new_float_array(16).e()?;
        arr.set_region(env, 0, &transform).e()?;
        let obj = env
            .call_static_method(
                &cls,
                jni::jni_str!("createAnchor"),
                jni::jni_sig!("(I[F)Ljava/lang/String;"),
                &[JValue::Int(handle.id as i32), JValue::Object(&arr)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        if obj.is_null() {
            return Err("Failed to create ARCore anchor".into());
        }
        let id = jni_helpers::get_string(env, &obj);
        Ok(ArAnchor { id, transform })
    })
}

pub fn remove_anchor(handle: &ArSessionHandle, anchor_id: &str) -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let j_id = env.new_string(anchor_id).e()?;
        env.call_static_method(
            &cls,
            jni::jni_str!("removeAnchor"),
            jni::jni_sig!("(ILjava/lang/String;)V"),
            &[JValue::Int(handle.id as i32), JValue::Object(&j_id)],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        Ok(())
    })
}

pub fn dispose_session(handle: ArSessionHandle) -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let cls = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        env.call_static_method(
            &cls,
            jni::jni_str!("disposeSession"),
            jni::jni_sig!("(I)V"),
            &[JValue::Int(handle.id as i32)],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        Ok(())
    })
}
