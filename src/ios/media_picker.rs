//! UIKit media capture and photo-library selection for SDUI file inputs.

use super::file_picker::{CaptureSource, FilePickerError};
use anyhow::{anyhow, Result};
use futures::channel::oneshot;
use objc2::{
    class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel},
    sel,
};
use std::{
    cell::RefCell,
    ffi::CStr,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use uuid::Uuid;

type PickerResult = Result<Option<Vec<PathBuf>>>;

struct PendingPicker {
    sender: oneshot::Sender<PickerResult>,
    // UIKit retains its picker while presented but stores its delegate weakly.
    _delegate: Retained<AnyObject>,
    picker: Retained<AnyObject>,
}

thread_local! {
    static PENDING: RefCell<Option<PendingPicker>> = const { RefCell::new(None) };
}

#[link(name = "UIKit", kind = "framework")]
extern "C" {
    fn UIImageJPEGRepresentation(image: *mut AnyObject, quality: f64) -> *mut AnyObject;
}

fn delegate_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut builder =
            ClassBuilder::new(c"GpuiSduiMediaPickerDelegate", class!(NSObject)).unwrap();
        for protocol_name in [
            c"UIImagePickerControllerDelegate",
            c"UINavigationControllerDelegate",
        ] {
            if let Some(protocol) = AnyProtocol::get(protocol_name) {
                builder.add_protocol(protocol);
            }
        }
        unsafe {
            builder.add_method(
                sel!(imagePickerController:didFinishPickingMediaWithInfo:),
                did_pick
                    as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject),
            );
            builder.add_method(
                sel!(imagePickerControllerDidCancel:),
                did_cancel as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject),
            );
        }
        builder.register()
    })
}

pub(super) fn prompt(
    source: CaptureSource,
    accept_types: &[String],
    _multiple: bool,
) -> oneshot::Receiver<PickerResult> {
    let (sender, receiver) = oneshot::channel();
    if PENDING.with(|pending| pending.borrow().is_some()) {
        let _ = sender.send(Err(anyhow!("A media picker is already open")));
        return receiver;
    }
    match unsafe { create_picker(source, accept_types) } {
        Ok((picker, delegate, presenter)) => {
            let picker_ptr = Retained::as_ptr(&picker);
            PENDING.with(|pending| {
                *pending.borrow_mut() = Some(PendingPicker {
                    sender,
                    _delegate: delegate,
                    picker,
                });
            });
            unsafe {
                let _: () = msg_send![presenter, presentViewController: picker_ptr,
                    animated: Bool::YES, completion: std::ptr::null::<AnyObject>()];
            }
        }
        Err(error) => {
            let _ = sender.send(Err(error));
        }
    }
    receiver
}

unsafe fn create_picker(
    source: CaptureSource,
    accept_types: &[String],
) -> Result<(Retained<AnyObject>, Retained<AnyObject>, *mut AnyObject)> {
    let main_thread: Bool = msg_send![class!(NSThread), isMainThread];
    if !main_thread.as_bool() {
        return Err(anyhow!("Present the iOS media picker on the main thread"));
    }
    let source_type = match source {
        CaptureSource::PhotoLibrary => 0_i64,
        CaptureSource::Camera | CaptureSource::FrontCamera => 1_i64,
    };
    let available: Bool =
        msg_send![class!(UIImagePickerController), isSourceTypeAvailable: source_type];
    if !available.as_bool() {
        return Err(FilePickerError::CaptureSourceUnavailable(source).into());
    }
    let media_types = media_types(accept_types)?;
    let app: *mut AnyObject = msg_send![class!(UIApplication), sharedApplication];
    let window: *mut AnyObject = msg_send![app, keyWindow];
    if window.is_null() {
        return Err(anyhow!("No active iOS window to present a media picker"));
    }
    let mut presenter: *mut AnyObject = msg_send![window, rootViewController];
    if presenter.is_null() {
        return Err(anyhow!("No iOS view controller to present a media picker"));
    }
    loop {
        let presented: *mut AnyObject = msg_send![presenter, presentedViewController];
        if presented.is_null() {
            break;
        }
        presenter = presented;
    }
    let picker: *mut AnyObject = msg_send![class!(UIImagePickerController), alloc];
    let picker: *mut AnyObject = msg_send![picker, init];
    let picker =
        Retained::from_raw(picker).ok_or_else(|| anyhow!("Could not create media picker"))?;
    let _: () = msg_send![&*picker, setSourceType: source_type];
    if source == CaptureSource::FrontCamera {
        let available: Bool =
            msg_send![class!(UIImagePickerController), isCameraDeviceAvailable: 1_i64];
        if !available.as_bool() {
            return Err(FilePickerError::CaptureSourceUnavailable(source).into());
        }
        let _: () = msg_send![&*picker, setCameraDevice: 1_i64];
    }
    let _: () = msg_send![&*picker, setMediaTypes: media_types];
    let delegate: *mut AnyObject = msg_send![delegate_class(), new];
    let delegate = Retained::from_raw(delegate)
        .ok_or_else(|| anyhow!("Could not create media picker delegate"))?;
    let _: () = msg_send![&*picker, setDelegate: &*delegate];
    Ok((picker, delegate, presenter))
}

unsafe fn media_types(accept_types: &[String]) -> Result<*mut AnyObject> {
    let allows_images = accept_types.is_empty()
        || accept_types.iter().any(|accept| {
            let value = accept.trim().to_ascii_lowercase();
            value == "image/*"
                || value == "public.image"
                || value.starts_with("image/")
                || matches!(value.as_str(), ".jpg" | ".jpeg" | ".png" | ".heic" | ".gif")
        });
    let allows_movies = accept_types.is_empty()
        || accept_types.iter().any(|accept| {
            let value = accept.trim().to_ascii_lowercase();
            value == "video/*"
                || value == "public.movie"
                || value.starts_with("video/")
                || matches!(value.as_str(), ".mov" | ".mp4" | ".m4v")
        });
    let mut types = Vec::new();
    if allows_images {
        types.push(super::util::nsstring("public.image"));
    }
    if allows_movies {
        types.push(super::util::nsstring("public.movie"));
    }
    if types.is_empty() {
        return Err(FilePickerError::MediaTypeUnsupported.into());
    }
    Ok(msg_send![class!(NSArray), arrayWithObjects: types.as_ptr(), count: types.len()])
}

unsafe extern "C" fn did_pick(
    _: *mut AnyObject,
    _: Sel,
    controller: *mut AnyObject,
    info: *mut AnyObject,
) {
    complete(
        controller,
        import_selection(info).map(|path| Some(vec![path])),
    );
}

unsafe extern "C" fn did_cancel(_: *mut AnyObject, _: Sel, controller: *mut AnyObject) {
    complete(controller, Ok(None));
}

fn complete(controller: *mut AnyObject, result: PickerResult) {
    let pending = PENDING.with(|pending| {
        let mut pending = pending.borrow_mut();
        if pending
            .as_ref()
            .is_some_and(|picker| Retained::as_ptr(&picker.picker) == controller)
        {
            pending.take()
        } else {
            None
        }
    });
    if let Some(pending) = pending {
        unsafe {
            let _: () = msg_send![controller, dismissViewControllerAnimated: Bool::YES,
                completion: std::ptr::null::<AnyObject>()];
        }
        let _ = pending.sender.send(result);
    }
}

unsafe fn import_selection(info: *mut AnyObject) -> Result<PathBuf> {
    let media_url: *mut AnyObject =
        msg_send![info, objectForKey: super::util::nsstring("UIImagePickerControllerMediaURL")];
    if !media_url.is_null() {
        let path: *mut AnyObject = msg_send![media_url, path];
        let utf8: *const std::ffi::c_char = msg_send![path, UTF8String];
        if utf8.is_null() {
            return Err(anyhow!("Media picker returned an unreadable video URL"));
        }
        let source = PathBuf::from(CStr::from_ptr(utf8).to_string_lossy().into_owned());
        return copy_into_sandbox(&source);
    }
    // Preserve the original library file format (for example PNG) when UIKit
    // supplies a URL; re-encoding every asset as JPEG breaks accept filters.
    let image_url: *mut AnyObject = msg_send![info,
        objectForKey: super::util::nsstring("UIImagePickerControllerImageURL")];
    if !image_url.is_null() {
        let path: *mut AnyObject = msg_send![image_url, path];
        let utf8: *const std::ffi::c_char = msg_send![path, UTF8String];
        if !utf8.is_null() {
            return copy_into_sandbox(Path::new(
                &CStr::from_ptr(utf8).to_string_lossy().into_owned(),
            ));
        }
    }
    let image: *mut AnyObject = msg_send![info,
        objectForKey: super::util::nsstring("UIImagePickerControllerOriginalImage")];
    if image.is_null() {
        return Err(anyhow!("Media picker returned no image or video"));
    }
    let data = UIImageJPEGRepresentation(image, 1.0);
    if data.is_null() {
        return Err(anyhow!("Could not encode the selected image"));
    }
    let destination = sandbox_destination("jpg")?;
    let destination_string = destination.to_string_lossy();
    let wrote: Bool = msg_send![data, writeToFile: super::util::nsstring(&destination_string), atomically: Bool::YES];
    if !wrote.as_bool() {
        return Err(anyhow!(
            "Could not copy the selected image into the app sandbox"
        ));
    }
    Ok(destination)
}

fn copy_into_sandbox(source: &Path) -> Result<PathBuf> {
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("mov");
    let destination = sandbox_destination(extension)?;
    fs::copy(source, &destination)
        .map_err(|error| anyhow!("Could not copy selected media into the app sandbox: {error}"))?;
    Ok(destination)
}

fn sandbox_destination(extension: &str) -> Result<PathBuf> {
    let directory = std::env::temp_dir().join("gpui-mobile-media");
    fs::create_dir_all(&directory)
        .map_err(|error| anyhow!("Could not create media import directory: {error}"))?;
    Ok(directory.join(format!("{}.{}", Uuid::new_v4(), extension)))
}
