//! Optional 6DoF AR World Tracking package (ARKit on iOS, ARCore on Android).
//!
//! Enable via `features = ["ar"]`. On iOS, links `ARKit` on device builds and
//! degrades cleanly (`is_supported() == false`) on Simulator. On Android, loads
//! ARCore (`com.google.ar:core`) reflectively so Gradle builds succeed even if
//! the ARCore AAR is not bundled.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;

/// World coordinate alignment for 6DoF tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorldAlignment {
    /// Y-axis aligned with gravity, arbitrary horizontal heading.
    Gravity = 0,
    /// Y-axis aligned with gravity and horizontal axes aligned with True North.
    #[default]
    GravityAndHeading = 1,
}

/// Plane detection mode for ground/wall raycasting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaneDetection {
    None = 0,
    #[default]
    Horizontal = 1,
    Vertical = 2,
    HorizontalAndVertical = 3,
}

/// Configuration for starting a 6DoF AR session.
#[derive(Debug, Clone, Copy, Default)]
pub struct ArConfig {
    pub world_alignment: WorldAlignment,
    pub plane_detection: PlaneDetection,
}

/// Reason why AR tracking is currently limited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrackingLimitedReason {
    #[default]
    Initializing = 0,
    ExcessiveMotion = 1,
    InsufficientFeatures = 2,
    Relocalizing = 3,
    Unknown = 4,
}

/// Current 6DoF tracking state of the AR session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrackingState {
    #[default]
    NotAvailable,
    Limited(TrackingLimitedReason),
    Normal,
}

impl TrackingState {
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    #[allow(dead_code)]
    pub(crate) fn from_codes(state: i32, reason: i32) -> Self {
        match state {
            2 => Self::Normal,
            1 => Self::Limited(match reason {
                0 => TrackingLimitedReason::Initializing,
                1 => TrackingLimitedReason::ExcessiveMotion,
                2 => TrackingLimitedReason::InsufficientFeatures,
                3 => TrackingLimitedReason::Relocalizing,
                _ => TrackingLimitedReason::Unknown,
            }),
            _ => Self::NotAvailable,
        }
    }
}

/// Latest 6DoF camera pose and projection matrix from an AR frame.
#[derive(Debug, Clone, Copy)]
pub struct ArPose {
    /// Column-major 4×4 camera-to-world transform matrix (meters).
    pub camera_transform: [f32; 16],
    /// Column-major 4×4 perspective projection matrix.
    pub projection_matrix: [f32; 16],
    pub tracking_state: TrackingState,
    /// Frame timestamp in nanoseconds.
    pub timestamp_ns: u64,
}

impl Default for ArPose {
    fn default() -> Self {
        let identity = [
            1.0, 0.0, 0.0, 0.0, // col 0
            0.0, 1.0, 0.0, 0.0, // col 1
            0.0, 0.0, 1.0, 0.0, // col 2
            0.0, 0.0, 0.0, 1.0, // col 3
        ];
        Self {
            camera_transform: identity,
            projection_matrix: identity,
            tracking_state: TrackingState::NotAvailable,
            timestamp_ns: 0,
        }
    }
}

impl ArPose {
    /// Camera translation `(x, y, z)` in world coordinates (meters).
    pub fn camera_position(&self) -> [f32; 3] {
        [
            self.camera_transform[12],
            self.camera_transform[13],
            self.camera_transform[14],
        ]
    }

    /// Project a 3D world point `[x, y, z]` into 2D screen coordinates
    /// `[px, py]` in `[0..viewport_w, 0..viewport_h]` (top-left origin).
    /// Returns `None` if the point is behind the camera or matrix is singular.
    pub fn project_world_point(
        &self,
        world: [f32; 3],
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<[f32; 2]> {
        let view = invert_rigid_transform(&self.camera_transform);
        let cam = mul_mat4_vec4(&view, [world[0], world[1], world[2], 1.0]);
        let clip = mul_mat4_vec4(&self.projection_matrix, cam);
        if !clip[3].is_finite() || clip[3] <= 1e-6 {
            return None;
        }
        let ndc_x = clip[0] / clip[3];
        let ndc_y = clip[1] / clip[3];
        let ndc_z = clip[2] / clip[3];
        if ndc_z < -1.0 || ndc_z > 1.0 {
            return None;
        }
        let sx = (ndc_x * 0.5 + 0.5) * viewport_w;
        let sy = (0.5 - ndc_y * 0.5) * viewport_h;
        Some([sx, sy])
    }
}

fn invert_rigid_transform(m: &[f32; 16]) -> [f32; 16] {
    // Transpose 3x3 rotation part R^T and compute -R^T * t
    let (tx, ty, tz) = (m[12], m[13], m[14]);
    let r00 = m[0];
    let r01 = m[4];
    let r02 = m[8];
    let r10 = m[1];
    let r11 = m[5];
    let r12 = m[9];
    let r20 = m[2];
    let r21 = m[6];
    let r22 = m[10];
    [
        r00,
        r01,
        r02,
        0.0,
        r10,
        r11,
        r12,
        0.0,
        r20,
        r21,
        r22,
        0.0,
        -(r00 * tx + r10 * ty + r20 * tz),
        -(r01 * tx + r11 * ty + r21 * tz),
        -(r02 * tx + r12 * ty + r22 * tz),
        1.0,
    ]
}

fn mul_mat4_vec4(m: &[f32; 16], v: [f32; 4]) -> [f32; 4] {
    [
        m[0] * v[0] + m[4] * v[1] + m[8] * v[2] + m[12] * v[3],
        m[1] * v[0] + m[5] * v[1] + m[9] * v[2] + m[13] * v[3],
        m[2] * v[0] + m[6] * v[1] + m[10] * v[2] + m[14] * v[3],
        m[3] * v[0] + m[7] * v[1] + m[11] * v[2] + m[15] * v[3],
    ]
}

/// A world-locked anchor managed by the AR session.
#[derive(Debug, Clone)]
pub struct ArAnchor {
    pub id: String,
    /// Column-major 4×4 world transform matrix.
    pub transform: [f32; 16],
}

/// Result of raycasting a normalized screen point onto a detected plane.
#[derive(Debug, Clone, Copy)]
pub struct ArRaycastHit {
    pub world_position: [f32; 3],
    /// Column-major 4×4 hit transform on the plane.
    pub transform: [f32; 16],
    /// Distance from the camera to the hit point in meters.
    pub distance_m: f32,
}

/// Handle to an active AR world-tracking session.
#[derive(Debug)]
pub struct ArSessionHandle {
    pub id: usize,
}

/// Whether 6DoF AR world tracking is supported on this device/runtime.
pub fn is_supported() -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::is_supported()
    }
    #[cfg(target_os = "android")]
    {
        android::is_supported()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        false
    }
}

/// Start a new 6DoF AR session.
pub fn start_session(config: ArConfig) -> Result<ArSessionHandle, String> {
    #[cfg(target_os = "ios")]
    {
        ios::start_session(config)
    }
    #[cfg(target_os = "android")]
    {
        android::start_session(config)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = config;
        Err("AR is only available on iOS and Android".into())
    }
}

/// Pause an active AR session.
pub fn pause_session(handle: &ArSessionHandle) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::pause_session(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::pause_session(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("AR is only available on iOS and Android".into())
    }
}

/// Resume a paused AR session.
pub fn resume_session(handle: &ArSessionHandle) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::resume_session(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::resume_session(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Err("AR is only available on iOS and Android".into())
    }
}

/// Query the latest 6DoF camera pose and projection matrix for `(viewport_w, viewport_h)`.
pub fn latest_pose(
    handle: &ArSessionHandle,
    viewport_w: f32,
    viewport_h: f32,
) -> Result<ArPose, String> {
    #[cfg(target_os = "ios")]
    {
        ios::latest_pose(handle, viewport_w, viewport_h)
    }
    #[cfg(target_os = "android")]
    {
        android::latest_pose(handle, viewport_w, viewport_h)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, viewport_w, viewport_h);
        Err("AR is only available on iOS and Android".into())
    }
}

/// Raycast a normalized screen point `(norm_x, norm_y)` in `[0.0, 1.0]` against detected planes.
pub fn raycast_ground_plane(
    handle: &ArSessionHandle,
    norm_x: f32,
    norm_y: f32,
) -> Result<Option<ArRaycastHit>, String> {
    #[cfg(target_os = "ios")]
    {
        ios::raycast_ground_plane(handle, norm_x, norm_y)
    }
    #[cfg(target_os = "android")]
    {
        android::raycast_ground_plane(handle, norm_x, norm_y)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, norm_x, norm_y);
        Err("AR is only available on iOS and Android".into())
    }
}

/// Create a world anchor at the given column-major 4×4 `transform`.
pub fn create_anchor(handle: &ArSessionHandle, transform: [f32; 16]) -> Result<ArAnchor, String> {
    #[cfg(target_os = "ios")]
    {
        ios::create_anchor(handle, transform)
    }
    #[cfg(target_os = "android")]
    {
        android::create_anchor(handle, transform)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, transform);
        Err("AR is only available on iOS and Android".into())
    }
}

/// Remove a previously created world anchor.
pub fn remove_anchor(handle: &ArSessionHandle, anchor_id: &str) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::remove_anchor(handle, anchor_id)
    }
    #[cfg(target_os = "android")]
    {
        android::remove_anchor(handle, anchor_id)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (handle, anchor_id);
        Err("AR is only available on iOS and Android".into())
    }
}

/// Dispose of an AR session and release native resources.
pub fn dispose_session(handle: ArSessionHandle) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        ios::dispose_session(handle)
    }
    #[cfg(target_os = "android")]
    {
        android::dispose_session(handle)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = handle;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_world_point_center_maps_to_viewport_center() {
        // Simple OpenGL-style perspective matrix looking down -Z (fov=90, aspect=1, near=0.1, far=100)
        let n = 0.1f32;
        let f = 100.0f32;
        let proj = [
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            -(f + n) / (f - n),
            -1.0,
            0.0,
            0.0,
            -(2.0 * f * n) / (f - n),
            0.0,
        ];
        let pose = ArPose {
            projection_matrix: proj,
            tracking_state: TrackingState::Normal,
            ..Default::default()
        };
        let p = pose
            .project_world_point([0.0, 0.0, -5.0], 1000.0, 800.0)
            .expect("in front of camera");
        assert!((p[0] - 500.0).abs() < 1e-3);
        assert!((p[1] - 400.0).abs() < 1e-3);
        assert!(pose
            .project_world_point([0.0, 0.0, 5.0], 1000.0, 800.0)
            .is_none());
    }

    #[test]
    fn tracking_state_from_codes_maps_variants() {
        assert_eq!(TrackingState::from_codes(2, 0), TrackingState::Normal);
        assert_eq!(
            TrackingState::from_codes(1, 2),
            TrackingState::Limited(TrackingLimitedReason::InsufficientFeatures)
        );
        assert_eq!(TrackingState::from_codes(0, 0), TrackingState::NotAvailable);
    }
}
