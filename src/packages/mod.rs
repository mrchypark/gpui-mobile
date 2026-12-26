//! Utility packages for common mobile operations.
//!
//! Non-view, non-core plugins are implemented in [`gpui_plugins`] and
//! re-exported here so existing `gpui_mobile::packages::*` callers remain
//! compatible across iOS, Android, macOS, Windows, and Linux.
//!
//! Core `gpui::Platform` integrations (`clipboard`, `deeplink`,
//! `file_selector`, `notifications`, `secure_storage`, `url_launcher`) and
//! native view-coupled modules (`ar`, `camera`, `image_picker`, `maps`,
//! `video_player`, `webview`) remain owned by `gpui-mobile`.

#[cfg(feature = "package_info")]
pub use gpui_plugins::package_info;

#[cfg(feature = "device_info")]
pub use gpui_plugins::device_info;

#[cfg(feature = "path_provider")]
pub use gpui_plugins::path_provider;

#[cfg(feature = "shared_preferences")]
pub use gpui_plugins::shared_preferences;

#[cfg(feature = "url_launcher")]
pub mod url_launcher;

#[cfg(feature = "vibration")]
pub use gpui_plugins::vibration;

#[cfg(feature = "connectivity")]
pub use gpui_plugins::connectivity;

#[cfg(feature = "network_info")]
pub use gpui_plugins::network_info;

#[cfg(feature = "battery")]
pub use gpui_plugins::battery;

#[cfg(feature = "share")]
pub use gpui_plugins::share;

#[cfg(feature = "sensors")]
pub use gpui_plugins::sensors;

#[cfg(feature = "webview")]
pub mod webview;

#[cfg(feature = "file_selector")]
pub mod file_selector;

#[cfg(feature = "image_picker")]
pub mod image_picker;

#[cfg(feature = "camera")]
pub mod camera;

#[cfg(feature = "permission_handler")]
pub use gpui_plugins::permission_handler;

#[cfg(feature = "notifications")]
pub mod notifications;

#[cfg(feature = "location")]
pub use gpui_plugins::location;

#[cfg(feature = "ble")]
pub use gpui_plugins::ble;

#[cfg(feature = "ar")]
pub mod ar;

#[cfg(feature = "audio")]
pub use gpui_plugins::audio;

#[cfg(feature = "video_player")]
pub mod video_player;

#[cfg(feature = "media_session")]
pub use gpui_plugins::media_session;

#[cfg(feature = "clipboard")]
pub mod clipboard;

#[cfg(feature = "in_app_review")]
pub use gpui_plugins::in_app_review;

#[cfg(feature = "local_auth")]
pub use gpui_plugins::local_auth;

#[cfg(feature = "contacts")]
pub use gpui_plugins::contacts;

#[cfg(feature = "calendar")]
pub use gpui_plugins::calendar;

#[cfg(feature = "maps_launcher")]
pub use gpui_plugins::maps_launcher;

#[cfg(feature = "maps")]
pub mod maps;

#[cfg(feature = "deeplink")]
pub mod deeplink;

#[cfg(feature = "microphone")]
pub use gpui_plugins::microphone;

#[cfg(feature = "secure_storage")]
pub mod secure_storage;

#[cfg(feature = "background")]
pub use gpui_plugins::background;
