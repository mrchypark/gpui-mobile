//! Android platform implementation for GPUI.
//!
//! `AndroidPlatform` is the top-level struct that ties together all Android-
//! specific sub-systems and implements the platform-level contract that GPUI
//! expects.  It mirrors the role played by `gpui_linux::LinuxPlatform` /
//! `gpui_linux::HeadlessClient` on the desktop side.
//!
//! ## Architecture
//!
//! ```text
//! AndroidPlatform
//!   ├── AndroidDispatcher  — ALooper foreground queue + Rust thread-pool
//!   ├── AndroidTextSystem  — cosmic-text + swash shaping / rasterisation
//!   ├── WgpuContext        — shared wgpu device + queue (lazily initialised)
//!   ├── WindowList         — live AndroidWindow instances
//!   └── DisplayList        — connected AndroidDisplay instances
//! ```
//!
//! ## Lifecycle
//!
//! 1. `AndroidPlatform::new(headless)` is called from `current_platform()` on
//!    the Android main thread (inside `ANativeActivity_onCreate`).
//! 2. `run(on_finish_launching)` stores the finish-launching callback; it is
//!    invoked as soon as the platform is set up.
//! 3. `APP_CMD_INIT_WINDOW` → `open_window` or `window.init_window()`.
//! 4. `APP_CMD_TERM_WINDOW` → `window.term_window()`.
//! 5. `quit()` sets the shutdown flag; the main loop exits on the next tick.
//!
use anyhow::Result;
use futures::channel::oneshot;
use gpui::{
    Action, AnyWindowHandle, BackgroundExecutor, ClipboardItem, CursorStyle, ForegroundExecutor,
    KeybindingKeystroke, Keymap, Keystroke, Menu, MenuItem, PathPromptOptions, Platform,
    PlatformDisplay, PlatformKeyboardLayout, PlatformKeyboardMapper, PlatformTextSystem,
    PlatformWindow, Task, ThermalState, WindowAppearance, WindowParams,
};
use gpui_wgpu::CosmicTextSystem;
use parking_lot::Mutex;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        Arc,
    },
};

use super::{
    dispatcher::AndroidDispatcher,
    display::{AndroidDisplay, DisplayList},
    window::{AndroidWindow, WindowList},
    AndroidBackend,
};
use gpui_wgpu::GpuContext;

#[path = "platform_clipboard.rs"]
mod platform_clipboard;
use super::platform_credentials;
#[cfg(feature = "notifications")]
#[path = "../platform_notifications.rs"]
mod platform_notifications;

fn java_main_task<T: Send + 'static>(
    executor: BackgroundExecutor,
    work: impl FnOnce(&mut jni::Env) -> std::result::Result<T, String> + Send + 'static,
) -> Task<Result<T>> {
    let (tx, rx) = oneshot::channel();
    let callback = Box::new(move || {
        let result = super::jni::with_env(|env| {
            let result = work(env);
            if result.is_err() {
                let _ = env.exception_clear();
            }
            result
        })
        .map_err(anyhow::Error::msg);
        if let Err(error) = &result {
            log::warn!("Android UI operation failed: {error}");
        }
        let _ = tx.send(result);
    });
    if let Some(app) = super::jni::android_app() {
        app.run_on_java_main_thread(callback);
    } else if !super::jni::run_on_host_java_main_thread(callback) {
        return Task::ready(Err(anyhow::anyhow!(
            "Android Java main thread is unavailable"
        )));
    }
    executor.spawn(async move {
        rx.await
            .map_err(|_| anyhow::anyhow!("Android UI operation was cancelled"))?
    })
}

thread_local! {
    static IDLE_SLEEP: RefCell<(usize, bool)> = const { RefCell::new((0, false)) };
}

fn idle_sleep(env: &mut jni::Env, acquire: bool) -> std::result::Result<(), String> {
    use crate::android::jni::{self as bridge, JniExt};
    use jni::objects::JValue;
    IDLE_SLEEP.with(|state| {
        let mut state = state.borrow_mut();
        if acquire && state.0 > 0 {
            state.0 += 1;
            return Ok(());
        }
        if !acquire {
            if state.0 == 0 {
                return Err("Unbalanced idle sleep guard".into());
            }
            state.0 -= 1;
            if state.0 > 0 || state.1 {
                return Ok(());
            }
        }
        let activity = bridge::activity(env)?;
        let window = env
            .call_method(
                &activity,
                jni::jni_str!("getWindow"),
                jni::jni_sig!("()Landroid/view/Window;"),
                &[],
            )
            .e()?
            .l()
            .e()?;
        if acquire {
            let attributes = env
                .call_method(
                    &window,
                    jni::jni_str!("getAttributes"),
                    jni::jni_sig!("()Landroid/view/WindowManager$LayoutParams;"),
                    &[],
                )
                .e()?
                .l()
                .e()?;
            state.1 = env
                .get_field(&attributes, jni::jni_str!("flags"), jni::jni_sig!("I"))
                .e()?
                .i()
                .e()?
                & 128
                != 0;
            env.call_method(
                &window,
                jni::jni_str!("addFlags"),
                jni::jni_sig!("(I)V"),
                &[JValue::Int(128)],
            )
            .e()?;
            state.0 = 1;
        } else {
            env.call_method(
                &window,
                jni::jni_str!("clearFlags"),
                jni::jni_sig!("(I)V"),
                &[JValue::Int(128)],
            )
            .e()?;
        }
        Ok(())
    })
}

/// Android clipboard (thin wrapper over `ClipboardManager` via JNI).
#[derive(Default)]
pub struct AndroidClipboard;

impl AndroidClipboard {
    pub fn read(&self) -> Option<String> {
        clipboard_access(None).unwrap_or_else(|error| {
            log::warn!("Clipboard read failed: {error}");
            None
        })
    }

    pub fn write(&mut self, text: String) {
        if let Err(error) = clipboard_access(Some(&text)) {
            log::warn!("Clipboard write failed: {error}");
        }
    }

    pub fn clear(&mut self) {
        // Empty text also works before clearPrimaryClip was added in API 28.
        self.write(String::new());
    }
}

fn clipboard_access(write: Option<&str>) -> std::result::Result<Option<String>, String> {
    use crate::android::jni::{self as bridge, JniExt};
    use jni::objects::JValue;
    bridge::with_env(|env| {
        let result = (|| {
            let activity = bridge::activity(env)?;
            let name = env.new_string("clipboard").e()?;
            let manager = env
                .call_method(
                    &activity,
                    jni::jni_str!("getSystemService"),
                    jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                    &[JValue::Object(&name)],
                )
                .e()?
                .l()
                .e()?;
            if manager.is_null() {
                return Err("ClipboardManager unavailable".into());
            }
            if let Some(text) = write {
                let text = env.new_string(text).e()?;
                let clip = env.call_static_method(jni::jni_str!("android/content/ClipData"), jni::jni_str!("newPlainText"),
                    jni::jni_sig!("(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;"),
                    &[JValue::Object(&name), JValue::Object(&text)]).e()?.l().e()?;
                env.call_method(
                    &manager,
                    jni::jni_str!("setPrimaryClip"),
                    jni::jni_sig!("(Landroid/content/ClipData;)V"),
                    &[JValue::Object(&clip)],
                )
                .e()?;
                return Ok(None);
            }
            let clip = env
                .call_method(
                    &manager,
                    jni::jni_str!("getPrimaryClip"),
                    jni::jni_sig!("()Landroid/content/ClipData;"),
                    &[],
                )
                .e()?
                .l()
                .e()?;
            if clip.is_null() {
                return Ok(None);
            }
            let count = env
                .call_method(
                    &clip,
                    jni::jni_str!("getItemCount"),
                    jni::jni_sig!("()I"),
                    &[],
                )
                .e()?
                .i()
                .e()?;
            if count == 0 {
                return Ok(None);
            }
            let item = env
                .call_method(
                    &clip,
                    jni::jni_str!("getItemAt"),
                    jni::jni_sig!("(I)Landroid/content/ClipData$Item;"),
                    &[JValue::Int(0)],
                )
                .e()?
                .l()
                .e()?;
            let text = env
                .call_method(
                    &item,
                    jni::jni_str!("coerceToText"),
                    jni::jni_sig!("(Landroid/content/Context;)Ljava/lang/CharSequence;"),
                    &[JValue::Object(&activity)],
                )
                .e()?
                .l()
                .e()?;
            if text.is_null() {
                return Ok(None);
            }
            let text = env
                .call_method(
                    &text,
                    jni::jni_str!("toString"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .e()?
                .l()
                .e()?;
            Ok(Some(bridge::get_string(env, &text)))
        })();
        if result.is_err() {
            let _ = env.exception_clear();
        }
        result
    })
}

// ── credential store ──────────────────────────────────────────────────────────

/// One encrypted credential per service, protected by Android Keystore.
#[derive(Default)]
pub struct AndroidCredentialStore;

impl AndroidCredentialStore {
    pub fn write(&mut self, service: &str, username: &str, password: &[u8]) -> Result<()> {
        platform_credentials::write(service, username, password)
    }

    pub fn read(&self, service: &str, username: &str) -> Result<Option<Vec<u8>>> {
        Ok(platform_credentials::read(service)?
            .filter(|(account, _)| account == username)
            .map(|(_, password)| password))
    }

    pub fn delete(&mut self, service: &str, username: &str) -> Result<()> {
        platform_credentials::delete_account(service, Some(username))
    }
}

// ── platform state ────────────────────────────────────────────────────────────

struct AndroidPlatformState {
    // ── executors ─────────────────────────────────────────────────────────────
    /// Shared between `background_executor` and `foreground_executor`.
    dispatcher: Arc<AndroidDispatcher>,

    // ── rendering ─────────────────────────────────────────────────────────────
    /// Shared wgpu device + queue.  `None` until the first window is opened.
    gpu_context: GpuContext,

    // ── windows / displays ────────────────────────────────────────────────────
    windows: WindowList,
    displays: DisplayList,

    // ── text ──────────────────────────────────────────────────────────────────
    text_system: Arc<CosmicTextSystem>,

    // ── I/O ───────────────────────────────────────────────────────────────────
    clipboard: AndroidClipboard,
    credentials: AndroidCredentialStore,

    // ── lifecycle callbacks ───────────────────────────────────────────────────
    /// The `on_finish_launching` closure passed to `run()`.
    finish_launching: Option<Box<dyn FnOnce() + Send>>,

    /// Called when the app is about to quit.
    quit_callback: Option<Box<dyn FnMut() -> bool + Send>>,
    sleep_callback: Option<Box<dyn FnMut() + Send>>,
    wake_callback: Option<Box<dyn FnMut() + Send>>,
    thermal_callback: Option<Box<dyn FnMut() + Send>>,
    thermal_status: i32,
    thermal_generation: i64,

    /// Called when the app is re-opened (e.g. tapped in the recents screen
    /// while already running).
    reopen_callback: Option<Box<dyn FnMut() + Send>>,

    /// Called when the OS delivers a list of URLs to open.
    open_urls_callback: Option<Box<dyn FnMut(Vec<String>) + Send>>,

    /// Called when the keyboard layout changes.
    keyboard_layout_callback: Option<Box<dyn FnMut() + Send>>,

    /// Called once when `MainEvent::InitWindow` has successfully created the
    /// native window.  This is where the user should set up their GPUI views.
    /// The callback receives the `Arc<AndroidWindow>` that was just created.
    on_init_window_callback: Option<Box<dyn FnOnce(Arc<AndroidWindow>) + Send>>,

    // ── miscellaneous ─────────────────────────────────────────────────────────
    /// `true` while the app is active (foreground).
    is_active: bool,

    /// Whether the platform is running headless (no real surface).
    headless: bool,

    /// Preferred GPU backend.
    preferred_backend: Option<AndroidBackend>,
}

// SAFETY: `AndroidPlatformState` is only ever accessed while holding the
// `Mutex<AndroidPlatformState>` lock, and all GPU work (including any use of
// `GpuContext = Rc<RefCell<Option<WgpuContext>>>`) happens exclusively on the
// Android main thread.  The `Rc` never escapes to another thread; we just need
// `Send` so that `Arc<AndroidPlatform>` satisfies the `Sync` bound required by
// `static OnceLock<Arc<AndroidPlatform>>`.
unsafe impl Send for AndroidPlatformState {}

// ── AndroidPlatform ───────────────────────────────────────────────────────────

/// The GPUI platform implementation for Android.
///
/// Constructed via `current_platform(headless)` in `mod.rs`.
///
/// ## Thread safety
///
/// `AndroidPlatform` uses `Mutex<AndroidPlatformState>` internally.  The outer
/// shell is wrapped in `Rc` (not `Arc`) by the caller, matching GPUI's
/// expectation that the platform is single-threaded at the Rc level.
pub struct AndroidPlatform {
    state: Mutex<AndroidPlatformState>,
    thermal_registration: Arc<AtomicI64>,
    /// Set to `true` when `quit()` is called; the main loop checks this.
    should_quit: AtomicBool,
}

/// Check whether a TrueType/OpenType font file contains CBDT (Color Bitmap
/// Data Table) tables — the bitmap emoji format that swash can render.
///
/// Returns `false` for COLR-only fonts (v0 or v1), SVG-only fonts, or if the
/// file is too small / malformed to parse the table directory.
fn font_has_cbdt_tables(data: &[u8]) -> bool {
    // Minimum size: 12-byte offset table header.
    if data.len() < 12 {
        return false;
    }
    let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
    // Each table record is 16 bytes, starting at offset 12.
    let table_dir_end = 12 + num_tables * 16;
    if data.len() < table_dir_end {
        return false;
    }
    for i in 0..num_tables {
        let offset = 12 + i * 16;
        if &data[offset..offset + 4] == b"CBDT" {
            return true;
        }
    }
    false
}

/// Script families needed by ISO 639-1 autonyms that Roboto and CJK do not cover.
/// Alternative names cover Android releases that ship a different Noto family.
const ANDROID_SCRIPT_FONT_GROUPS: &[&[&str]] = &[
    &["NotoSansArabic", "NotoNaskhArabic"],
    &["NotoSansArmenian"],
    &["NotoSansBengali"],
    &["NotoSansCanadianAboriginal"],
    &["NotoSansDevanagari"],
    &["NotoSansEthiopic"],
    &["NotoSansGeorgian"],
    &["NotoSansGujarati"],
    &["NotoSansGurmukhi"],
    &["NotoSansKannada"],
    &["NotoSansKhmer", "NotoSansKhmerUI"],
    &["NotoSansLao"],
    &["NotoSansMalayalam"],
    &["NotoSansMyanmar", "NotoSansMyanmarUI"],
    &["NotoSansOriya"],
    &["NotoSansSinhala"],
    &["NotoSansTamil"],
    &["NotoSansTelugu"],
    &["NotoSansThaana"],
    &["NotoSansTibetan", "NotoSerifTibetan"],
    &["NotoSansYi"],
];
/// Earlier directories break otherwise equal ties. Face quality comes first.
const ANDROID_FONT_DIRECTORIES: &[&str] = &["/product/fonts", "/system/fonts"];

/// Rank a candidate by script group, face preference, and family fallback.
/// Maps a font file read-only and keeps the mapping for the life of the process.
///
/// The text system keeps the fonts it is given and reads glyphs out of them on
/// demand. A mapping keeps those bytes off the heap: the pages are clean and
/// file-backed, so the kernel can share them with other processes that map the
/// same file and drop them under memory pressure.
///
/// Only use this for files the app cannot change, such as those in
/// `/system/fonts`: truncating a mapped file makes the next read of it a SIGBUS.
pub fn map_system_font(path: impl AsRef<Path>) -> std::io::Result<&'static [u8]> {
    Ok(leak_mapping(map_font_file(path.as_ref())?))
}

/// The mapping behind [`map_system_font`], still owned, so a caller that does
/// not keep the font can drop it and unmap it.
fn map_font_file(path: &Path) -> std::io::Result<memmap2::Mmap> {
    let file = std::fs::File::open(path)?;
    // SAFETY: the file is a read-only system font, which nothing changes while
    // the process maps it (see `map_system_font`).
    unsafe { memmap2::Mmap::map(&file) }
}

/// Keeps `map` for the life of the process: the `'static` bytes that
/// `PlatformTextSystem::add_fonts` takes without copying.
fn leak_mapping(map: memmap2::Mmap) -> &'static [u8] {
    let map: &'static memmap2::Mmap = Box::leak(Box::new(map));
    map
}

fn script_font_rank(file_name: &str) -> Option<(usize, usize, u8)> {
    let (stem, extension) = file_name.rsplit_once('.')?;
    if !matches!(
        extension.to_ascii_lowercase().as_str(),
        "ttf" | "otf" | "ttc"
    ) {
        return None;
    }

    for (group_index, families) in ANDROID_SCRIPT_FONT_GROUPS.iter().enumerate() {
        for (family_index, family) in families.iter().enumerate() {
            let Some(suffix) = stem.strip_prefix(family) else {
                continue;
            };
            if let Some(face_rank) = script_face_rank(suffix) {
                return Some((group_index, family_index, face_rank));
            }
        }
    }
    None
}

fn script_face_rank(suffix: &str) -> Option<u8> {
    if suffix.is_empty() {
        return Some(0);
    }
    if suffix.starts_with('[') {
        let axes = suffix.strip_prefix('[')?.strip_suffix(']')?;
        let valid = !axes.is_empty()
            && axes.split(',').all(|axis| {
                axis.len() == 4 && axis.bytes().all(|byte| byte.is_ascii_alphanumeric())
            });
        return valid.then_some(1);
    }

    let descriptor = suffix
        .strip_prefix('-')
        .or_else(|| suffix.strip_prefix('_'))?;
    match descriptor {
        "Regular" => Some(0),
        "VF" => Some(1),
        "Medium" => Some(2),
        _ if descriptor
            .split(|character| character == '-' || character == '_')
            .all(is_static_face_word) =>
        {
            Some(3)
        }
        _ => None,
    }
}

fn is_static_face_word(word: &str) -> bool {
    matches!(
        word,
        "Bold"
            | "Italic"
            | "BoldItalic"
            | "Light"
            | "ExtraLight"
            | "SemiBold"
            | "ExtraBold"
            | "Black"
            | "Thin"
            | "Oblique"
            | "Condensed"
            | "SemiCondensed"
            | "ExtraCondensed"
            | "SemiExpanded"
            | "Expanded"
            | "ExtraExpanded"
    )
}

/// Pick one font face for each script family. Android uses several file naming
/// conventions across releases, and some devices omit individual families.
fn select_script_fallback_fonts(
    entries: impl IntoIterator<Item = (String, u8, PathBuf)>,
) -> Vec<PathBuf> {
    let mut selected: Vec<Option<(u8, usize, u8, String, PathBuf)>> =
        vec![None; ANDROID_SCRIPT_FONT_GROUPS.len()];

    for (name, directory_priority, path) in entries {
        let Some((group, family, face_rank)) = script_font_rank(&name) else {
            continue;
        };
        let replace = match &selected[group] {
            None => true,
            Some((best_priority, best_family, best_face, best_name, _)) => {
                (face_rank, family, directory_priority, name.as_str())
                    < (*best_face, *best_family, *best_priority, best_name.as_str())
            }
        };
        if replace {
            selected[group] = Some((directory_priority, family, face_rank, name, path));
        }
    }

    selected
        .into_iter()
        .flatten()
        .map(|(_, _, _, _, path)| path)
        .collect()
}

fn script_font_entries(directory: &Path, directory_priority: u8) -> Vec<(String, u8, PathBuf)> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            log::debug!(
                "could not scan {} for script fonts: {error}",
                directory.display()
            );
            return Vec::new();
        }
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            Some((name, directory_priority, entry.path()))
        })
        .collect()
}

fn android_script_font_paths() -> Vec<PathBuf> {
    select_script_fallback_fonts(ANDROID_FONT_DIRECTORIES.iter().enumerate().flat_map(
        |(priority, directory)| script_font_entries(Path::new(directory), priority as u8),
    ))
}

/// Load a file from the Android APK assets directory via the NDK
/// `AAssetManager`.
///
/// `path` is relative to the `assets/` directory in the APK (e.g.
/// `"fonts/NotoColorEmoji.ttf"`).
fn load_asset_bytes(app: &android_activity::AndroidApp, path: &str) -> anyhow::Result<Vec<u8>> {
    use std::ffi::CString;

    let asset_manager = app.asset_manager();
    let c_path = CString::new(path)?;

    // Open the asset.  `AssetManager::open` returns `Option<Asset>`.
    let mut asset = asset_manager
        .open(&c_path)
        .ok_or_else(|| anyhow::anyhow!("asset not found: {path}"))?;

    // `Asset::buffer` returns `io::Result<&[u8]>` — the entire file mapped
    // into memory.
    let bytes = asset
        .buffer()
        .map_err(|e| anyhow::anyhow!("failed to read asset buffer for {path}: {e}"))?;

    Ok(bytes.to_vec())
}

impl AndroidPlatform {
    // ── constructors ─────────────────────────────────────────────────────────

    /// Create a new `AndroidPlatform`.
    ///
    /// `headless` — when `true`, no real `ANativeWindow` / wgpu surface is
    /// created.  Useful for off-screen rendering and unit tests.
    ///
    /// # Panics
    ///
    /// Panics if called from a thread that is not the Android main thread
    /// (i.e. `ALooper_forThread()` returns null) — unless `headless` is `true`.
    pub fn new(headless: bool) -> Self {
        crate::android::init_logger();

        // Build a dispatcher appropriate for the current context.
        let dispatcher = if headless {
            // In headless mode we create a minimal dispatcher without a real
            // ALooper.  Background tasks still work; foreground dispatch is
            // handled by `flush_main_thread_tasks`.
            AndroidDispatcher::new_headless()
        } else {
            AndroidDispatcher::new()
        };

        let text_system = Arc::new(CosmicTextSystem::new("Roboto"));

        // Load Android system fonts so GPUI's fallback chain can resolve.
        // GPUI tries ".SystemUIFont" → ".ZedMono" → … → "Noto Sans" → "DejaVu Sans" → "Arial".
        // Android ships Roboto and DroidSans in /system/fonts/.  We load them
        // explicitly because cosmic-text's fontdb may not scan Android paths.
        {
            let mut font_paths: Vec<PathBuf> = [
                // Core UI fonts
                "/system/fonts/Roboto-Regular.ttf",
                "/system/fonts/Roboto-Bold.ttf",
                "/system/fonts/Roboto-Italic.ttf",
                "/system/fonts/Roboto-BoldItalic.ttf",
                "/system/fonts/Roboto-Medium.ttf",
                "/system/fonts/Roboto-Light.ttf",
                "/system/fonts/Roboto-Thin.ttf",
                "/system/fonts/RobotoFlex-Regular.ttf",
                // Monospace
                "/system/fonts/DroidSans.ttf",
                "/system/fonts/DroidSans-Bold.ttf",
                "/system/fonts/DroidSansMono.ttf",
                "/system/fonts/RobotoMono-Regular.ttf",
                // Noto Sans (wide Unicode coverage)
                "/system/fonts/NotoSans-Regular.ttf",
                "/system/fonts/NotoSans-Bold.ttf",
                "/system/fonts/NotoSans-Italic.ttf",
                "/system/fonts/NotoSans-BoldItalic.ttf",
                "/system/fonts/NotoSansCJK-Regular.ttc",
                "/system/fonts/NotoSansHebrew-Regular.ttf",
                "/system/fonts/NotoSansThai-Regular.ttf",
                // Emoji fonts — loaded so glyphs like 🦀 ✅ ❤️ render.
                // NOTE: On Android 13+ (API 33+) the system NotoColorEmoji.ttf
                // uses COLR v1 color outlines which swash cannot render.  We
                // detect this below and load a bundled CBDT-based fallback
                // instead.  The flag font is still useful regardless.
                "/system/fonts/NotoColorEmojiFlags.ttf",
                // Serif (fallback)
                "/system/fonts/NotoSerif-Regular.ttf",
                "/system/fonts/NotoSerif-Bold.ttf",
            ]
            .into_iter()
            .map(PathBuf::from)
            .collect();
            font_paths.extend(android_script_font_paths());

            let mut font_data: Vec<std::borrow::Cow<'static, [u8]>> = Vec::new();
            let mut seen = HashSet::new();
            for path in font_paths {
                if !seen.insert(path.clone()) {
                    continue;
                }
                // Mapped, not read: the text system takes the borrowed bytes
                // as they are, so the font is not copied onto the heap.
                match map_system_font(&path) {
                    Ok(bytes) => {
                        log::info!(
                            "mapped system font: {} ({} bytes)",
                            path.display(),
                            bytes.len()
                        );
                        font_data.push(std::borrow::Cow::Borrowed(bytes));
                    }
                    Err(e) => {
                        log::debug!("skipping system font {}: {e}", path.display());
                    }
                }
            }

            // ── Emoji font: prefer CBDT (bitmap) over COLR v1 ───────────
            //
            // swash can render CBDT/CBLC bitmap emoji and COLR v0 colour
            // outlines, but NOT COLR v1 (used by Android 13+ / API 33+).
            // If the system font lacks CBDT tables we load a bundled
            // CBDT-based NotoColorEmoji from the APK assets instead.
            let system_emoji_path = "/system/fonts/NotoColorEmoji.ttf";
            let mut emoji_loaded = false;

            if let Ok(system_emoji_map) = map_font_file(Path::new(system_emoji_path)) {
                if font_has_cbdt_tables(&system_emoji_map) {
                    log::info!(
                        "system emoji font has CBDT tables — using it ({} bytes)",
                        system_emoji_map.len()
                    );
                    font_data.push(std::borrow::Cow::Borrowed(leak_mapping(system_emoji_map)));
                    emoji_loaded = true;
                } else {
                    log::info!(
                        "system emoji font is COLR v1 (no CBDT) — will try bundled fallback"
                    );
                }
            }

            if !emoji_loaded {
                // Try loading the bundled CBDT NotoColorEmoji from APK assets.
                if let Some(app) = crate::android::jni::android_app() {
                    match load_asset_bytes(&app, "fonts/NotoColorEmoji.ttf") {
                        Ok(bytes) if font_has_cbdt_tables(&bytes) => {
                            log::info!(
                                "loaded bundled CBDT emoji font from assets ({} bytes)",
                                bytes.len()
                            );
                            font_data.push(std::borrow::Cow::Owned(bytes));
                            emoji_loaded = true;
                        }
                        Ok(_) => log::warn!("bundled emoji font has no CBDT table"),
                        Err(e) => {
                            log::warn!("failed to load bundled emoji font from assets: {e:#}");
                        }
                    }
                } else {
                    log::debug!("no AndroidApp available — cannot load bundled emoji font");
                }
            }

            if !emoji_loaded {
                log::warn!("no compatible emoji font loaded — emoji glyphs may not render");
            }

            if !font_data.is_empty() {
                if let Err(e) = text_system.add_fonts(font_data) {
                    log::warn!("failed to add system fonts: {e:#}");
                }
            } else {
                log::warn!("no system fonts found in /system/fonts/");
            }
        }

        let displays = if headless {
            // Provide a synthetic 1080×1920 display for headless builds.
            DisplayList::single(AndroidDisplay::headless(1080, 1920))
        } else {
            // Real display geometry is filled in when the first
            // `APP_CMD_INIT_WINDOW` arrives.
            DisplayList::single(AndroidDisplay::headless(0, 0))
        };

        log::info!("AndroidPlatform::new — headless={headless}");

        Self {
            thermal_registration: Arc::new(AtomicI64::new(0)),
            state: Mutex::new(AndroidPlatformState {
                dispatcher,
                gpu_context: Rc::new(RefCell::new(None)),
                windows: WindowList::default(),
                displays,
                text_system,
                clipboard: AndroidClipboard::default(),
                credentials: AndroidCredentialStore::default(),
                finish_launching: None,
                quit_callback: None,
                sleep_callback: None,
                wake_callback: None,
                thermal_callback: None,
                thermal_status: -1,
                thermal_generation: 0,
                reopen_callback: None,
                open_urls_callback: None,
                keyboard_layout_callback: None,
                on_init_window_callback: None,
                is_active: false,
                headless,
                preferred_backend: None,
            }),
            should_quit: AtomicBool::new(false),
        }
    }

    // ── executor access ───────────────────────────────────────────────────────

    /// Returns the background-task executor (Rust thread-pool).
    pub fn background_executor(&self) -> Arc<AndroidDispatcher> {
        self.state.lock().dispatcher.clone()
    }

    /// Returns the foreground-task executor (ALooper main-thread queue).
    pub fn foreground_executor(&self) -> Arc<AndroidDispatcher> {
        self.state.lock().dispatcher.clone()
    }

    // ── text system ───────────────────────────────────────────────────────────

    /// Returns the text system.
    pub fn text_system(&self) -> Arc<CosmicTextSystem> {
        self.state.lock().text_system.clone()
    }

    // ── lifecycle ─────────────────────────────────────────────────────────────

    /// Store the `on_finish_launching` callback and invoke it immediately.
    ///
    /// Register a callback to be invoked when `MainEvent::InitWindow` has
    /// successfully created the native window.  The callback receives the
    /// newly created `Arc<AndroidWindow>`.
    ///
    /// This is the primary mechanism for deferred window setup on Android:
    /// instead of calling `cx.open_window(...)` directly (which is not
    /// supported), the application registers its view setup here.
    pub fn set_on_init_window<F>(&self, callback: F)
    where
        F: FnOnce(Arc<AndroidWindow>) + Send + 'static,
    {
        self.state.lock().on_init_window_callback = Some(Box::new(callback));
    }

    /// Take the `on_init_window` callback (if any).
    ///
    /// Called internally by `handle_main_event` after the window is created.
    pub fn take_on_init_window_callback(
        &self,
    ) -> Option<Box<dyn FnOnce(Arc<AndroidWindow>) + Send>> {
        self.state.lock().on_init_window_callback.take()
    }

    /// Store the finish-launching callback and drive the event loop.
    ///
    /// On Android, `Platform::run` **blocks** until the app quits — matching
    /// the semantics of macOS / Linux.  This keeps the `Application` (and its
    /// internal `Rc<RefCell<AppContext>>`) alive on the caller's stack for the
    /// entire lifetime of the event loop.
    ///
    /// The stored callback is invoked once the native window is ready (i.e.
    /// after `MainEvent::InitWindow` has been processed and an
    /// `AndroidWindow` exists).  At that point `cx.open_window(...)` will
    /// find the existing primary window.
    pub fn run(&self, on_finish_launching: Box<dyn FnOnce() + Send + 'static>) {
        {
            let mut state = self.state.lock();
            state.finish_launching = Some(on_finish_launching);
        }
        log::info!("AndroidPlatform::run — callback stored, entering event loop");

        // Drive the event loop.  This blocks until quit() is called or
        // the activity is destroyed.  The finish_launching callback will
        // be invoked from inside the event loop when the window is ready.
        if let Some(app) = super::jni::android_app() {
            super::jni::run_event_loop(&app);
        } else {
            // Headless / test mode — just invoke the callback immediately.
            let cb = self.state.lock().finish_launching.take();
            if let Some(cb) = cb {
                cb();
            }
        }

        log::info!("AndroidPlatform::run — event loop exited");
    }

    /// Take the stored `on_finish_launching` callback, if any.
    ///
    /// Called by `run_event_loop` when the native window is ready so that
    /// the GPUI `Application` context can open its first window.
    pub fn take_finish_launching_callback(&self) -> Option<Box<dyn FnOnce() + Send>> {
        self.state.lock().finish_launching.take()
    }

    /// Request a graceful quit.
    ///
    /// Sets the `should_quit` flag; the main loop will exit on the next tick.
    /// Invokes the registered quit callback before returning.
    pub fn quit(&self) {
        log::info!("AndroidPlatform::quit");
        let callback = self.state.lock().quit_callback.take();
        let mut allow_quit = true;
        if let Some(mut callback) = callback {
            allow_quit = callback();
            self.state.lock().quit_callback.get_or_insert(callback);
        }
        if allow_quit {
            self.should_quit.store(true, Ordering::SeqCst);
        }
    }

    /// Returns `true` if `quit()` has been called.
    pub fn should_quit(&self) -> bool {
        self.should_quit.load(Ordering::Relaxed)
    }

    /// Called by the app delegate when the app moves to the foreground.
    pub fn did_become_active(&self) {
        log::debug!("AndroidPlatform::did_become_active");
        self.state.lock().is_active = true;
        #[cfg(feature = "notifications")]
        platform_notifications::poll();
    }

    /// Called by the app delegate when the app moves to the background.
    pub fn did_enter_background(&self) {
        log::debug!("AndroidPlatform::did_enter_background");
        self.state.lock().is_active = false;
    }

    /// Deliver URLs from an implicit or explicit intent.
    pub fn deliver_open_urls(&self, urls: Vec<String>) {
        log::debug!("AndroidPlatform: delivering {} URL(s)", urls.len());
        let callback = self.state.lock().open_urls_callback.take();
        if let Some(mut cb) = callback {
            cb(urls);
            self.state.lock().open_urls_callback.get_or_insert(cb);
        }
    }

    /// Notify the platform that the keyboard layout has changed.
    pub fn notify_keyboard_layout_change(&self) {
        let callback = self.state.lock().keyboard_layout_callback.take();
        if let Some(mut cb) = callback {
            cb();
            self.state.lock().keyboard_layout_callback.get_or_insert(cb);
        }
    }

    /// Deliver a "reopen" event (app tapped in recents while already running).
    pub fn deliver_reopen(&self) {
        let callback = self.state.lock().reopen_callback.take();
        if let Some(mut cb) = callback {
            cb();
            self.state.lock().reopen_callback.get_or_insert(cb);
        }
    }

    // ── window management ─────────────────────────────────────────────────────

    pub(crate) fn initialize_gpu_context(
        &self,
        native_window: &ndk::native_window::NativeWindow,
    ) -> Result<()> {
        let state = self.state.lock();
        if let Some(backend) = state.preferred_backend {
            AndroidWindow::initialize_gpu_context(native_window, &state.gpu_context, backend)?;
        }
        Ok(())
    }

    /// Open a new window backed by `native_window`.
    pub fn open_window(
        &self,
        native_window: ndk::native_window::NativeWindow,
        scale_factor: f32,
        transparent: bool,
    ) -> Result<Arc<AndroidWindow>> {
        let mut state = self.state.lock();
        if let Some(backend) = state.preferred_backend {
            AndroidWindow::initialize_gpu_context(&native_window, &state.gpu_context, backend)?;
        }
        let window = AndroidWindow::new(
            native_window,
            Rc::clone(&state.gpu_context),
            scale_factor,
            transparent,
        )?;
        state.windows.push(Arc::clone(&window));
        log::info!(
            "AndroidPlatform::open_window — id={:#x} scale={:.1}",
            window.id(),
            scale_factor
        );
        Ok(window)
    }

    /// Remove and return the window identified by `id`.
    pub fn close_window(&self, id: u64) -> Option<Arc<AndroidWindow>> {
        self.state.lock().windows.remove(id)
    }

    /// Returns the primary (first) window, if any.
    pub fn primary_window(&self) -> Option<Arc<AndroidWindow>> {
        self.state.lock().windows.primary().cloned()
    }

    /// Returns the number of live windows.
    pub fn window_count(&self) -> usize {
        self.state.lock().windows.len()
    }

    /// Get a clone of the shared GPU context handle.
    pub fn gpu_context(&self) -> GpuContext {
        Rc::clone(&self.state.lock().gpu_context)
    }

    // ── display management ────────────────────────────────────────────────────

    /// Returns all connected displays.
    pub fn displays(&self) -> Vec<AndroidDisplay> {
        self.state.lock().displays.all().to_vec()
    }

    /// Returns the primary display.
    pub fn primary_display(&self) -> Option<AndroidDisplay> {
        self.state.lock().displays.primary().cloned()
    }

    /// Update the primary display from a new `NativeWindow`.
    ///
    /// Called when `APP_CMD_INIT_WINDOW` delivers a new surface.
    pub fn update_primary_display(
        &self,
        native_window: &ndk::native_window::NativeWindow,
        asset_manager: &ndk::asset::AssetManager,
    ) {
        let display = AndroidDisplay::from_activity(native_window, asset_manager);
        let mut state = self.state.lock();
        state.displays = DisplayList::single(display);
    }

    /// Update the primary display from the scale supplied by a host `SurfaceView`.
    pub fn update_primary_display_from_scale(
        &self,
        native_window: &ndk::native_window::NativeWindow,
        scale_factor: f32,
    ) {
        let display = AndroidDisplay::from_scale_factor(native_window, scale_factor);
        let mut state = self.state.lock();
        state.displays = DisplayList::single(display);
    }

    // ── clipboard ─────────────────────────────────────────────────────────────

    /// Write `text` to the clipboard.
    pub fn write_to_clipboard(&self, text: String) {
        self.state.lock().clipboard.write(text);
    }

    /// Read the current clipboard contents.
    pub fn read_from_clipboard(&self) -> Option<String> {
        self.state.lock().clipboard.read()
    }

    // ── credential store ──────────────────────────────────────────────────────

    /// Store credentials in the Android Keystore.
    pub fn write_credentials(&self, service: &str, username: &str, password: &[u8]) -> Result<()> {
        self.state
            .lock()
            .credentials
            .write(service, username, password)
    }

    /// Read credentials from the Android Keystore.
    pub fn read_credentials(&self, service: &str, username: &str) -> Result<Option<Vec<u8>>> {
        self.state.lock().credentials.read(service, username)
    }

    /// Delete credentials from the Android Keystore.
    pub fn delete_credentials(&self, service: &str, username: &str) -> Result<()> {
        self.state.lock().credentials.delete(service, username)
    }

    // ── misc platform queries ─────────────────────────────────────────────────

    /// Whether the platform is running in headless mode.
    pub fn is_headless(&self) -> bool {
        self.state.lock().headless
    }

    /// Whether the app is currently in the foreground.
    pub fn is_active(&self) -> bool {
        self.state.lock().is_active
    }

    /// Whether scrollbars should auto-hide.
    ///
    /// Android always hides scrollbars after a short delay.
    pub fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    /// The path to the current executable / APK.
    ///
    /// Returns the installed APK path reported by the Activity.
    pub fn app_path(&self) -> Result<PathBuf> {
        use crate::android::jni::{self as bridge, JniExt};
        bridge::with_env(|env| {
            let activity = bridge::activity(env)?;
            let path = env
                .call_method(
                    &activity,
                    jni::jni_str!("getPackageCodePath"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .e()?
                .l()
                .e()?;
            let path = bridge::get_string(env, &path);
            if path.is_empty() {
                return Err("APK path unavailable".into());
            }
            Ok(PathBuf::from(path))
        })
        .map_err(anyhow::Error::msg)
    }

    /// Android apps do not have auxiliary executables.
    pub fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        anyhow::bail!("auxiliary executables are not supported on Android")
    }

    /// Android apps cannot select mixed files/dirs via the system file picker.
    pub fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    /// Returns the current keyboard layout identifier.
    ///
    /// On Android this queries the `InputMethodManager` via JNI to get the
    /// current input method's locale/subtype tag (e.g. `"en-US"`).
    /// Falls back to `"en-US"` if the JNI call fails.
    pub fn keyboard_layout_id(&self) -> String {
        self.query_keyboard_layout_id_via_jni()
            .unwrap_or_else(|| "en-US".to_string())
    }

    /// Query the keyboard layout ID from `InputMethodManager` via JNI.
    ///
    /// Calls:
    /// ```java
    /// Context ctx = activity;
    /// InputMethodManager imm = (InputMethodManager) ctx.getSystemService(Context.INPUT_METHOD_SERVICE);
    /// InputMethodSubtype subtype = imm.getCurrentInputMethodSubtype();
    /// if (subtype != null) return subtype.getLocale(); // e.g. "en_US"
    /// ```
    ///
    /// Returns `None` if the JNI environment is unavailable or the call fails.
    fn query_keyboard_layout_id_via_jni(&self) -> Option<String> {
        use crate::android::jni::{self as jni_helpers, get_string};
        use jni::objects::JValue;

        jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;

            // activity.getSystemService("input_method")
            let service_name = env.new_string("input_method").map_err(|e| e.to_string())?;
            let imm = env
                .call_method(
                    &activity,
                    jni::jni_str!("getSystemService"),
                    jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                    &[JValue::Object(&service_name)],
                )
                .and_then(|v| v.l())
                .map_err(|e| e.to_string())?;
            if imm.is_null() {
                return Ok(None);
            }

            // imm.getCurrentInputMethodSubtype()
            let subtype = env
                .call_method(
                    &imm,
                    jni::jni_str!("getCurrentInputMethodSubtype"),
                    jni::jni_sig!("()Landroid/view/inputmethod/InputMethodSubtype;"),
                    &[],
                )
                .and_then(|v| v.l())
                .map_err(|e| e.to_string())?;
            if subtype.is_null() {
                return Ok(None);
            }

            // subtype.getLocale()
            let locale_obj = env
                .call_method(
                    &subtype,
                    jni::jni_str!("getLocale"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .and_then(|v| v.l())
                .map_err(|e| e.to_string())?;

            let result = get_string(env, &locale_obj).replace('_', "-");
            if result.is_empty() {
                Ok(None)
            } else {
                log::debug!("keyboard_layout_id via JNI: {}", result);
                Ok(Some(result))
            }
        })
        .ok()
        .flatten()
    }

    /// Register API29+ native events; delivery is on the native owner, not Java main.
    fn register_thermal_listener(&self, callback: Box<dyn FnMut()>) {
        let generation = super::jni::begin_thermal_listener();
        assert!(generation > 0, "Thermal generation exhausted");
        self.thermal_registration
            .store(generation, Ordering::Release);
        let registration = self.thermal_registration.clone();
        let send_callback: Box<dyn FnMut() + Send> =
            unsafe { std::mem::transmute::<Box<dyn FnMut()>, Box<dyn FnMut() + Send>>(callback) };
        {
            let mut state = self.state.lock();
            state.thermal_callback = Some(send_callback);
            state.thermal_status = -1;
            state.thermal_generation = generation;
        }
        java_main_task(<Self as Platform>::background_executor(self), move |env| {
            if registration.load(Ordering::Acquire) != generation {
                return Ok(());
            }
            use crate::android::jni::{self as bridge, JniExt};
            use jni::objects::JValue;
            let activity = bridge::activity(env)?;
            let class = bridge::find_app_class(env, "dev.gpui.mobile.GpuiThermal")?;
            let started = env
                .call_static_method(
                    &class,
                    jni::jni_str!("register"),
                    jni::jni_sig!("(Landroid/app/Activity;J)Z"),
                    &[JValue::Object(&activity), JValue::Long(generation)],
                )
                .e()?
                .z()
                .e()?;
            if !started {
                bridge::end_thermal_listener(generation);
                log::debug!(
                    "Thermal listener unavailable (API<29, stale registration, or inactive host)"
                );
            }
            Ok(())
        })
        .detach();
    }

    /// Volta's JNI queue calls this on the native owner after releasing queue locks.
    pub(crate) fn deliver_thermal_status(&self, generation: i64, status: i32) {
        let mut callback = {
            let mut state = self.state.lock();
            if generation != state.thermal_generation
                || generation <= 0
                || !(0..=6).contains(&status)
                || state.thermal_status == status
            {
                return;
            }
            state.thermal_status = status;
            state.thermal_callback.take()
        };
        if let Some(callback) = callback.as_mut() {
            callback();
        }
        let mut state = self.state.lock();
        if state.thermal_generation == generation && state.thermal_callback.is_none() {
            state.thermal_callback = callback;
        }
    }

    /// Native-owner teardown; Java host also calls GpuiThermal.unregister(Activity).
    pub(crate) fn on_thermal_host_destroyed(&self) {
        let generation = self.thermal_registration.swap(0, Ordering::AcqRel);
        super::jni::end_thermal_listener(generation);
        let callback = {
            let mut state = self.state.lock();
            state.thermal_generation = 0;
            state.thermal_status = -1;
            state.thermal_callback.take()
        };
        drop(callback);
    }

    /// Query the current thermal status via JNI.
    ///
    /// Calls `PowerManager.getCurrentThermalStatus()` (API 29+).
    /// Returns the raw int status:
    /// - 0 = THERMAL_STATUS_NONE
    /// - 1 = THERMAL_STATUS_LIGHT
    /// - 2 = THERMAL_STATUS_MODERATE
    /// - 3 = THERMAL_STATUS_SEVERE
    /// - 4 = THERMAL_STATUS_CRITICAL
    /// - 5 = THERMAL_STATUS_EMERGENCY
    /// - 6 = THERMAL_STATUS_SHUTDOWN
    ///
    /// Returns -1 on failure (JNI unavailable, API < 29, etc.).
    fn query_thermal_status_via_jni(&self) -> i32 {
        use crate::android::jni::{self as bridge, JniExt};
        use jni::objects::JValue;
        bridge::with_env(|env| {
            let result = (|| {
                let activity = bridge::activity(env)?;
                let class = bridge::find_app_class(env, "dev.gpui.mobile.GpuiThermal")?;
                env.call_static_method(
                    &class,
                    jni::jni_str!("currentStatus"),
                    jni::jni_sig!("(Landroid/app/Activity;)I"),
                    &[JValue::Object(&activity)],
                )
                .e()?
                .i()
                .e()
            })();
            if result.is_err() {
                let _ = env.exception_clear();
            }
            result
        })
        .unwrap_or(-1)
    }
    /// Preferred wgpu backend.
    pub fn preferred_backend(&self) -> AndroidBackend {
        self.state
            .lock()
            .preferred_backend
            .unwrap_or(AndroidBackend::Vulkan)
    }

    /// Override the wgpu backend before the first window initializes the GPU.
    pub fn set_preferred_backend(&self, backend: AndroidBackend) {
        let mut state = self.state.lock();
        if state.gpu_context.borrow().is_some() {
            log::warn!("GPU backend cannot be changed after initialization");
            return;
        }
        state.preferred_backend = Some(backend);
    }

    // ── callback registration ─────────────────────────────────────────────────

    /// Register a callback invoked when the app is about to quit.
    pub fn on_quit<F>(&self, mut cb: F)
    where
        F: FnMut() + Send + 'static,
    {
        self.state.lock().quit_callback = Some(Box::new(move || {
            cb();
            true
        }));
    }

    /// Register a callback invoked when the app is re-opened.
    pub fn on_reopen<F>(&self, cb: F)
    where
        F: FnMut() + Send + 'static,
    {
        self.state.lock().reopen_callback = Some(Box::new(cb));
    }

    /// Register a callback invoked when the OS delivers URLs to open.
    pub fn on_open_urls<F>(&self, cb: F)
    where
        F: FnMut(Vec<String>) + Send + 'static,
    {
        self.state.lock().open_urls_callback = Some(Box::new(cb));
    }

    /// Register a callback invoked when the keyboard layout changes.
    pub fn on_keyboard_layout_change<F>(&self, cb: F)
    where
        F: FnMut() + Send + 'static,
    {
        self.state.lock().keyboard_layout_callback = Some(Box::new(cb));
    }

    // ── dispatcher tick ───────────────────────────────────────────────────────

    /// Advance the platform's dispatcher by one tick.
    ///
    /// Thermal changes arrive through the JNI event queue, independently of ticks.
    pub fn tick(&self) {
        let dispatcher = self.state.lock().dispatcher.clone();
        dispatcher.tick();
    }

    /// Delayed tasks are released by the dispatcher timer thread.
    pub fn next_delayed_due(&self) -> Option<std::time::Instant> {
        self.state.lock().dispatcher.next_delayed_due()
    }

    /// The event loop must not block while foreground tasks are queued.
    pub(crate) fn has_main_thread_tasks(&self) -> bool {
        self.state.lock().dispatcher.has_main_thread_tasks()
    }

    /// Drain all pending main-thread tasks synchronously.
    ///
    /// Useful in headless tests where there is no real ALooper.
    pub fn flush_main_thread_tasks(&self) {
        let dispatcher = self.state.lock().dispatcher.clone();
        dispatcher.flush_main_thread_tasks();
    }
}

// ── impl Platform ─────────────────────────────────────────────────────────────
//
// Implementation of the GPUI `Platform` trait for Android.
//
// Methods that have a meaningful Android implementation are wired to the
// existing `AndroidPlatform` helpers.  Desktop-only methods (menus, dock,
// file pickers, etc.) are no-ops or return sensible defaults.

impl Platform for AndroidPlatform {
    fn platform_info(&self) -> gpui::PlatformInfo {
        gpui::PlatformInfo {
            os: gpui::OperatingSystem::Android,
            target: gpui::PlatformTarget::Native,
        }
    }

    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(gpui::AppLifecyclePhase)>) {
        crate::mobile_events::set_app_lifecycle_handler(callback);
    }

    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        crate::mobile_events::set_memory_warning_handler(callback);
    }

    fn on_system_sleep(&self, callback: Box<dyn FnMut()>) {
        log::debug!("NativeActivity has no system-power sleep notification; app pause is separate");
        // As with the other Platform callbacks, invocation stays on the native event thread.
        self.state.lock().sleep_callback = Some(unsafe {
            std::mem::transmute::<Box<dyn FnMut()>, Box<dyn FnMut() + Send>>(callback)
        });
    }

    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        log::debug!("NativeActivity has no system-power wake notification; app resume is separate");
        self.state.lock().wake_callback = Some(unsafe {
            std::mem::transmute::<Box<dyn FnMut()>, Box<dyn FnMut() + Send>>(callback)
        });
    }

    fn is_cursor_visible(&self) -> bool {
        true
    }

    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<gpui::ActivityGuard>> {
        java_main_task(<Self as Platform>::background_executor(self), move |env| {
            idle_sleep(env, true)?;
            Ok(gpui::ActivityGuard::new(move || {
                let restore = Box::new(|| {
                    if let Err(error) = super::jni::with_env(|env| {
                        let result = idle_sleep(env, false);
                        if result.is_err() {
                            let _ = env.exception_clear();
                        }
                        result
                    }) {
                        log::warn!("Could not restore idle sleep: {error}");
                    }
                });
                if let Some(app) = super::jni::android_app() {
                    app.run_on_java_main_thread(restore);
                } else if !super::jni::run_on_host_java_main_thread(restore) {
                    log::warn!("Could not schedule idle sleep restoration");
                }
            }))
        })
    }

    fn background_executor(&self) -> BackgroundExecutor {
        let dispatcher: Arc<dyn gpui::PlatformDispatcher> = self.state.lock().dispatcher.clone();
        BackgroundExecutor::new(dispatcher)
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        let dispatcher: Arc<dyn gpui::PlatformDispatcher> = self.state.lock().dispatcher.clone();
        ForegroundExecutor::new(dispatcher)
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.state.lock().text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        #[cfg(feature = "notifications")]
        platform_notifications::start(<Self as Platform>::foreground_executor(self));
        // The trait gives us `Box<dyn FnOnce()>` (not Send).  On Android
        // Platform::run is always called on the main native thread, so this
        // transmute is safe in practice.
        let send_callback: Box<dyn FnOnce() + Send> =
            unsafe { std::mem::transmute(on_finish_launching) };
        self.run(send_callback);
    }

    fn quit(&self) {
        AndroidPlatform::quit(self);
    }

    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<std::ffi::OsString>) {
        log::warn!("AndroidPlatform::restart — not supported on Android");
    }

    fn activate(&self, _ignoring_other_apps: bool) {
        #[cfg(feature = "notifications")]
        platform_notifications::poll();
        java_main_task(<Self as Platform>::background_executor(self), |env| {
            use crate::android::jni::{self as bridge, JniExt};
            use jni::objects::JValue;
            let activity = bridge::activity(env)?;
            let package = env
                .call_method(
                    &activity,
                    jni::jni_str!("getPackageName"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .e()?
                .l()
                .e()?;
            let manager = env
                .call_method(
                    &activity,
                    jni::jni_str!("getPackageManager"),
                    jni::jni_sig!("()Landroid/content/pm/PackageManager;"),
                    &[],
                )
                .e()?
                .l()
                .e()?;
            let intent = env
                .call_method(
                    &manager,
                    jni::jni_str!("getLaunchIntentForPackage"),
                    jni::jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
                    &[JValue::Object(&package)],
                )
                .e()?
                .l()
                .e()?;
            if intent.is_null() {
                return Err("No launch Activity is registered".into());
            }
            env.call_method(
                &intent,
                jni::jni_str!("addFlags"),
                jni::jni_sig!("(I)Landroid/content/Intent;"),
                &[JValue::Int(0x20020000)],
            )
            .e()?;
            env.call_method(
                &activity,
                jni::jni_str!("startActivity"),
                jni::jni_sig!("(Landroid/content/Intent;)V"),
                &[JValue::Object(&intent)],
            )
            .e()?;
            Ok(())
        })
        .detach();
    }

    fn hide(&self) {
        java_main_task(<Self as Platform>::background_executor(self), |env| {
            use crate::android::jni::{self as bridge, JniExt};
            let activity = bridge::activity(env)?;
            let moved = env
                .call_method(
                    &activity,
                    jni::jni_str!("moveTaskToBack"),
                    jni::jni_sig!("(Z)Z"),
                    &[jni::objects::JValue::Bool(true)],
                )
                .e()?
                .z()
                .e()?;
            if moved {
                Ok(())
            } else {
                Err("Android declined to move the task to background".into())
            }
        })
        .detach();
    }

    fn hide_other_apps(&self) {
        // No-op: not applicable on Android.
    }

    fn unhide_other_apps(&self) {
        // No-op: not applicable on Android.
    }

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        let state = self.state.lock();
        state
            .displays
            .all()
            .iter()
            .map(|d| Rc::new(d.clone()) as Rc<dyn PlatformDisplay>)
            .collect()
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.state
            .lock()
            .displays
            .primary()
            .map(|d| Rc::new(d.clone()) as Rc<dyn PlatformDisplay>)
    }

    fn on_displays_changed(&self, _callback: Box<dyn FnMut()>) {
        // NativeActivity does not expose display topology events here.
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.primary_window()
            .filter(|window| window.is_active())
            .and_then(|window| window.gpui_handle())
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        _options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        // On Android the native window is created by the system via
        // MainEvent::InitWindow, not by the application.  If a window
        // already exists we wrap it in an AndroidPlatformWindow and hand
        // it to GPUI.
        let window = self.primary_window().ok_or_else(|| {
            anyhow::anyhow!(
                "AndroidPlatform::open_window — no native window available yet. \
                 Call this from the on_init_window callback after the surface is ready."
            )
        })?;

        let display = self
            .state
            .lock()
            .displays
            .primary()
            .map(|d| Rc::new(d.clone()) as Rc<dyn PlatformDisplay>);

        window.set_gpui_handle(handle);
        Ok(Box::new(
            super::window::AndroidPlatformWindow::new(window, display)
                .with_dispatcher(self.background_executor()),
        ))
    }

    fn window_appearance(&self) -> WindowAppearance {
        use crate::android::jni::{self as bridge, JniExt};
        let mode = bridge::with_env(|env| {
            let result = (|| {
                let activity = bridge::activity(env)?;
                let resources = env
                    .call_method(
                        &activity,
                        jni::jni_str!("getResources"),
                        jni::jni_sig!("()Landroid/content/res/Resources;"),
                        &[],
                    )
                    .e()?
                    .l()
                    .e()?;
                let config = env
                    .call_method(
                        &resources,
                        jni::jni_str!("getConfiguration"),
                        jni::jni_sig!("()Landroid/content/res/Configuration;"),
                        &[],
                    )
                    .e()?
                    .l()
                    .e()?;
                env.get_field(&config, jni::jni_str!("uiMode"), jni::jni_sig!("I"))
                    .e()?
                    .i()
                    .e()
            })();
            if result.is_err() {
                let _ = env.exception_clear();
            }
            result
        });
        if mode.unwrap_or(0) & 0x30 == 0x20 {
            WindowAppearance::Dark
        } else {
            WindowAppearance::Light
        }
    }

    fn open_url(&self, url: &str) {
        use crate::android::jni::{self as bridge, JniExt};
        use jni::objects::JValue;
        let result = bridge::with_env(|env| {
            let result = (|| {
                let activity = bridge::activity(env)?;
                let url = env.new_string(url).e()?;
                let uri = env
                    .call_static_method(
                        jni::jni_str!("android/net/Uri"),
                        jni::jni_str!("parse"),
                        jni::jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                        &[JValue::Object(&url)],
                    )
                    .e()?
                    .l()
                    .e()?;
                let action = env.new_string("android.intent.action.VIEW").e()?;
                let intent = env
                    .new_object(
                        jni::jni_str!("android/content/Intent"),
                        jni::jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
                        &[JValue::Object(&action), JValue::Object(&uri)],
                    )
                    .e()?;
                env.call_method(
                    &activity,
                    jni::jni_str!("startActivity"),
                    jni::jni_sig!("(Landroid/content/Intent;)V"),
                    &[JValue::Object(&intent)],
                )
                .e()?;
                Ok(())
            })();
            if result.is_err() {
                let _ = env.exception_clear();
            }
            result
        });
        if let Err(error) = result {
            log::warn!("Could not open URL: {error}");
        }
    }

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        self.state.lock().open_urls_callback = Some(unsafe {
            // SAFETY: on Android we are single-threaded on the main thread.
            std::mem::transmute::<Box<dyn FnMut(Vec<String>)>, Box<dyn FnMut(Vec<String>) + Send>>(
                callback,
            )
        });
    }

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Err(anyhow::anyhow!(
            "URL schemes must be declared in AndroidManifest.xml"
        )))
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        let (tx, rx) = oneshot::channel();
        #[cfg(feature = "file_selector")]
        <Self as Platform>::background_executor(self)
            .spawn(async move {
                let _ = tx.send(
                    crate::packages::file_selector::prompt_paths(options)
                        .map_err(anyhow::Error::msg),
                );
            })
            .detach();
        #[cfg(not(feature = "file_selector"))]
        {
            let _ = options;
            let _ = tx.send(Err(anyhow::anyhow!("file_selector feature disabled")));
        }
        rx
    }

    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let (tx, rx) = oneshot::channel();
        #[cfg(feature = "file_selector")]
        let _ = tx.send(
            crate::packages::file_selector::prompt_new_path(directory, suggested_name)
                .map_err(anyhow::Error::msg),
        );
        #[cfg(not(feature = "file_selector"))]
        {
            let _ = (directory, suggested_name);
            let _ = tx.send(Err(anyhow::anyhow!("file_selector feature disabled")));
        }
        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    #[cfg(feature = "notifications")]
    fn show_system_notification(&self, notification: gpui::SystemNotification) {
        if let Err(error) = crate::packages::notifications::show_system_notification(&notification)
        {
            log::warn!("Notification submission failed: {error}");
        }
    }
    #[cfg(feature = "notifications")]
    fn dismiss_system_notification(&self, tag: &str) -> Task<()> {
        if let Err(error) = crate::packages::notifications::dismiss_system_notification(tag) {
            log::warn!("Notification dismissal failed: {error}");
        }
        Task::ready(())
    }
    #[cfg(feature = "notifications")]
    fn on_system_notification_response(
        &self,
        callback: Box<dyn FnMut(gpui::SystemNotificationResponse)>,
    ) {
        platform_notifications::start(<Self as Platform>::foreground_executor(self));
        platform_notifications::set_handler(
            callback,
            <Self as Platform>::foreground_executor(self),
        );
    }

    fn reveal_path(&self, _path: &Path) {
        log::info!("AndroidPlatform::reveal_path — not supported on Android");
    }

    fn open_with_system(&self, path: &Path) {
        let Some(path) = path.to_str().map(str::to_owned) else {
            log::warn!("Cannot open a non-UTF-8 Android path");
            return;
        };
        java_main_task(<Self as Platform>::background_executor(self), move |env| {
            use crate::android::jni::{self as bridge, JniExt};
            use jni::objects::JValue;
            let activity = bridge::activity(env)?;
            let class = bridge::find_app_class(env, "dev.gpui.mobile.GpuiClipboard")?;
            let path = env.new_string(path).e()?;
            env.call_static_method(
                &class,
                jni::jni_str!("openFile"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)V"),
                &[JValue::Object(&activity), JValue::Object(&path)],
            )
            .e()?;
            Ok(())
        })
        .detach();
    }

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.state.lock().quit_callback = Some(unsafe {
            std::mem::transmute::<Box<dyn FnMut() -> bool>, Box<dyn FnMut() -> bool + Send>>(
                callback,
            )
        });
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.state.lock().reopen_callback = Some(unsafe {
            std::mem::transmute::<Box<dyn FnMut()>, Box<dyn FnMut() + Send>>(callback)
        });
    }

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {
        // No-op: Android doesn't have macOS-style menus.
    }

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {
        // No-op: Android doesn't have a dock.
    }

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {
        // No-op: no app menu on Android.
    }

    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {
        // No-op.
    }

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {
        // No-op.
    }

    fn thermal_state(&self) -> ThermalState {
        // During queued transition delivery expose that transition, not a newer
        // sample that could conceal an intervening severe/critical event.
        let observed = {
            let state = self.state.lock();
            if state.thermal_callback.is_none() && state.thermal_generation > 0 {
                state.thermal_status
            } else {
                -1
            }
        };
        let status = if observed >= 0 {
            observed
        } else {
            self.query_thermal_status_via_jni()
        };
        match status {
            1 => ThermalState::Fair,
            2 | 3 => ThermalState::Serious,
            4..=6 => ThermalState::Critical,
            // GPUI has no Unknown variant. This fallback is not a measurement;
            // unavailable/invalid samples never generate a nominal callback.
            _ => ThermalState::Nominal,
        }
    }

    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>) {
        self.register_thermal_listener(callback);
    }

    fn app_path(&self) -> Result<PathBuf> {
        AndroidPlatform::app_path(self)
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        anyhow::bail!("auxiliary executables are not supported on Android")
    }

    fn hide_cursor_until_mouse_moves(&self) {
        // NativeActivity does not expose an until-next-mouse-move cursor API.
    }

    fn set_cursor_style(&self, style: CursorStyle) {
        java_main_task(<Self as Platform>::background_executor(self), move |env| {
            use crate::android::jni::{self as bridge, JniExt};
            use jni::objects::JValue;
            let field = match style {
                CursorStyle::Arrow => jni::jni_str!("TYPE_ARROW"),
                CursorStyle::IBeam => jni::jni_str!("TYPE_TEXT"),
                CursorStyle::Crosshair => jni::jni_str!("TYPE_CROSSHAIR"),
                CursorStyle::ClosedHand => jni::jni_str!("TYPE_GRABBING"),
                CursorStyle::OpenHand => jni::jni_str!("TYPE_GRAB"),
                CursorStyle::PointingHand => jni::jni_str!("TYPE_HAND"),
                CursorStyle::ResizeLeft
                | CursorStyle::ResizeRight
                | CursorStyle::ResizeLeftRight
                | CursorStyle::ResizeColumn => jni::jni_str!("TYPE_HORIZONTAL_DOUBLE_ARROW"),
                CursorStyle::ResizeUp
                | CursorStyle::ResizeDown
                | CursorStyle::ResizeUpDown
                | CursorStyle::ResizeRow => jni::jni_str!("TYPE_VERTICAL_DOUBLE_ARROW"),
                CursorStyle::ResizeUpLeftDownRight => {
                    jni::jni_str!("TYPE_TOP_LEFT_DIAGONAL_DOUBLE_ARROW")
                }
                CursorStyle::ResizeUpRightDownLeft => {
                    jni::jni_str!("TYPE_TOP_RIGHT_DIAGONAL_DOUBLE_ARROW")
                }
                CursorStyle::IBeamCursorForVerticalLayout => jni::jni_str!("TYPE_VERTICAL_TEXT"),
                CursorStyle::OperationNotAllowed => jni::jni_str!("TYPE_NO_DROP"),
                CursorStyle::DragLink => jni::jni_str!("TYPE_ALIAS"),
                CursorStyle::DragCopy => jni::jni_str!("TYPE_COPY"),
                CursorStyle::ContextualMenu => jni::jni_str!("TYPE_CONTEXT_MENU"),
            };
            let kind = env
                .get_static_field(
                    jni::jni_str!("android/view/PointerIcon"),
                    field,
                    jni::jni_sig!("I"),
                )
                .e()?
                .i()
                .e()?;
            let activity = bridge::activity(env)?;
            let icon = env
                .call_static_method(
                    jni::jni_str!("android/view/PointerIcon"),
                    jni::jni_str!("getSystemIcon"),
                    jni::jni_sig!("(Landroid/content/Context;I)Landroid/view/PointerIcon;"),
                    &[JValue::Object(&activity), JValue::Int(kind)],
                )
                .e()?
                .l()
                .e()?;
            let window = env
                .call_method(
                    &activity,
                    jni::jni_str!("getWindow"),
                    jni::jni_sig!("()Landroid/view/Window;"),
                    &[],
                )
                .e()?
                .l()
                .e()?;
            let view = env
                .call_method(
                    &window,
                    jni::jni_str!("getDecorView"),
                    jni::jni_sig!("()Landroid/view/View;"),
                    &[],
                )
                .e()?
                .l()
                .e()?;
            env.call_method(
                &view,
                jni::jni_str!("setPointerIcon"),
                jni::jni_sig!("(Landroid/view/PointerIcon;)V"),
                &[JValue::Object(&icon)],
            )
            .e()?;
            Ok(())
        })
        .detach();
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        platform_clipboard::read().unwrap_or_else(|error| {
            log::warn!("Clipboard read failed: {error}");
            None
        })
    }

    fn read_from_clipboard_async(
        &self,
    ) -> Task<std::result::Result<Option<ClipboardItem>, gpui::ClipboardReadError>> {
        <Self as Platform>::background_executor(self).spawn(async {
            platform_clipboard::read().map_err(|error| {
                log::warn!("Clipboard read failed: {error}");
                error
                    .downcast_ref::<gpui::ClipboardReadError>()
                    .cloned()
                    .unwrap_or(gpui::ClipboardReadError::UnsupportedContent)
            })
        })
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Err(error) = platform_clipboard::write(&item) {
            log::warn!("Clipboard publication failed: {error}");
        }
    }

    fn write_credentials(&self, url: &str, username: &str, password: &[u8]) -> Task<Result<()>> {
        let (url, username, password) = (url.to_owned(), username.to_owned(), password.to_vec());
        <Self as Platform>::background_executor(self)
            .spawn(async move { platform_credentials::write(&url, &username, &password) })
    }

    fn read_credentials(&self, url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        let url = url.to_owned();
        <Self as Platform>::background_executor(self)
            .spawn(async move { platform_credentials::read(&url) })
    }

    fn delete_credentials(&self, url: &str) -> Task<Result<()>> {
        let url = url.to_owned();
        <Self as Platform>::background_executor(self)
            .spawn(async move { platform_credentials::delete(&url) })
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(crate::android::keyboard::AndroidKeyboardLayout::new(
            &self.keyboard_layout_id(),
        ))
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(AndroidKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.state.lock().keyboard_layout_callback = Some(unsafe {
            std::mem::transmute::<Box<dyn FnMut()>, Box<dyn FnMut() + Send>>(callback)
        });
    }
}

// ── Android keyboard mapper (stub) ───────────────────────────────────────────

/// Minimal `PlatformKeyboardMapper` for Android.
///
/// On Android there are no macOS-style key equivalents; we pass keystrokes
/// through unchanged.
struct AndroidKeyboardMapper;

impl PlatformKeyboardMapper for AndroidKeyboardMapper {
    fn map_key_equivalent(
        &self,
        keystroke: Keystroke,
        _use_key_equivalents: bool,
    ) -> KeybindingKeystroke {
        KeybindingKeystroke::from_keystroke(keystroke)
    }

    fn get_key_equivalents(&self) -> Option<&HashMap<char, char, rustc_hash::FxBuildHasher>> {
        None
    }
}

// ── SharedPlatform — Rc-friendly wrapper around Arc<AndroidPlatform> ─────────
//
// GPUI's `Application::with_platform` requires `Rc<dyn Platform>`.
// The global `PLATFORM` in `jni` stores `Arc<AndroidPlatform>`.
// `SharedPlatform` bridges the two: it holds `Arc<AndroidPlatform>` and
// implements `Platform` by delegating every call, so it can be wrapped
// in `Rc` and handed to GPUI while sharing the same underlying state.

/// A thin wrapper so that `Arc<AndroidPlatform>` can be used as
/// `Rc<dyn Platform>` by GPUI's `Application::with_platform`.
pub struct SharedPlatform(pub Arc<AndroidPlatform>);

impl SharedPlatform {
    pub fn new(inner: Arc<AndroidPlatform>) -> Self {
        Self(inner)
    }

    /// Convenience: wrap in `Rc<dyn Platform>` for GPUI.
    pub fn into_rc(self) -> Rc<dyn Platform> {
        Rc::new(self)
    }
}

/// Route every `Platform` trait call through to `self.0: Arc<AndroidPlatform>`.
///
/// We use fully-qualified `<AndroidPlatform as Platform>::method(...)` syntax
/// so the compiler never accidentally picks the inherent method (which may
/// have a different return type).
impl Platform for SharedPlatform {
    fn platform_info(&self) -> gpui::PlatformInfo {
        <AndroidPlatform as Platform>::platform_info(&self.0)
    }

    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(gpui::AppLifecyclePhase)>) {
        <AndroidPlatform as Platform>::on_app_lifecycle(&self.0, callback)
    }
    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        <AndroidPlatform as Platform>::on_memory_warning(&self.0, callback)
    }
    fn on_system_sleep(&self, callback: Box<dyn FnMut()>) {
        <AndroidPlatform as Platform>::on_system_sleep(&self.0, callback)
    }
    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        <AndroidPlatform as Platform>::on_system_wake(&self.0, callback)
    }
    fn is_cursor_visible(&self) -> bool {
        <AndroidPlatform as Platform>::is_cursor_visible(&self.0)
    }
    fn prevent_idle_sleep(&self, reason: &str) -> Task<Result<gpui::ActivityGuard>> {
        <AndroidPlatform as Platform>::prevent_idle_sleep(&self.0, reason)
    }
    fn background_executor(&self) -> BackgroundExecutor {
        <AndroidPlatform as Platform>::background_executor(&self.0)
    }
    fn foreground_executor(&self) -> ForegroundExecutor {
        <AndroidPlatform as Platform>::foreground_executor(&self.0)
    }
    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        <AndroidPlatform as Platform>::text_system(&self.0)
    }
    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        <AndroidPlatform as Platform>::run(&self.0, on_finish_launching)
    }
    fn quit(&self) {
        <AndroidPlatform as Platform>::quit(&self.0)
    }
    fn restart(&self, binary_path: Option<PathBuf>, arguments: Vec<std::ffi::OsString>) {
        <AndroidPlatform as Platform>::restart(&self.0, binary_path, arguments)
    }
    fn activate(&self, ignoring_other_apps: bool) {
        <AndroidPlatform as Platform>::activate(&self.0, ignoring_other_apps)
    }
    fn hide(&self) {
        <AndroidPlatform as Platform>::hide(&self.0)
    }
    fn hide_other_apps(&self) {
        <AndroidPlatform as Platform>::hide_other_apps(&self.0)
    }
    fn unhide_other_apps(&self) {
        <AndroidPlatform as Platform>::unhide_other_apps(&self.0)
    }
    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        <AndroidPlatform as Platform>::displays(&self.0)
    }
    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        <AndroidPlatform as Platform>::primary_display(&self.0)
    }
    fn on_displays_changed(&self, callback: Box<dyn FnMut()>) {
        <AndroidPlatform as Platform>::on_displays_changed(&self.0, callback)
    }
    fn active_window(&self) -> Option<AnyWindowHandle> {
        <AndroidPlatform as Platform>::active_window(&self.0)
    }
    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        <AndroidPlatform as Platform>::open_window(&self.0, handle, options)
    }
    fn window_appearance(&self) -> WindowAppearance {
        <AndroidPlatform as Platform>::window_appearance(&self.0)
    }
    fn open_url(&self, url: &str) {
        <AndroidPlatform as Platform>::open_url(&self.0, url)
    }
    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        <AndroidPlatform as Platform>::on_open_urls(&self.0, callback)
    }
    fn register_url_scheme(&self, url: &str) -> Task<Result<()>> {
        <AndroidPlatform as Platform>::register_url_scheme(&self.0, url)
    }
    #[cfg(feature = "notifications")]
    fn show_system_notification(&self, notification: gpui::SystemNotification) {
        <AndroidPlatform as Platform>::show_system_notification(&self.0, notification)
    }
    #[cfg(feature = "notifications")]
    fn dismiss_system_notification(&self, tag: &str) -> Task<()> {
        <AndroidPlatform as Platform>::dismiss_system_notification(&self.0, tag)
    }
    #[cfg(feature = "notifications")]
    fn on_system_notification_response(
        &self,
        callback: Box<dyn FnMut(gpui::SystemNotificationResponse)>,
    ) {
        <AndroidPlatform as Platform>::on_system_notification_response(&self.0, callback)
    }
    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        <AndroidPlatform as Platform>::prompt_for_paths(&self.0, options)
    }
    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        <AndroidPlatform as Platform>::prompt_for_new_path(&self.0, directory, suggested_name)
    }
    fn can_select_mixed_files_and_dirs(&self) -> bool {
        <AndroidPlatform as Platform>::can_select_mixed_files_and_dirs(&self.0)
    }
    fn reveal_path(&self, path: &Path) {
        <AndroidPlatform as Platform>::reveal_path(&self.0, path)
    }
    fn open_with_system(&self, path: &Path) {
        <AndroidPlatform as Platform>::open_with_system(&self.0, path)
    }
    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        <AndroidPlatform as Platform>::on_quit(&self.0, callback)
    }
    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        <AndroidPlatform as Platform>::on_reopen(&self.0, callback)
    }
    fn set_menus(&self, menus: Vec<Menu>, keymap: &Keymap) {
        <AndroidPlatform as Platform>::set_menus(&self.0, menus, keymap)
    }
    fn set_dock_menu(&self, menu: Vec<MenuItem>, keymap: &Keymap) {
        <AndroidPlatform as Platform>::set_dock_menu(&self.0, menu, keymap)
    }
    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        <AndroidPlatform as Platform>::on_app_menu_action(&self.0, callback)
    }
    fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>) {
        <AndroidPlatform as Platform>::on_will_open_app_menu(&self.0, callback)
    }
    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>) {
        <AndroidPlatform as Platform>::on_validate_app_menu_command(&self.0, callback)
    }
    fn thermal_state(&self) -> ThermalState {
        <AndroidPlatform as Platform>::thermal_state(&self.0)
    }
    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>) {
        <AndroidPlatform as Platform>::on_thermal_state_change(&self.0, callback)
    }
    fn app_path(&self) -> Result<PathBuf> {
        <AndroidPlatform as Platform>::app_path(&self.0)
    }
    fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf> {
        <AndroidPlatform as Platform>::path_for_auxiliary_executable(&self.0, name)
    }
    fn hide_cursor_until_mouse_moves(&self) {
        <AndroidPlatform as Platform>::hide_cursor_until_mouse_moves(&self.0)
    }

    fn set_cursor_style(&self, style: CursorStyle) {
        <AndroidPlatform as Platform>::set_cursor_style(&self.0, style)
    }
    fn should_auto_hide_scrollbars(&self) -> bool {
        <AndroidPlatform as Platform>::should_auto_hide_scrollbars(&self.0)
    }
    fn write_to_clipboard(&self, item: ClipboardItem) {
        <AndroidPlatform as Platform>::write_to_clipboard(&self.0, item)
    }
    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        <AndroidPlatform as Platform>::read_from_clipboard(&self.0)
    }
    fn read_from_clipboard_async(
        &self,
    ) -> Task<std::result::Result<Option<ClipboardItem>, gpui::ClipboardReadError>> {
        <AndroidPlatform as Platform>::read_from_clipboard_async(&self.0)
    }
    fn write_credentials(&self, url: &str, username: &str, password: &[u8]) -> Task<Result<()>> {
        <AndroidPlatform as Platform>::write_credentials(&self.0, url, username, password)
    }
    fn read_credentials(&self, url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        <AndroidPlatform as Platform>::read_credentials(&self.0, url)
    }
    fn delete_credentials(&self, url: &str) -> Task<Result<()>> {
        <AndroidPlatform as Platform>::delete_credentials(&self.0, url)
    }
    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        <AndroidPlatform as Platform>::keyboard_layout(&self.0)
    }
    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        <AndroidPlatform as Platform>::keyboard_mapper(&self.0)
    }
    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        <AndroidPlatform as Platform>::on_keyboard_layout_change(&self.0, callback)
    }
}

impl Default for AndroidPlatform {
    fn default() -> Self {
        Self::new(false)
    }
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_fallback_requires_a_complete_cbdt_table_directory() {
        let mut font = vec![0_u8; 28];
        font[4..6].copy_from_slice(&1_u16.to_be_bytes());
        font[12..16].copy_from_slice(b"CBDT");
        assert!(font_has_cbdt_tables(&font));
        assert!(!font_has_cbdt_tables(&font[..27]));
        font[12..16].copy_from_slice(b"COLR");
        assert!(!font_has_cbdt_tables(&font));
    }

    #[test]
    fn script_fallback_fonts_tolerate_variants_and_choose_one_face_per_script() {
        let system = |name: &str| {
            (
                name.to_owned(),
                1,
                PathBuf::from("/system/fonts").join(name),
            )
        };
        let product = |name: &str| {
            (
                name.to_owned(),
                0,
                PathBuf::from("/product/fonts").join(name),
            )
        };
        let selected = select_script_fallback_fonts([
            system("NotoSansArabic-Bold.ttf"),
            system("NotoNaskhArabic-Regular.ttf"),
            system("NotoSansEthiopic-VF.ttf"),
            system("NotoSansEthiopic-Regular.otf"),
            system("NotoSansGeorgian-VF.ttf"),
            system("NotoSansKhmer-Bold.ttf"),
            system("NotoSansKhmerUI-Regular.ttf"),
            system("NotoSansKhmerUI-VF.ttf"),
            system("NotoSansKhmerSupplement-Regular.ttf"),
            system("NotoSansKhmerSupplement[wdth,wght].ttf"),
            product("NotoSansKhmer-Supplement-Regular.ttf"),
            product("NotoSansKhmer-Supplement[wdth,wght].ttf"),
            system("NotoSansKhmer_Supplement-VF.ttf"),
            system("NotoSansKhmer-Regular.ttf"),
            system("Roboto-Regular.ttf"),
        ]);

        let names: Vec<_> = selected
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "NotoNaskhArabic-Regular.ttf",
                "NotoSansEthiopic-Regular.otf",
                "NotoSansGeorgian-VF.ttf",
                "NotoSansKhmer-Regular.ttf",
            ]
        );
    }

    #[test]
    fn aosp_ui_only_script_fonts_are_selected() {
        let system = |name: &str| {
            (
                name.to_owned(),
                1,
                PathBuf::from("/system/fonts").join(name),
            )
        };
        let selected = select_script_fallback_fonts([
            system("NotoSansKhmerUI-Bold.ttf"),
            system("NotoSansKhmerUI-Regular.ttf"),
            system("NotoSansMyanmarUI-Bold.otf"),
            system("NotoSansMyanmarUI-Regular.otf"),
        ]);
        let names: Vec<_> = selected
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "NotoSansKhmerUI-Regular.ttf",
                "NotoSansMyanmarUI-Regular.otf",
            ]
        );
    }

    #[test]
    fn face_quality_precedes_directory_and_directory_breaks_equal_ties() {
        let product_bold = (
            "NotoSansKhmer-Bold.ttf".to_owned(),
            0,
            PathBuf::from("/product/fonts/NotoSansKhmer-Bold.ttf"),
        );
        let system_regular = (
            "NotoSansKhmer-Regular.ttf".to_owned(),
            1,
            PathBuf::from("/system/fonts/NotoSansKhmer-Regular.ttf"),
        );
        for entries in [
            vec![system_regular.clone(), product_bold.clone()],
            vec![product_bold, system_regular.clone()],
        ] {
            assert_eq!(
                select_script_fallback_fonts(entries),
                [system_regular.2.clone()]
            );
        }

        let product_regular = (
            "NotoSansKhmer-Regular.ttf".to_owned(),
            0,
            PathBuf::from("/product/fonts/NotoSansKhmer-Regular.ttf"),
        );
        for entries in [
            vec![system_regular.clone(), product_regular.clone()],
            vec![product_regular.clone(), system_regular],
        ] {
            assert_eq!(
                select_script_fallback_fonts(entries),
                [product_regular.2.clone()]
            );
        }

        let combined_axes = (
            "NotoSansEthiopic[wdth,wght].ttf".to_owned(),
            1,
            PathBuf::from("/system/fonts/NotoSansEthiopic[wdth,wght].ttf"),
        );
        let selected = select_script_fallback_fonts([
            (
                "NotoSansEthiopic-Bold.ttf".to_owned(),
                1,
                PathBuf::from("/system/fonts/NotoSansEthiopic-Bold.ttf"),
            ),
            combined_axes.clone(),
            (
                "NotoSansEthiopic[bad].ttf".to_owned(),
                1,
                PathBuf::from("/system/fonts/NotoSansEthiopic[bad].ttf"),
            ),
        ]);
        assert_eq!(selected, [combined_axes.2]);
    }

    #[test]
    fn every_language_script_accepts_regular_and_variable_font_names() {
        for families in ANDROID_SCRIPT_FONT_GROUPS {
            for family in *families {
                for suffix in ["-Regular.ttf", "-VF.otf"] {
                    let name = format!("{family}{suffix}");
                    let path = PathBuf::from("/system/fonts").join(&name);
                    assert_eq!(
                        select_script_fallback_fonts([(name.clone(), 1, path.clone())]),
                        [path],
                        "{name}"
                    );
                }
            }
        }
        assert!(script_font_entries(Path::new("/ely-fonts-do-not-exist"), 1).is_empty());
    }

    #[test]
    fn thermal_events_deduplicate_reject_stale_and_unknown_then_invalidate_on_destroy() {
        let platform = headless();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        {
            let mut state = platform.state.lock();
            state.thermal_generation = 7;
            state.thermal_callback = Some(Box::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            }));
        }
        for (generation, status) in [(6, 3), (7, -1), (7, 7), (7, 3), (7, 3), (7, 0)] {
            platform.deliver_thermal_status(generation, status);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        platform.on_thermal_host_destroyed();
        platform.deliver_thermal_status(7, 4);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(platform.state.lock().thermal_status, -1);
        assert!(platform.state.lock().thermal_callback.is_none());
    }

    #[test]
    fn thermal_callback_can_replace_registration_without_lock_or_old_callback_restore() {
        let platform = Arc::new(headless());
        let weak = Arc::downgrade(&platform);
        {
            let mut state = platform.state.lock();
            state.thermal_generation = 9;
            state.thermal_callback = Some(Box::new(move || {
                let platform = weak.upgrade().unwrap();
                let mut state = platform
                    .state
                    .try_lock()
                    .expect("callback ran under platform lock");
                assert_eq!(state.thermal_status, 4);
                state.thermal_generation = 10;
                state.thermal_callback = Some(Box::new(|| {}));
            }));
        }
        platform.deliver_thermal_status(9, 4);
        assert_eq!(platform.state.lock().thermal_generation, 10);
        assert!(platform.state.lock().thermal_callback.is_some());
        platform.deliver_thermal_status(9, 0);
        assert_eq!(platform.state.lock().thermal_status, 4);
    }

    fn headless() -> AndroidPlatform {
        AndroidPlatform::new(true)
    }

    // ── basic construction ────────────────────────────────────────────────────

    #[test]
    fn platform_constructs_headless() {
        let p = headless();
        assert!(p.is_headless());
        assert!(!p.is_active());
        assert!(!p.should_quit());
    }

    // ── lifecycle ─────────────────────────────────────────────────────────────

    #[test]
    fn run_invokes_finish_launching_callback() {
        let p = headless();
        let ran = Arc::new(AtomicBool::new(false));
        let ran2 = ran.clone();
        p.run(Box::new(move || {
            ran2.store(true, Ordering::Relaxed);
        }));
        assert!(ran.load(Ordering::Relaxed));
    }

    #[test]
    fn quit_sets_should_quit() {
        let p = headless();
        assert!(!p.should_quit());
        p.quit();
        assert!(p.should_quit());
    }

    #[test]
    fn platform_quit_callback_can_veto() {
        let p = headless();
        <AndroidPlatform as Platform>::on_quit(&p, Box::new(|| false));
        p.quit();
        assert!(!p.should_quit());
        <AndroidPlatform as Platform>::on_quit(&p, Box::new(|| true));
        p.quit();
        assert!(p.should_quit());
    }

    #[test]
    fn quit_callback_fires() {
        let p = headless();
        let fired = Arc::new(AtomicBool::new(false));
        let f2 = fired.clone();
        p.on_quit(move || {
            f2.store(true, Ordering::Relaxed);
        });
        p.quit();
        assert!(fired.load(Ordering::Relaxed));
    }

    #[test]
    fn did_become_active_sets_flag() {
        let p = headless();
        p.did_become_active();
        assert!(p.is_active());
        p.did_enter_background();
        assert!(!p.is_active());
    }

    // ── clipboard ─────────────────────────────────────────────────────────────

    #[test]
    fn clipboard_round_trip() {
        let p = headless();
        if crate::android::jni::with_env(|_| Ok(())).is_ok() {
            return;
        }
        assert!(p.read_from_clipboard().is_none());
        p.write_to_clipboard("hello android".to_string());
        assert!(
            p.read_from_clipboard().is_none(),
            "no in-memory clipboard fallback"
        );
    }

    #[test]
    fn clipboard_overwrite() {
        let p = headless();
        if crate::android::jni::with_env(|_| Ok(())).is_ok() {
            return;
        }
        p.write_to_clipboard("first".to_string());
        p.write_to_clipboard("second".to_string());
        assert!(p.read_from_clipboard().is_none());
    }

    // ── credentials ───────────────────────────────────────────────────────────

    #[test]
    fn credentials_fail_without_activity() {
        if crate::android::jni::with_env(|_| Ok(())).is_ok() {
            return;
        }
        let p = headless();
        assert!(p.write_credentials("svc", "user", b"pass123").is_err());
        assert!(p.read_credentials("svc", "user").is_err());
    }

    #[test]
    fn credentials_delete() {
        if crate::android::jni::with_env(|_| Ok(())).is_ok() {
            return;
        }
        let p = headless();
        assert!(p.delete_credentials("svc", "user").is_err());
    }

    #[test]
    fn credentials_unavailable_is_not_absence() {
        if crate::android::jni::with_env(|_| Ok(())).is_ok() {
            return;
        }
        let p = headless();
        assert!(p.read_credentials("no-such-service", "user").is_err());
    }

    // ── misc platform queries ─────────────────────────────────────────────────

    #[test]
    fn should_auto_hide_scrollbars_true() {
        assert!(headless().should_auto_hide_scrollbars());
    }

    #[test]
    fn can_select_mixed_files_false() {
        assert!(!headless().can_select_mixed_files_and_dirs());
    }

    #[test]
    fn keyboard_layout_id_non_empty() {
        let id = headless().keyboard_layout_id();
        assert!(!id.is_empty());
    }

    #[test]
    fn path_for_auxiliary_executable_errors() {
        let result = headless().path_for_auxiliary_executable("foo");
        assert!(result.is_err());
    }

    // ── display ───────────────────────────────────────────────────────────────

    #[test]
    fn headless_has_one_display() {
        let p = headless();
        assert_eq!(p.displays().len(), 1);
        assert!(p.primary_display().is_some());
    }

    // ── preferred backend ─────────────────────────────────────────────────────

    #[test]
    fn default_backend_is_vulkan() {
        assert_eq!(headless().preferred_backend(), AndroidBackend::Vulkan);
    }

    #[test]
    fn backend_override() {
        let p = headless();
        p.set_preferred_backend(AndroidBackend::Gles);
        assert_eq!(p.preferred_backend(), AndroidBackend::Gles);
    }

    // ── text system ───────────────────────────────────────────────────────────

    #[test]
    fn text_system_accessible() {
        let p = headless();
        // Just confirm the text system can be retrieved without panicking.
        let _ts = p.text_system();
    }

    // ── open-URLs callback ────────────────────────────────────────────────────

    #[test]
    fn open_urls_callback_fires() {
        let p = headless();
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let r2 = received.clone();
        p.on_open_urls(move |urls| {
            r2.lock().extend(urls);
        });
        p.deliver_open_urls(vec!["gpui://test".to_string()]);
        assert_eq!(received.lock().as_slice(), &["gpui://test"]);
    }

    // ── reopen callback ───────────────────────────────────────────────────────

    #[test]
    fn reopen_callback_fires() {
        let p = headless();
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c2 = count.clone();
        p.on_reopen(move || {
            c2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        p.deliver_reopen();
        p.deliver_reopen();
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    // ── headless window count ─────────────────────────────────────────────────

    #[test]
    fn initial_window_count_is_zero() {
        assert_eq!(headless().window_count(), 0);
        assert!(headless().primary_window().is_none());
    }

    // ── flush main thread tasks ───────────────────────────────────────────────

    #[test]
    fn flush_main_thread_tasks_no_panic() {
        // There are no tasks queued, so this should be a no-op.
        headless().flush_main_thread_tasks();
    }

    // ── tick ─────────────────────────────────────────────────────────────────

    #[test]
    fn tick_no_panic() {
        headless().tick();
    }
}
