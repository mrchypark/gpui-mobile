//! iOS implementation of GPUI's standard file-path prompt.
//!
//! `PathPromptOptions` only carries file/directory, multiple-selection, and
//! prompt data. Its current API has no MIME type or extension allow-list, so
//! the UIKit picker receives the broad public file type from `document_picker`.
//! SDUI callers therefore use this module for the normal `Window::prompt_for_paths`
//! contract instead of the package-level file selector API.

use anyhow::Result;
use futures::channel::oneshot;
use gpui::PathPromptOptions;
use std::{error::Error, fmt, path::PathBuf};

/// The source requested by an HTML-style `capture` attribute.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureSource {
    Camera,
    FrontCamera,
    PhotoLibrary,
}

/// File-selection options that iOS can express before `UIDocumentPicker` is
/// displayed. Each accept entry may be a filename extension (`.pdf`), MIME
/// type (`application/pdf`), wildcard (`image/*`), or UTI identifier.
#[derive(Clone, Debug, Default)]
pub struct FilePickerOptions {
    /// Allowed filename extensions, MIME types, wildcard types, or UTI values.
    pub accept_types: Vec<String>,
    /// Whether UIKit should permit more than one selected document.
    pub multiple: bool,
    /// A requested media source. This requires a dedicated media picker.
    pub capture: Option<CaptureSource>,
}

/// A media-picker condition that the caller can distinguish from cancellation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilePickerError {
    /// The requested camera or photo source is unavailable on this device.
    CaptureSourceUnavailable(CaptureSource),
    /// `UIImagePickerController` cannot select several captured media items.
    MultipleMediaSelectionUnsupported,
    /// The requested types do not contain images or movies.
    MediaTypeUnsupported,
}

impl fmt::Display for FilePickerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CaptureSourceUnavailable(CaptureSource::Camera | CaptureSource::FrontCamera) => {
                formatter.write_str("camera is unavailable on this device or simulator")
            }
            Self::CaptureSourceUnavailable(CaptureSource::PhotoLibrary) => {
                formatter.write_str("photo library is unavailable on this device")
            }
            Self::MultipleMediaSelectionUnsupported => {
                formatter.write_str("UIKit media capture supports one selected item")
            }
            Self::MediaTypeUnsupported => {
                formatter.write_str("the media picker only supports image and video types")
            }
        }
    }
}

impl Error for FilePickerError {}

/// Present the native `UIDocumentPickerViewController` and resolve with the
/// selected sandbox-imported paths, `None` on cancel, or an error.
pub(super) fn prompt(
    options: PathPromptOptions,
) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    super::document_picker::prompt(options)
}

/// Present the native document picker with pre-selection content-type limits.
///
/// Cancellation resolves as `Ok(None)`. A capture request uses the dedicated
/// UIKit media picker; a normal request uses `UIDocumentPickerViewController`.
pub fn pick_files(options: FilePickerOptions) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    if let Some(source) = options.capture {
        return super::media_picker::prompt(source, &options.accept_types, options.multiple);
    }
    let path_options = PathPromptOptions {
        files: true,
        directories: false,
        multiple: options.multiple,
        prompt: None,
    };
    super::document_picker::prompt_with_accept_types(path_options, &options.accept_types)
}
