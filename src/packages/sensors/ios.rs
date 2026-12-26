use super::{AttitudeData, BarometerData, MagneticAccuracy, SensorAvailability, SensorData};

extern "C" {
    fn gpui_sensors_available() -> u32;
    fn gpui_sensors_read(sensor: u32, values: *mut f64) -> bool;
    fn gpui_sensors_read_attitude(out7: *mut f64) -> bool;
}

pub fn available_sensors() -> SensorAvailability {
    let bits = unsafe { gpui_sensors_available() };
    SensorAvailability {
        accelerometer: bits & 1 != 0,
        gyroscope: bits & 2 != 0,
        magnetometer: bits & 4 != 0,
        barometer: bits & 8 != 0,
        attitude: bits & 16 != 0,
    }
}
fn read(sensor: u32) -> Option<[f64; 3]> {
    let mut values = [0.0; 3];
    unsafe { gpui_sensors_read(sensor, values.as_mut_ptr()) }.then_some(values)
}
fn axes(sensor: u32) -> Option<SensorData> {
    read(sensor).map(|[x, y, z]| SensorData { x, y, z })
}
pub fn accelerometer() -> Option<SensorData> {
    axes(0)
}
pub fn gyroscope() -> Option<SensorData> {
    axes(1)
}
pub fn magnetometer() -> Option<SensorData> {
    axes(2)
}
pub fn barometer() -> Option<BarometerData> {
    read(3).and_then(|values| super::pressure_from_kpa(values[0]))
}

pub fn attitude() -> Option<AttitudeData> {
    let mut out = [0.0f64; 7];
    if !unsafe { gpui_sensors_read_attitude(out.as_mut_ptr()) } {
        return None;
    }
    let accuracy = MagneticAccuracy::from_code(out[5] as i32);
    Some(AttitudeData {
        qx: out[0],
        qy: out[1],
        qz: out[2],
        qw: out[3],
        heading_deg: out[4],
        magnetic_accuracy: accuracy,
        magnetic_interference: out[6] >= 0.5,
    })
}
