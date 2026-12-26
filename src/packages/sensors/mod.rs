//! Device sensor access — accelerometer, gyroscope, magnetometer, barometer.
//!
//! Readings start lazily and return `None` until native data arrives. Updates stop
//! in the background and resume on a subsequent foreground read. iOS pressure
//! requires `NSMotionUsageDescription` and motion authorization. Availability
//! describes hardware, not permission or whether a reading has arrived.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;

/// A 3-axis sensor reading (x, y, z) in SI units.
///
/// - Accelerometer: m/s²
/// - Gyroscope: rad/s
/// - Magnetometer: µT (microtesla)
#[derive(Debug, Clone, Copy, Default)]
pub struct SensorData {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// Atmospheric pressure reading.
#[derive(Debug, Clone, Copy, Default)]
pub struct BarometerData {
    /// Pressure in hectopascals (hPa).
    pub pressure: f64,
}

#[cfg(any(target_os = "ios", test))]
fn pressure_from_kpa(pressure: f64) -> Option<BarometerData> {
    let pressure = pressure * 10.0;
    (pressure.is_finite() && pressure > 0.0).then_some(BarometerData { pressure })
}

/// Magnetic calibration quality for fused orientation readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MagneticAccuracy {
    #[default]
    Uncalibrated,
    Low,
    Medium,
    High,
}

impl MagneticAccuracy {
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    #[allow(dead_code)]
    pub(crate) fn from_code(code: i32) -> Self {
        match code {
            1 => Self::Low,
            2 => Self::Medium,
            3 => Self::High,
            _ => Self::Uncalibrated,
        }
    }
}

/// Fused 3DoF device attitude aligned to True North and gravity.
///
/// The unit quaternion `(qx, qy, qz, qw)` represents device orientation in the
/// reference frame (True North + Z-up when available, falling back to Magnetic
/// North or gravity-aligned arbitrary north).
#[derive(Debug, Clone, Copy, Default)]
pub struct AttitudeData {
    pub qx: f64,
    pub qy: f64,
    pub qz: f64,
    pub qw: f64,
    /// Compass heading in degrees `[0, 360)` relative to True North.
    pub heading_deg: f64,
    /// Calibration quality of the magnetic heading.
    pub magnetic_accuracy: MagneticAccuracy,
    /// `true` when magnetic interference is detected or accuracy is low/uncalibrated.
    pub magnetic_interference: bool,
}

impl AttitudeData {
    /// Convert the unit quaternion into a row-major 3×3 rotation matrix.
    pub fn rotation_matrix(&self) -> [f64; 9] {
        let norm =
            (self.qx * self.qx + self.qy * self.qy + self.qz * self.qz + self.qw * self.qw).sqrt();
        if !norm.is_finite() || norm <= 0.0 {
            return [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        }
        let (x, y, z, w) = (
            self.qx / norm,
            self.qy / norm,
            self.qz / norm,
            self.qw / norm,
        );
        let xx = x * x;
        let yy = y * y;
        let zz = z * z;
        let xy = x * y;
        let xz = x * z;
        let yz = y * z;
        let wx = w * x;
        let wy = w * y;
        let wz = w * z;
        [
            1.0 - 2.0 * (yy + zz),
            2.0 * (xy - wz),
            2.0 * (xz + wy),
            2.0 * (xy + wz),
            1.0 - 2.0 * (xx + zz),
            2.0 * (yz - wx),
            2.0 * (xz - wy),
            2.0 * (yz + wx),
            1.0 - 2.0 * (xx + yy),
        ]
    }
}

/// Which sensor types are available on this device.
#[derive(Debug, Clone, Copy, Default)]
pub struct SensorAvailability {
    pub accelerometer: bool,
    pub gyroscope: bool,
    pub magnetometer: bool,
    pub barometer: bool,
    /// Fused 3DoF attitude (`CMDeviceMotion` on iOS, `TYPE_ROTATION_VECTOR` on Android).
    pub attitude: bool,
}

/// Check which sensors are available on this device.
pub fn available_sensors() -> SensorAvailability {
    #[cfg(target_os = "ios")]
    {
        ios::available_sensors()
    }
    #[cfg(target_os = "android")]
    {
        android::available_sensors()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        SensorAvailability::default()
    }
}

/// Get the latest accelerometer reading (includes gravity).
pub fn accelerometer() -> Option<SensorData> {
    #[cfg(target_os = "ios")]
    {
        ios::accelerometer()
    }
    #[cfg(target_os = "android")]
    {
        android::accelerometer()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        None
    }
}

/// Get the latest gyroscope reading.
pub fn gyroscope() -> Option<SensorData> {
    #[cfg(target_os = "ios")]
    {
        ios::gyroscope()
    }
    #[cfg(target_os = "android")]
    {
        android::gyroscope()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        None
    }
}

/// Get the latest magnetometer reading.
pub fn magnetometer() -> Option<SensorData> {
    #[cfg(target_os = "ios")]
    {
        ios::magnetometer()
    }
    #[cfg(target_os = "android")]
    {
        android::magnetometer()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        None
    }
}

/// Get the latest barometer (atmospheric pressure) reading.
pub fn barometer() -> Option<BarometerData> {
    #[cfg(target_os = "ios")]
    {
        ios::barometer()
    }
    #[cfg(target_os = "android")]
    {
        android::barometer()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        None
    }
}

/// Get the latest fused 3DoF device attitude aligned to True North and gravity.
///
/// - **iOS**: `CMDeviceMotion` with `CMAttitudeReferenceFrameXTrueNorthZVertical`
///   (falling back to Magnetic North / gravity-aligned frame when unavailable).
/// - **Android**: `Sensor.TYPE_ROTATION_VECTOR`, with True North declination
///   applied when [`set_declination_location`] has been called.
pub fn attitude() -> Option<AttitudeData> {
    #[cfg(target_os = "ios")]
    {
        ios::attitude()
    }
    #[cfg(target_os = "android")]
    {
        android::attitude()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        None
    }
}

/// Supply the current WGS84 location `(latitude, longitude, altitude_m)` so
/// Android can compute magnetic declination via `GeomagneticField` and align
/// [`attitude`] to True North. No-op on iOS (CoreMotion handles True North).
pub fn set_declination_location(latitude: f64, longitude: f64, altitude_m: f64) {
    #[cfg(target_os = "android")]
    {
        android::set_declination_location(latitude, longitude, altitude_m);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (latitude, longitude, altitude_m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attitude_identity_quaternion_gives_identity_matrix() {
        let a = AttitudeData {
            qx: 0.0,
            qy: 0.0,
            qz: 0.0,
            qw: 1.0,
            ..Default::default()
        };
        let m = a.rotation_matrix();
        let expected = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        for (got, want) in m.iter().zip(expected.iter()) {
            assert!((got - want).abs() < 1e-12);
        }
    }

    #[test]
    fn attitude_90_deg_z_rotation_matrix() {
        let half = std::f64::consts::FRAC_PI_4;
        let a = AttitudeData {
            qx: 0.0,
            qy: 0.0,
            qz: half.sin(),
            qw: half.cos(),
            ..Default::default()
        };
        let m = a.rotation_matrix();
        // Rotating (1, 0, 0) by +90 deg around Z yields (0, 1, 0).
        assert!(m[0].abs() < 1e-12);
        assert!((m[1] + 1.0).abs() < 1e-12);
        assert!((m[3] - 1.0).abs() < 1e-12);
        assert!(m[4].abs() < 1e-12);
        assert!((m[8] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn core_motion_kpa_is_converted_to_hpa() {
        assert_eq!(pressure_from_kpa(101.325).unwrap().pressure, 1013.25);
    }

    #[test]
    fn invalid_pressure_is_not_a_sample() {
        for value in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MAX] {
            assert!(pressure_from_kpa(value).is_none());
        }
    }
}
