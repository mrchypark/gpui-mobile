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

/// Pixel format of a live camera analysis frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameFormat {
    /// 8-bit single-plane luma/grayscale (`bytes_per_row * height` bytes).
    Grayscale8 = 0,
    /// 32-bit BGRA (`bytes_per_row * height` bytes, 4 bytes per pixel).
    Bgra8888 = 1,
    /// Tightly packed NV21 (Y plane followed by interleaved VU plane).
    Nv21 = 2,
}

impl FrameFormat {
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    #[allow(dead_code)]
    pub(crate) fn from_code(code: u32) -> Self {
        match code {
            1 => Self::Bgra8888,
            2 => Self::Nv21,
            _ => Self::Grayscale8,
        }
    }
}

/// Configuration for the throttled live camera analysis frame stream.
#[derive(Debug, Clone, Copy)]
pub struct FrameStreamConfig {
    /// Maximum delivery rate in frames per second (e.g. `10.0` for AprilTag/QR).
    pub max_fps: f32,
    /// Preferred pixel format (`Grayscale8` is supported natively on iOS and Android).
    pub format: FrameFormat,
}

impl Default for FrameStreamConfig {
    fn default() -> Self {
        Self {
            max_fps: 10.0,
            format: FrameFormat::Grayscale8,
        }
    }
}

/// A single live analysis frame delivered from the camera pipeline.
#[derive(Debug, Clone)]
pub struct CameraFrame {
    pub width: u32,
    pub height: u32,
    pub bytes_per_row: u32,
    pub format: FrameFormat,
    /// Monotonic capture timestamp in nanoseconds.
    pub timestamp_ns: u64,
    pub data: Vec<u8>,
}

#[allow(dead_code)]
struct FrameCallbackSlot {
    min_interval_ns: u64,
    last_delivered_ns: u64,
    callback: Box<dyn FnMut(CameraFrame) + Send + 'static>,
}

static FRAME_CALLBACKS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<usize, FrameCallbackSlot>>,
> = std::sync::OnceLock::new();

fn frame_callbacks(
) -> &'static std::sync::Mutex<std::collections::HashMap<usize, FrameCallbackSlot>> {
    FRAME_CALLBACKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(any(target_os = "ios", target_os = "android", test))]
pub(crate) fn dispatch_frame(handle_id: usize, frame: CameraFrame) {
    let mut map = match frame_callbacks().lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    let Some(slot) = map.get_mut(&handle_id) else {
        return;
    };
    if slot.min_interval_ns > 0
        && slot.last_delivered_ns > 0
        && frame.timestamp_ns > slot.last_delivered_ns
        && frame.timestamp_ns.saturating_sub(slot.last_delivered_ns) < slot.min_interval_ns
    {
        return;
    }
    slot.last_delivered_ns = frame.timestamp_ns;
    (slot.callback)(frame);
}

/// Start a throttled live camera analysis frame stream without interrupting preview.
///
/// Useful for on-device AprilTag / QR marker detection. Call [`stop_frame_stream`]
/// when done, or dispose the [`CameraHandle`].
pub fn start_frame_stream(
    handle: &CameraHandle,
    config: FrameStreamConfig,
    callback: impl FnMut(CameraFrame) + Send + 'static,
) -> Result<(), String> {
    let max_fps = if config.max_fps.is_finite() && config.max_fps > 0.0 {
        config.max_fps
    } else {
        10.0
    };
    let min_interval_ns = (1_000_000_000.0 / f64::from(max_fps)) as u64;
    let normalized = FrameStreamConfig {
        max_fps,
        format: config.format,
    };

    frame_callbacks().lock().unwrap().insert(
        handle.id,
        FrameCallbackSlot {
            min_interval_ns,
            last_delivered_ns: 0,
            callback: Box::new(callback),
        },
    );

    #[cfg(target_os = "ios")]
    let res = ios::start_frame_stream(handle, normalized);
    #[cfg(target_os = "android")]
    let res = android::start_frame_stream(handle, normalized);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let res: Result<(), String> = {
        let _ = normalized;
        Err("camera is only available on iOS and Android".into())
    };

    if res.is_err() {
        frame_callbacks().lock().unwrap().remove(&handle.id);
    }
    res
}

/// Stop the live camera analysis frame stream for `handle`.
pub fn stop_frame_stream(handle: &CameraHandle) -> Result<(), String> {
    frame_callbacks().lock().unwrap().remove(&handle.id);
    #[cfg(target_os = "ios")]
    {
        ios::stop_frame_stream(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::stop_frame_stream(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Ok(())
    }
}

/// Release camera resources.
/// On iOS this can wait for video finalization; call it off the main thread.
pub fn dispose(mut handle: CameraHandle) -> Result<(), String> {
    let _ = stop_frame_stream(&handle);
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

    #[test]
    fn frame_stream_dispatch_throttles_by_timestamp() {
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = count.clone();
        let handle_id = 999_991;
        frame_callbacks().lock().unwrap().insert(
            handle_id,
            FrameCallbackSlot {
                min_interval_ns: 100_000_000, // 10 Hz
                last_delivered_ns: 0,
                callback: Box::new(move |_| {
                    c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }),
            },
        );
        let mk = |ts| CameraFrame {
            width: 16,
            height: 16,
            bytes_per_row: 16,
            format: FrameFormat::Grayscale8,
            timestamp_ns: ts,
            data: vec![0; 256],
        };
        dispatch_frame(handle_id, mk(1_000_000_000));
        dispatch_frame(handle_id, mk(1_050_000_000)); // throttled (< 100ms)
        dispatch_frame(handle_id, mk(1_100_000_000)); // delivered (== 100ms)
        frame_callbacks().lock().unwrap().remove(&handle_id);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}
