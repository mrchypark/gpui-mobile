use super::{ArAnchor, ArConfig, ArPose, ArRaycastHit, ArSessionHandle, TrackingState};
use std::ffi::{CStr, CString};

extern "C" {
    fn gpui_ar_is_supported() -> bool;
    fn gpui_ar_start_session(alignment: i32, plane_detection: i32) -> usize;
    fn gpui_ar_pause_session(sid: usize) -> bool;
    fn gpui_ar_resume_session(sid: usize) -> bool;
    fn gpui_ar_latest_pose(
        sid: usize,
        viewport_w: f32,
        viewport_h: f32,
        out_cam16: *mut f32,
        out_proj16: *mut f32,
        out_state: *mut i32,
        out_reason: *mut i32,
        out_ts_ns: *mut u64,
    ) -> bool;
    fn gpui_ar_raycast_plane(
        sid: usize,
        norm_x: f32,
        norm_y: f32,
        out_transform16: *mut f32,
        out_distance: *mut f32,
    ) -> bool;
    fn gpui_ar_create_anchor(
        sid: usize,
        transform16: *const f32,
        out_id: *mut std::ffi::c_char,
        out_id_cap: usize,
    ) -> bool;
    fn gpui_ar_remove_anchor(sid: usize, anchor_id: *const std::ffi::c_char) -> bool;
    fn gpui_ar_dispose_session(sid: usize);
}

pub fn is_supported() -> bool {
    unsafe { gpui_ar_is_supported() }
}

pub fn start_session(config: ArConfig) -> Result<ArSessionHandle, String> {
    let id = unsafe {
        gpui_ar_start_session(config.world_alignment as i32, config.plane_detection as i32)
    };
    if id == 0 {
        Err("ARKit world tracking is not supported on this device".into())
    } else {
        Ok(ArSessionHandle { id })
    }
}

pub fn pause_session(handle: &ArSessionHandle) -> Result<(), String> {
    if unsafe { gpui_ar_pause_session(handle.id) } {
        Ok(())
    } else {
        Err("AR session not found".into())
    }
}

pub fn resume_session(handle: &ArSessionHandle) -> Result<(), String> {
    if unsafe { gpui_ar_resume_session(handle.id) } {
        Ok(())
    } else {
        Err("AR session not found".into())
    }
}

pub fn latest_pose(
    handle: &ArSessionHandle,
    viewport_w: f32,
    viewport_h: f32,
) -> Result<ArPose, String> {
    let mut cam = [0.0f32; 16];
    let mut proj = [0.0f32; 16];
    let mut state = 0i32;
    let mut reason = 0i32;
    let mut ts_ns = 0u64;
    let ok = unsafe {
        gpui_ar_latest_pose(
            handle.id,
            viewport_w,
            viewport_h,
            cam.as_mut_ptr(),
            proj.as_mut_ptr(),
            &mut state,
            &mut reason,
            &mut ts_ns,
        )
    };
    if !ok {
        return Err("No AR frame available yet".into());
    }
    Ok(ArPose {
        camera_transform: cam,
        projection_matrix: proj,
        tracking_state: TrackingState::from_codes(state, reason),
        timestamp_ns: ts_ns,
    })
}

pub fn raycast_ground_plane(
    handle: &ArSessionHandle,
    norm_x: f32,
    norm_y: f32,
) -> Result<Option<ArRaycastHit>, String> {
    let mut transform = [0.0f32; 16];
    let mut distance = 0.0f32;
    let hit = unsafe {
        gpui_ar_raycast_plane(
            handle.id,
            norm_x,
            norm_y,
            transform.as_mut_ptr(),
            &mut distance,
        )
    };
    if !hit {
        return Ok(None);
    }
    Ok(Some(ArRaycastHit {
        world_position: [transform[12], transform[13], transform[14]],
        transform,
        distance_m: distance,
    }))
}

pub fn create_anchor(handle: &ArSessionHandle, transform: [f32; 16]) -> Result<ArAnchor, String> {
    let mut buf = [0u8; 64];
    let ok = unsafe {
        gpui_ar_create_anchor(
            handle.id,
            transform.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if !ok {
        return Err("Failed to create ARKit anchor".into());
    }
    let id = unsafe { CStr::from_ptr(buf.as_ptr().cast()) }
        .to_string_lossy()
        .into_owned();
    Ok(ArAnchor { id, transform })
}

pub fn remove_anchor(handle: &ArSessionHandle, anchor_id: &str) -> Result<(), String> {
    let c_id = CString::new(anchor_id).map_err(|_| "Invalid anchor id".to_string())?;
    if unsafe { gpui_ar_remove_anchor(handle.id, c_id.as_ptr()) } {
        Ok(())
    } else {
        Err("Anchor not found".into())
    }
}

pub fn dispose_session(handle: ArSessionHandle) -> Result<(), String> {
    unsafe { gpui_ar_dispose_session(handle.id) };
    Ok(())
}
