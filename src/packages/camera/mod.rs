//! Camera package for camera discovery, live preview, photo/video capture,
//! and camera controls (flash, focus, exposure, zoom).
//!
//! Provides a cross-platform camera API backed by:
//! - iOS: AVFoundation (`AVCaptureSession`, `AVCaptureDevice`) via Objective-C
//! - Android: Camera2 API via JNI
//!
//! Inspired by [camera](https://pub.dev/packages/camera).
//!
//! Feature-gated behind `camera`.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;

use crate::platform_view::{
    PlatformViewBounds, PlatformViewHandle, PlatformViewParams, PlatformViewRegistry,
};
use std::sync::Arc;

/// Direction the camera lens faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraLensDirection {
    Front,
    Back,
    External,
}

/// Resolution preset for camera capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionPreset {
    /// 352x288 on iOS, 320x240 on Android.
    Low,
    /// 480p.
    Medium,
    /// 720p.
    High,
    /// 1080p.
    VeryHigh,
    /// 2160p (4K).
    UltraHigh,
    /// Highest available resolution.
    Max,
}

/// Flash mode for photo/video capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashMode {
    Off,
    Auto,
    Always,
    Torch,
}

/// Exposure mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExposureMode {
    Auto,
    Locked,
}

/// Focus mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusMode {
    Auto,
    Locked,
}

/// Describes a camera device available on the system.
#[derive(Debug, Clone)]
pub struct CameraDescription {
    /// Platform-specific camera identifier.
    pub name: String,
    /// Which direction the lens faces.
    pub lens_direction: CameraLensDirection,
    /// Sensor orientation in degrees (0, 90, 180, 270).
    pub sensor_orientation: i32,
}

/// Opaque handle to an active camera session.
#[derive(Debug)]
pub struct CameraHandle {
    /// Platform-specific session identifier.
    pub id: usize,
    /// Platform view handle for camera preview (set when preview is active).
    preview_handle: Option<Arc<PlatformViewHandle>>,
}

impl CameraHandle {
    /// Create a `CameraHandle` from a raw platform session id.
    pub fn from_id(id: usize) -> Self {
        Self {
            id,
            preview_handle: None,
        }
    }
}

/// Register the "camera_preview" platform view factory.
fn ensure_factory_registered() {
    let registry = PlatformViewRegistry::global();
    if !registry.has_factory("camera_preview") {
        #[cfg(target_os = "android")]
        {
            use crate::android::platform_view::AndroidPlatformViewFactory;
            registry.register(
                "camera_preview",
                Box::new(AndroidPlatformViewFactory::new("camera_preview")),
            );
        }
        #[cfg(target_os = "ios")]
        {
            use crate::ios::platform_view::IosPlatformViewFactory;
            registry.register(
                "camera_preview",
                Box::new(IosPlatformViewFactory::new("camera_preview")),
            );
        }
    }
}

/// Retain the AVCaptureSession for a given session ID (iOS only).
///
/// The caller owns the returned reference and must release it after use.
#[cfg(target_os = "ios")]
pub fn ios_get_session(id: usize) -> Option<*mut objc2::runtime::AnyObject> {
    ios::get_session_ptr(id)
}

/// Retain the AVCaptureSession for a session ID (iOS only).
///
/// The caller owns the returned reference and must release it after use.
#[cfg(target_os = "ios")]
pub fn ios_retain_session(id: usize) -> Option<*mut objc2::runtime::AnyObject> {
    ios::retain_session_ptr(id)
}

/// Result of a photo capture.
#[derive(Debug, Clone)]
pub struct CapturedImage {
    /// Absolute file path to the captured JPEG.
    pub path: String,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// Result of a video recording.
#[derive(Debug, Clone)]
pub struct RecordedVideo {
    /// Absolute file path to the recorded video.
    pub path: String,
}

// ── Top-level functions ─────────────────────────────────────────────────────

/// List all available cameras on the device.
pub fn available_cameras() -> Result<Vec<CameraDescription>, String> {
    #[cfg(target_os = "ios")]
    {
        ios::available_cameras()
    }
    #[cfg(target_os = "android")]
    {
        android::available_cameras()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        Err("camera is only available on iOS and Android".into())
    }
}

/// Create and initialize a camera session.
pub fn create_camera(
    camera: &CameraDescription,
    resolution: ResolutionPreset,
    enable_audio: bool,
) -> Result<CameraHandle, String> {
    #[cfg(target_os = "ios")]
    {
        ios::create_camera(camera, resolution, enable_audio).map(|id| CameraHandle {
            id,
            preview_handle: None,
        })
    }
    #[cfg(target_os = "android")]
    {
        android::create_camera(camera, resolution, enable_audio).map(|id| CameraHandle {
            id,
            preview_handle: None,
        })
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (camera, resolution, enable_audio);
        Err("camera is only available on iOS and Android".into())
    }
}

/// Start the camera preview (creates a native preview platform view above GPUI).
/// On iOS, call this off the main thread; session startup can block.
pub fn start_preview(handle: &mut CameraHandle) -> Result<(), String> {
    start_preview_in_layer(handle, crate::platform_view::PlatformViewLayer::AboveGpui)
}

/// Start the camera preview in the specified z-order layer relative to GPUI.
///
/// Use [`crate::platform_view::PlatformViewLayer::BelowGpui`] together with a
/// transparent GPUI window background to render GPUI HUD/vector overlays above
/// the live camera feed.
/// On iOS, call this off the main thread; session startup can block.
pub fn start_preview_in_layer(
    handle: &mut CameraHandle,
    layer: crate::platform_view::PlatformViewLayer,
) -> Result<(), String> {
    // Dispose existing preview if any
    stop_preview(handle)?;

    ensure_factory_registered();

    let mut creation_params = std::collections::HashMap::new();
    creation_params.insert("session_id".to_string(), handle.id.to_string());

    let params = PlatformViewParams {
        bounds: PlatformViewBounds::default(),
        creation_params,
        layer,
    };

    #[cfg(target_os = "ios")]
    {
        ios::start_preview_session(handle)?;
    }

    let pv_handle = match PlatformViewRegistry::global().create_view("camera_preview", params) {
        Ok(handle) => handle,
        Err(err) => {
            #[cfg(target_os = "ios")]
            {
                let _ = ios::stop_preview_session(handle);
            }
            return Err(err);
        }
    };
    handle.preview_handle = Some(Arc::new(pv_handle));
    Ok(())
}

/// Stop the camera preview.
/// On iOS, call this off the main thread; session shutdown can block.
pub fn stop_preview(handle: &mut CameraHandle) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::stop_preview_session(handle)?;
    }
    if let Some(pv) = handle.preview_handle.take() {
        pv.dispose();
    }
    #[cfg(target_os = "android")]
    {
        android::stop_preview_session(handle)?;
    }
    Ok(())
}

/// Get the platform view handle for the camera preview.
///
/// Returns `None` if the preview is not active.
pub fn preview_platform_view_handle(handle: &CameraHandle) -> Option<Arc<PlatformViewHandle>> {
    handle.preview_handle.clone()
}

/// Capture a still photo, save to temp dir, return path + dimensions.
/// This waits for the native callback or a timeout; call it off the main thread.
pub fn take_picture(handle: &CameraHandle) -> Result<CapturedImage, String> {
    #[cfg(target_os = "ios")]
    {
        ios::take_picture(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::take_picture(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("camera is only available on iOS and Android".into())
    }
}

/// Start recording video.
pub fn start_video_recording(handle: &CameraHandle) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::start_video_recording(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::start_video_recording(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("camera is only available on iOS and Android".into())
    }
}

/// Stop recording video and return the recorded file.
/// This waits for native finalization or a timeout; call it off the main thread.
pub fn stop_video_recording(handle: &CameraHandle) -> Result<RecordedVideo, String> {
    #[cfg(target_os = "ios")]
    {
        ios::stop_video_recording(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::stop_video_recording(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("camera is only available on iOS and Android".into())
    }
}

/// Set flash mode.
pub fn set_flash_mode(handle: &CameraHandle, mode: FlashMode) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::set_flash_mode(handle, mode)
    }
    #[cfg(target_os = "android")]
    {
        android::set_flash_mode(handle, mode)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, mode);
        Err("camera is only available on iOS and Android".into())
    }
}

/// Set focus mode.
pub fn set_focus_mode(handle: &CameraHandle, mode: FocusMode) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::set_focus_mode(handle, mode)
    }
    #[cfg(target_os = "android")]
    {
        android::set_focus_mode(handle, mode)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, mode);
        Err("camera is only available on iOS and Android".into())
    }
}

/// Set exposure mode.
pub fn set_exposure_mode(handle: &CameraHandle, mode: ExposureMode) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::set_exposure_mode(handle, mode)
    }
    #[cfg(target_os = "android")]
    {
        android::set_exposure_mode(handle, mode)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, mode);
        Err("camera is only available on iOS and Android".into())
    }
}

/// Get the minimum zoom level.
pub fn get_min_zoom(handle: &CameraHandle) -> Result<f64, String> {
    #[cfg(target_os = "ios")]
    {
        ios::get_min_zoom(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::get_min_zoom(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("camera is only available on iOS and Android".into())
    }
}

/// Get the maximum zoom level.
pub fn get_max_zoom(handle: &CameraHandle) -> Result<f64, String> {
    #[cfg(target_os = "ios")]
    {
        ios::get_max_zoom(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::get_max_zoom(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("camera is only available on iOS and Android".into())
    }
}

/// Set zoom level (clamped to min/max range).
pub fn set_zoom(handle: &CameraHandle, zoom: f64) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::set_zoom(handle, zoom)
    }
    #[cfg(target_os = "android")]
    {
        android::set_zoom(handle, zoom)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, zoom);
        Err("camera is only available on iOS and Android".into())
    }
}

/// Switch to a different camera (e.g. front <-> back).
/// On Android, run off the UI thread and stop recording before switching. The
/// existing preview handle is retained; failures attempt to restore the old device.
pub fn set_camera(handle: &CameraHandle, camera: &CameraDescription) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::set_camera(handle, camera)
    }
    #[cfg(target_os = "android")]
    {
        android::set_camera(handle, camera)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, camera);
        Err("camera is only available on iOS and Android".into())
    }
}

/// Camera optical intrinsics and field of view.
#[derive(Debug, Clone, Copy, Default)]
pub struct CameraIntrinsics {
    /// Horizontal field of view in degrees.
    pub horizontal_fov_deg: f32,
    /// Vertical field of view in degrees.
    pub vertical_fov_deg: f32,
    /// Focal length along X in pixels.
    pub fx: f32,
    /// Focal length along Y in pixels.
    pub fy: f32,
    /// Principal point X in pixels.
    pub cx: f32,
    /// Principal point Y in pixels.
    pub cy: f32,
    /// Reference image width in pixels.
    pub width: u32,
    /// Reference image height in pixels.
    pub height: u32,
    /// `true` if `fx, fy, cx, cy` come from hardware calibration rather than FOV derivation.
    pub calibrated: bool,
}

impl CameraIntrinsics {
    /// Derive pinhole intrinsics and vertical FOV from horizontal FOV (degrees)
    /// and reference dimensions `(width, height)`.
    pub fn from_fov_and_size(horizontal_fov_deg: f32, width: u32, height: u32) -> Self {
        let w = width as f32;
        let h = height as f32;
        if !horizontal_fov_deg.is_finite()
            || horizontal_fov_deg <= 0.0
            || horizontal_fov_deg >= 180.0
            || width == 0
            || height == 0
        {
            return Self {
                width,
                height,
                ..Default::default()
            };
        }
        let half_h_rad = (horizontal_fov_deg * 0.5).to_radians();
        let fx = (w * 0.5) / half_h_rad.tan();
        let fy = fx;
        let vfov_deg = 2.0 * ((h * 0.5) / fy).atan().to_degrees();
        Self {
            horizontal_fov_deg,
            vertical_fov_deg: vfov_deg,
            fx,
            fy,
            cx: w * 0.5,
            cy: h * 0.5,
            width,
            height,
            calibrated: false,
        }
    }
}

/// Query optical intrinsics and FOV for an active camera session.
pub fn intrinsics(handle: &CameraHandle) -> Result<CameraIntrinsics, String> {
    #[cfg(target_os = "ios")]
    {
        ios::intrinsics(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::intrinsics(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("camera is only available on iOS and Android".into())
    }
}

/// Release camera resources.
/// On iOS this can wait for video finalization; call it off the main thread.
pub fn dispose(mut handle: CameraHandle) -> Result<(), String> {
    // Dispose preview platform view first
    if let Some(pv) = handle.preview_handle.take() {
        pv.dispose();
    }
    #[cfg(target_os = "ios")]
    {
        ios::dispose(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::dispose(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("camera is only available on iOS and Android".into())
    }
}

#[cfg(test)]
mod intrinsics_tests {
    use super::*;

    #[test]
    fn intrinsics_from_fov_computes_pinhole_matrix() {
        let i = CameraIntrinsics::from_fov_and_size(90.0, 1920, 1080);
        assert!((i.horizontal_fov_deg - 90.0).abs() < 1e-4);
        assert!((i.fx - 960.0).abs() < 1e-3);
        assert!((i.fy - 960.0).abs() < 1e-3);
        assert!((i.cx - 960.0).abs() < 1e-3);
        assert!((i.cy - 540.0).abs() < 1e-3);
        assert!(i.vertical_fov_deg > 50.0 && i.vertical_fov_deg < 65.0);
        assert!(!i.calibrated);
    }

    #[test]
    fn intrinsics_rejects_invalid_fov() {
        let i = CameraIntrinsics::from_fov_and_size(0.0, 1920, 1080);
        assert_eq!(i.fx, 0.0);
        assert_eq!(i.width, 1920);
    }
}
