//! Native UIKit color picker with an asynchronous GPUI-facing result.

use anyhow::{anyhow, Result};
use core_foundation::string::CFStringRef;
use core_graphics::base::CGFloat;
use futures::channel::oneshot;
use gpui::Rgba;
use objc2::{
    class,
    encode::{Encoding, RefEncode},
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel},
    sel,
};
use std::{cell::RefCell, ffi::c_void, sync::OnceLock};

type PickerResult = Result<Option<Rgba>>;

#[repr(C)]
struct NativeCGColor {
    _opaque: [u8; 0],
}

unsafe impl RefEncode for NativeCGColor {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGColor", &[]));
}

struct PendingPicker {
    sender: oneshot::Sender<PickerResult>,
    // UIKit stores this delegate weakly, so retain it until the picker closes.
    _delegate: Retained<AnyObject>,
    picker: Retained<AnyObject>,
    // This is populated only by a UIKit selection callback, never from `initial`.
    selected: Option<Result<Rgba>>,
}

thread_local! {
    static PENDING: RefCell<Option<PendingPicker>> = const { RefCell::new(None) };
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGColorSpaceSRGB: CFStringRef;
    fn CGColorSpaceCreateWithName(name: CFStringRef) -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGColorCreateCopyByMatchingToColorSpace(
        space: *const c_void,
        intent: u32,
        color: *const c_void,
        options: *const c_void,
    ) -> *mut c_void;
    fn CGColorRelease(color: *mut c_void);
    fn CGColorGetNumberOfComponents(color: *const c_void) -> usize;
    fn CGColorGetComponents(color: *const c_void) -> *const CGFloat;
}

fn delegate_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut builder = ClassBuilder::new(c"GpuiColorPickerDelegate", class!(NSObject)).unwrap();
        if let Some(protocol) = AnyProtocol::get(c"UIColorPickerViewControllerDelegate") {
            builder.add_protocol(protocol);
        }
        unsafe {
            builder.add_method(
                sel!(colorPickerViewController:didSelectColor:continuously:),
                did_select
                    as unsafe extern "C" fn(
                        *mut AnyObject,
                        Sel,
                        *mut AnyObject,
                        *mut AnyObject,
                        Bool,
                    ),
            );
            builder.add_method(
                sel!(colorPickerViewControllerDidFinish:),
                did_finish as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject),
            );
        }
        builder.register()
    })
}

/// Present UIKit's color picker and resolve with the user's changed selection.
///
/// Closing the full-screen picker without a delegate selection callback resolves
/// as `Ok(None)`; the initial value is never returned as a synthetic change.
pub fn pick_color(initial: Rgba) -> oneshot::Receiver<PickerResult> {
    let (sender, receiver) = oneshot::channel();
    if PENDING.with(|pending| pending.borrow().is_some()) {
        let _ = sender.send(Err(anyhow!("A color picker is already open")));
        return receiver;
    }

    match unsafe { create_picker(initial) } {
        Ok((picker, delegate, presenter)) => {
            let picker_ptr = Retained::as_ptr(&picker);
            PENDING.with(|pending| {
                *pending.borrow_mut() = Some(PendingPicker {
                    sender,
                    _delegate: delegate,
                    picker,
                    selected: None,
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

unsafe extern "C" fn did_select(
    _: *mut AnyObject,
    _: Sel,
    controller: *mut AnyObject,
    color: *mut AnyObject,
    _: Bool,
) {
    record_selection(controller, color);
}

unsafe extern "C" fn did_finish(_: *mut AnyObject, _: Sel, controller: *mut AnyObject) {
    complete(controller);
}

fn record_selection(controller: *mut AnyObject, color: *mut AnyObject) {
    let selected = unsafe { color_to_srgb(color) };
    PENDING.with(|pending| {
        let mut pending = pending.borrow_mut();
        if pending
            .as_ref()
            .is_some_and(|picker| Retained::as_ptr(&picker.picker) == controller)
        {
            pending.as_mut().unwrap().selected = Some(selected);
        }
    });
}

fn complete(controller: *mut AnyObject) {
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
        // A full-screen presentation must explicitly close so every completion
        // path releases the retained picker and resolves the receiver.
        unsafe {
            let _: () = msg_send![controller, dismissViewControllerAnimated: Bool::YES,
                completion: std::ptr::null::<AnyObject>()];
        }
        let result = match pending.selected {
            Some(selected) => selected.map(Some),
            None => Ok(None),
        };
        let _ = pending.sender.send(result);
    }
}

unsafe fn create_picker(
    initial: Rgba,
) -> Result<(Retained<AnyObject>, Retained<AnyObject>, *mut AnyObject)> {
    let main_thread: Bool = msg_send![class!(NSThread), isMainThread];
    if !main_thread.as_bool() {
        return Err(anyhow!("Present the iOS color picker on the main thread"));
    }
    let app: *mut AnyObject = msg_send![class!(UIApplication), sharedApplication];
    let window: *mut AnyObject = msg_send![app, keyWindow];
    if window.is_null() {
        return Err(anyhow!("No active iOS window to present a color picker"));
    }
    let mut presenter: *mut AnyObject = msg_send![window, rootViewController];
    if presenter.is_null() {
        return Err(anyhow!("No iOS view controller to present a color picker"));
    }
    loop {
        let presented: *mut AnyObject = msg_send![presenter, presentedViewController];
        if presented.is_null() {
            break;
        }
        presenter = presented;
    }
    let closing: Bool = msg_send![presenter, isBeingDismissed];
    if closing.as_bool() {
        return Err(anyhow!("The iOS color picker presenter is closing"));
    }

    let picker_class = AnyClass::get(c"UIColorPickerViewController")
        .ok_or_else(|| anyhow!("UIColorPickerViewController requires iOS 14 or later"))?;
    let picker: *mut AnyObject = msg_send![picker_class, alloc];
    let picker: *mut AnyObject = msg_send![picker, init];
    let picker =
        Retained::from_raw(picker).ok_or_else(|| anyhow!("Could not create color picker"))?;
    // UIKit's picker content is transparent when presented full screen. Supply
    // its dynamic system background so light-mode labels do not sit on black.
    let view: *mut AnyObject = msg_send![&*picker, view];
    let background: *mut AnyObject = msg_send![class!(UIColor), systemBackgroundColor];
    let _: () = msg_send![view, setBackgroundColor: background];
    let color: *mut AnyObject = msg_send![class!(UIColor), colorWithRed: initial.r as f64,
        green: initial.g as f64, blue: initial.b as f64, alpha: initial.a as f64];
    if color.is_null() {
        return Err(anyhow!("Could not create the initial iOS color"));
    }
    let delegate: *mut AnyObject = msg_send![delegate_class(), new];
    let delegate = Retained::from_raw(delegate)
        .ok_or_else(|| anyhow!("Could not create color picker delegate"))?;
    // Configure the initial state before installing the delegate. It must not
    // become an observable color selection.
    let _: () = msg_send![&*picker, setSelectedColor: color];
    let _: () = msg_send![&*picker, setSupportsAlpha: Bool::YES];
    // UIModalPresentationFullScreen gives UIKit a close affordance and makes
    // `colorPickerViewControllerDidFinish:` the receiver's terminal path.
    let _: () = msg_send![&*picker, setModalPresentationStyle: 0_isize];
    let supports_eyedropper: Bool = msg_send![&*picker,
        respondsToSelector: sel!(setSupportsEyedropper:)];
    if supports_eyedropper.as_bool() {
        let _: () = msg_send![&*picker, setSupportsEyedropper: Bool::YES];
    }
    let _: () = msg_send![&*picker, setDelegate: &*delegate];
    Ok((picker, delegate, presenter))
}

unsafe fn color_to_srgb(color: *mut AnyObject) -> Result<Rgba> {
    if color.is_null() {
        return Err(anyhow!("Color picker returned no color"));
    }
    // objc2 validates the Objective-C return encoding in debug builds. CGColor
    // is an opaque CoreGraphics struct pointer, not a void pointer or object.
    let cg_color: *const NativeCGColor = msg_send![color, CGColor];
    if cg_color.is_null() {
        return Err(anyhow!(
            "Color picker returned a color without CGColor data"
        ));
    }
    let srgb_space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    if srgb_space.is_null() {
        return Err(anyhow!("Could not create the sRGB color space"));
    }
    // kCGRenderingIntentDefault is zero. Matching avoids treating Display P3
    // component values as if they were sRGB before returning GPUI's Rgba.
    let srgb_color =
        CGColorCreateCopyByMatchingToColorSpace(srgb_space, 0, cg_color.cast(), std::ptr::null());
    CGColorSpaceRelease(srgb_space);
    if srgb_color.is_null() {
        return Err(anyhow!("Could not convert the selected color to sRGB"));
    }
    let count = CGColorGetNumberOfComponents(srgb_color);
    let components = CGColorGetComponents(srgb_color);
    let result = if count == 4 && !components.is_null() {
        Ok(Rgba {
            r: *components.add(0) as f32,
            g: *components.add(1) as f32,
            b: *components.add(2) as f32,
            a: *components.add(3) as f32,
        })
    } else {
        Err(anyhow!("The selected sRGB color had invalid components"))
    };
    CGColorRelease(srgb_color);
    result
}
