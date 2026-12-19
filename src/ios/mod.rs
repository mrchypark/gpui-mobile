//! iOS platform implementation for GPUI.
//!
//! iOS uses UIKit instead of AppKit, so the platform implementation differs
//! significantly from macOS despite sharing many underlying technologies:
//! - Grand Central Dispatch (GCD) for threading
//! - CoreText for text rendering
//! - Metal for GPU rendering
//! - CoreFoundation for many utilities

mod accessibility;
pub(crate) mod cg_types;
#[cfg(any(feature = "audio", feature = "video_player"))]
pub(crate) mod cm_types;
mod color_picker;
mod dispatcher;
mod display;
mod document_picker;
mod events;
pub mod ffi;
mod file_picker;
mod media_picker;
mod platform;
pub mod platform_view;
mod text_input;
mod text_system;
pub mod util;
mod window;

pub use color_picker::pick_color;
pub(crate) use dispatcher::*;
pub(crate) use display::*;
pub use file_picker::{pick_files, CaptureSource, FilePickerError, FilePickerOptions};
pub use platform::*;
pub(crate) use text_system::*;
pub(crate) use window::*;
pub use window::{set_status_bar_style, system_preferences};

/// Returns the platform implementation for iOS.
pub fn current_platform(_headless: bool) -> std::rc::Rc<dyn gpui::Platform> {
    std::rc::Rc::new(IosPlatform::new())
}
