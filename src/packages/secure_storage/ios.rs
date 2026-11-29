use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use std::ffi::c_void;

#[link(name = "Security", kind = "framework")]
extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {}

const ERR_SEC_SUCCESS: i32 = 0;
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;

unsafe extern "C" {
    static kSecClass: *const c_void;
    static kSecClassGenericPassword: *const c_void;
    static kSecAttrService: *const c_void;
    static kSecAttrAccount: *const c_void;
    static kSecAttrAccessible: *const c_void;
    static kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly: *const c_void;
    static kSecValueData: *const c_void;
    static kSecReturnData: *const c_void;
    static kSecMatchLimit: *const c_void;
    static kSecMatchLimitOne: *const c_void;

    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;

    fn CFDictionaryCreateMutable(
        allocator: *const c_void,
        capacity: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *mut c_void;
    fn CFDictionarySetValue(dict: *mut c_void, key: *const c_void, value: *const c_void);
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *const c_void;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFRelease(cf: *const c_void);

    fn SecItemAdd(attributes: *mut AnyObject, result: *mut *mut AnyObject) -> i32;
    fn SecItemCopyMatching(query: *mut AnyObject, result: *mut *mut AnyObject) -> i32;
    fn SecItemUpdate(query: *mut AnyObject, attributes_to_update: *mut AnyObject) -> i32;
    fn SecItemDelete(query: *mut AnyObject) -> i32;
}

struct CfOwned(*const c_void);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

unsafe fn service_identifier() -> *mut AnyObject {
    let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
    let id: *mut AnyObject = if !bundle.is_null() {
        msg_send![bundle, bundleIdentifier]
    } else {
        std::ptr::null_mut()
    };
    if !id.is_null() {
        id
    } else {
        crate::ios::util::nsstring("dev.gpui.mobile.secure_storage")
    }
}

unsafe fn base_query(key: &str) -> Result<CfOwned, String> {
    let dict = CFDictionaryCreateMutable(
        std::ptr::null(),
        0,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks,
    );
    if dict.is_null() {
        return Err("Failed to allocate Keychain query dictionary".into());
    }
    let service = service_identifier();
    let account = crate::ios::util::nsstring(key);
    CFDictionarySetValue(dict, kSecClass, kSecClassGenericPassword);
    CFDictionarySetValue(dict, kSecAttrService, service.cast());
    CFDictionarySetValue(dict, kSecAttrAccount, account.cast());
    Ok(CfOwned(dict))
}

unsafe fn cf_data_from_bytes(bytes: &[u8]) -> Result<CfOwned, String> {
    let data = CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
    if data.is_null() {
        return Err("Failed to allocate CFData for Keychain value".into());
    }
    Ok(CfOwned(data))
}

pub fn set_secret(key: &str, value: &str) -> Result<(), String> {
    unsafe {
        let data = cf_data_from_bytes(value.as_bytes())?;
        let attrs = base_query(key)?;
        CFDictionarySetValue(attrs.0.cast_mut(), kSecValueData, data.0);
        CFDictionarySetValue(
            attrs.0.cast_mut(),
            kSecAttrAccessible,
            kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        );

        let status = SecItemAdd(attrs.0.cast_mut().cast(), std::ptr::null_mut());
        if status == ERR_SEC_SUCCESS {
            return Ok(());
        }
        if status == ERR_SEC_DUPLICATE_ITEM {
            let query = base_query(key)?;
            let update_dict = CFDictionaryCreateMutable(
                std::ptr::null(),
                0,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            );
            if update_dict.is_null() {
                return Err("Failed to allocate Keychain update dictionary".into());
            }
            let update_owned = CfOwned(update_dict);
            CFDictionarySetValue(update_owned.0.cast_mut(), kSecValueData, data.0);
            CFDictionarySetValue(
                update_owned.0.cast_mut(),
                kSecAttrAccessible,
                kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
            );
            let update_status =
                SecItemUpdate(query.0.cast_mut().cast(), update_owned.0.cast_mut().cast());
            if update_status == ERR_SEC_SUCCESS {
                return Ok(());
            }
            return Err(format!(
                "SecItemUpdate failed with OSStatus {update_status}"
            ));
        }
        Err(format!("SecItemAdd failed with OSStatus {status}"))
    }
}

pub fn get_secret(key: &str) -> Result<Option<String>, String> {
    unsafe {
        let query = base_query(key)?;
        CFDictionarySetValue(query.0.cast_mut(), kSecReturnData, kCFBooleanTrue);
        CFDictionarySetValue(query.0.cast_mut(), kSecMatchLimit, kSecMatchLimitOne);

        let mut result: *mut AnyObject = std::ptr::null_mut();
        let status = SecItemCopyMatching(query.0.cast_mut().cast(), &mut result);
        if status == ERR_SEC_ITEM_NOT_FOUND {
            return Ok(None);
        }
        if status != ERR_SEC_SUCCESS {
            return Err(format!("SecItemCopyMatching failed with OSStatus {status}"));
        }
        if result.is_null() {
            return Ok(None);
        }
        let owned = CfOwned(result.cast());
        let len = CFDataGetLength(owned.0);
        if len < 0 {
            return Err("Keychain returned negative data length".into());
        }
        let slice = if len == 0 {
            &[]
        } else {
            let ptr = CFDataGetBytePtr(owned.0);
            if ptr.is_null() {
                return Err("Keychain returned null byte pointer".into());
            }
            std::slice::from_raw_parts(ptr, len as usize)
        };
        let secret = String::from_utf8(slice.to_vec())
            .map_err(|e| format!("Keychain value is not valid UTF-8: {e}"))?;
        Ok(Some(secret))
    }
}

pub fn delete_secret(key: &str) -> Result<(), String> {
    unsafe {
        let query = base_query(key)?;
        let status = SecItemDelete(query.0.cast_mut().cast());
        if status == ERR_SEC_SUCCESS || status == ERR_SEC_ITEM_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("SecItemDelete failed with OSStatus {status}"))
        }
    }
}
