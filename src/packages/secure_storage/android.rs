use crate::android::platform_credentials;

const SERVICE_PREFIX: &str = "dev.gpui.mobile.secure_storage:";

fn service_for_key(key: &str) -> String {
    format!("{SERVICE_PREFIX}{key}")
}

pub fn set_secret(key: &str, value: &str) -> Result<(), String> {
    platform_credentials::write(&service_for_key(key), key, value.as_bytes())
        .map_err(|e| format!("secure_storage set_secret failed: {e}"))
}

pub fn get_secret(key: &str) -> Result<Option<String>, String> {
    let Some((_, bytes)) = platform_credentials::read(&service_for_key(key))
        .map_err(|e| format!("secure_storage get_secret failed: {e}"))?
    else {
        return Ok(None);
    };
    let secret = String::from_utf8(bytes)
        .map_err(|e| format!("secure_storage value is not valid UTF-8: {e}"))?;
    Ok(Some(secret))
}

pub fn delete_secret(key: &str) -> Result<(), String> {
    platform_credentials::delete(&service_for_key(key))
        .map_err(|e| format!("secure_storage delete_secret failed: {e}"))
}
