//! Hardware-backed encrypted key-value storage (iOS Keychain / Android Keystore).

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;

#[cfg(any(target_os = "ios", target_os = "android", test))]
fn validate_key(key: &str) -> Result<&str, String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err("Secret key must not be empty".into());
    }
    Ok(trimmed)
}

/// Store or overwrite an encrypted secret for `key`.
pub fn set_secret(key: &str, value: &str) -> Result<(), String> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let key = validate_key(key)?;
    #[cfg(target_os = "ios")]
    {
        ios::set_secret(key, value)
    }
    #[cfg(target_os = "android")]
    {
        android::set_secret(key, value)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (key, value);
        Err("secure_storage is only available on iOS and Android".into())
    }
}

/// Retrieve a stored secret for `key`, or `Ok(None)` if not present.
pub fn get_secret(key: &str) -> Result<Option<String>, String> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let key = validate_key(key)?;
    #[cfg(target_os = "ios")]
    {
        ios::get_secret(key)
    }
    #[cfg(target_os = "android")]
    {
        android::get_secret(key)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = key;
        Err("secure_storage is only available on iOS and Android".into())
    }
}

/// Delete a stored secret for `key`. Succeeds if the key does not exist.
pub fn delete_secret(key: &str) -> Result<(), String> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let key = validate_key(key)?;
    #[cfg(target_os = "ios")]
    {
        ios::delete_secret(key)
    }
    #[cfg(target_os = "android")]
    {
        android::delete_secret(key)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = key;
        Err("secure_storage is only available on iOS and Android".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_or_whitespace_keys_are_rejected() {
        assert!(validate_key("").is_err());
        assert!(validate_key("   \t\n").is_err());
        assert_eq!(validate_key(" auth_token "), Ok("auth_token"));
    }
}
