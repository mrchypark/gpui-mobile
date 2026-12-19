# GPUI Mobile

Mobile platform layer for [GPUI](https://github.com/zed-industries/zed) — run Rust UI apps natively on **iOS** and **Android**.

[![Build & Test](https://github.com/mrchypark/gpui-mobile/actions/workflows/ci.yml/badge.svg)](https://github.com/mrchypark/gpui-mobile/actions/workflows/ci.yml)

## Overview

Implements the `gpui::Platform` trait for mobile targets, following the same architecture as Zed's desktop platform crates.

| Platform | Renderer | Text |
|----------|----------|------|
| **iOS** | Metal via wgpu | CoreText |
| **Android** | Vulkan/GL via wgpu | cosmic-text + swash |

**Highlights:** GPU-accelerated rendering, touch input with momentum scrolling, keyboard support, safe area insets, dark mode, and emoji rendering.

## Custom Android hosts

Custom Android hosts should extend `dev.gpui.mobile.GpuiInputActivity` instead of
`android.app.NativeActivity` to receive multistage IME composition through a
native `InputConnection`. Include `GpuiInputActivity.java` and retain the usual
`android.app.lib_name` metadata. GPUI file prompts use the `file_selector`
package. Include `GpuiFilePicker.java` and its supporting picker helpers, and
register `GpuiPickerActivity` as shown in the example manifest. Opened files
are imported into app cache without broad storage permissions. Android save
and directory selections are content URIs, not filesystem paths. Use
Android's `ContentResolver` to access them.

For a `SurfaceView` host using `android::host`, call `set_host_activity` on
the Java UI thread for every Activity creation, include `GpuiInsets.java`, and
forward start, stop, resume, pause, and low-memory events to the matching host
functions. Forward `onWindowFocusChanged` with the current Activity to
`host::focus_changed`. The host's native library must also export `android_main` because
the linked `android-activity` native glue requires it even when the host does
not call it. Use the incoming JNI environment to register the first Activity;
`with_env` cannot attach until the Java VM is registered. See the module
documentation for surface and input callbacks.

## Android Java sources

Several packages call into small Java helper classes in the `dev.gpui.mobile`
package. They ship with the crate:

- Each package keeps its own helpers in `src/packages/<name>/java/`, for
  example `src/packages/clipboard/java/dev/gpui/mobile/GpuiClipboard.java`.
- Classes used by the core or by more than one package (`GpuiActivity`,
  `GpuiInputActivity`, `GpuiInsets`, `GpuiKeyboard`, `GpuiMediaLoad`,
  `GpuiPathPicker`, `GpuiPickerActivity`, `GpuiPickerFiles`,
  `GpuiPlatformView`, `GpuiPrompt`, `GpuiServiceProbe`, `GpuiThermal`) are in
  `src/android/java/`.

An app adds the `java` folder of each package it enables to its Gradle source
set.

It also adds `src/android/java` when it uses the shared classes. These
packages need it: `file_selector` and `image_picker` (for
`GpuiPickerActivity`), and `camera`, `video_player`, `webview` and `maps`
(their views are created by `GpuiPlatformView`). So does any app that uses
`GpuiActivity` as its activity.

`src/android/java` compiles on its own. `GpuiActivity` and `GpuiPlatformView`
look up optional package helpers (`GpuiDeepLink`, `GpuiLocation`, `GpuiSensors`,
`GpuiMediaSession`, `GpuiVideoPlayer`, `GpuiCamera`) by name at runtime, so
those package folders are needed only when the app uses that package.

With the `clipboard` feature on, for example:

```kotlin
android {
    sourceSets {
        getByName("main") {
            java.srcDir("<path to gpui-mobile>/src/packages/clipboard/java")
        }
    }
}
```

## Quick Start

### Prerequisites

- **Rust** 1.97.1 for the documented mobile builds; host desktop tests may require 1.99.0.
- **iOS**: macOS + Xcode 15+, [XcodeGen](https://github.com/yonaskolb/XcodeGen) (`brew install xcodegen`)
- **Android**: Android SDK + NDK r25+, [cargo-ndk](https://github.com/nickelc/cargo-ndk) (`cargo install cargo-ndk`)

### Build & Run

```bash
cd example

# iOS
./build.sh ios --device        # or --simulator
./build.sh ios --device --release

# Android
./build.sh android --device    # or --emulator
./build.sh android --device --release
```

### Manual Build

```bash
# iOS
rustup target add aarch64-apple-ios
cd example && cargo build --target aarch64-apple-ios
cd ios && xcodegen generate --spec project.yml
xcodebuild -project GpuiExample.xcodeproj -scheme GpuiExample build

# Android
rustup target add aarch64-linux-android
cd example
cargo ndk -t arm64-v8a -P 31 -o android/gradle/app/build/generated/jniLibs/debug build
cd android/gradle && ./gradlew assembleDebug
```

## Platform Support

| Platform | Status | Min Version | GPU Backend |
|----------|--------|-------------|-------------|
| iOS simulator | Partially validated | iOS 16.0+ | Metal |
| iOS device | Hardware validation pending | iOS 16.0+ | Metal |
| Android (arm64) | ✅ | API 26+ | Vulkan (preferred), GL ES 3.0 |
| Android (armv7/x86_64) | ⚠️ Untested | API 26+ | Vulkan / GL ES |

### Distribution and dependency sources

Use a Git dependency for the validated mobile sources. They contain changes that
are not in the corresponding crates.io releases:

| Dependency | Registry source | Local change |
|------------|-----------------|--------------|
| `gpui-fast` | `=0.1.14` | Deferred draw-phase invalidation and Android foreground task fixes. |
| `gpui-fast-wgpu` | `=0.1.14` | Mobile present-mode selection and unaligned path buffer handling. |
| `btleplug` | `=0.13.5` | Android service-addressed GATT identity and disconnect handling. |

`gpui-kit` 0.9.1 uses its `gpui-fast` feature. Its unconditional dependencies
still include `gpui-pre`, but the mobile application and renderer use `gpui-fast`.
Fast scroll-layer caching is not compiled for Android or iOS upstream.

Cargo rewrites a `path` dependency to its accompanying registry version and
removes `[patch]` sections when it packages this crate. A crates.io consumer
therefore gets the three unpatched releases above. The publish workflow runs a
package-content check and blocks that distribution until the differences are
available in compatible registry versions. The published `gpui-mobile` crate is
also owned by `itsbalamurali`; this fork cannot publish a new version without an
ownership transfer or a different package name.

The minimal crates.io release path is:

1. Get compatible registry releases containing the `gpui-fast`, `gpui-fast-wgpu`,
   and `btleplug` fixes.
2. Update the pins, remove the three local overrides, and require the packaged
   dependency check to pass.
3. Publish under `gpui-mobile` after an ownership transfer, or publish under a
   new package name and update the crate imports for consumers.

The Git consumer gets the patched `btleplug` path dependency inside this
repository. Cargo still ignores dependency-level `[patch]` sections, so apply
the GPUI patches at the consuming workspace root. Replace `<commit>` with the
same full commit SHA in every entry:

```toml
[dependencies]
gpui-mobile = { git = "https://github.com/mrchypark/gpui-mobile.git", rev = "<commit>", features = ["ble"] }

[patch.crates-io]
gpui-fast = { git = "https://github.com/mrchypark/gpui-mobile.git", rev = "<commit>" }
gpui-fast-wgpu = { git = "https://github.com/mrchypark/gpui-mobile.git", rev = "<commit>" }
```

The Git dependency includes its patched `btleplug` path dependency. Enable BLE
only when the host also includes the matching native Java setup and permissions.

## Screenshots

Running on a Motorola Edge 50 Pro (Android, Vulkan):

| Home | Counter | Settings | About |
|------|---------|----------|-------|
| ![Home](screenshots/home.png) | ![Counter](screenshots/counter.png) | ![Settings](screenshots/settings.png) | ![About](screenshots/about.png) |

A demo video is available at [`screenshots/demo.mp4`](screenshots/demo.mp4).

## Example App

The example app includes screens for Home, Counter, About, Settings, Components (Apple Glass + Material Design), Animations, and Shaders.

## Contributing

1. Fork & create a feature branch
2. Ensure all targets compile:
   ```bash
   cargo check
   cargo check --target aarch64-apple-ios
   cargo check --target aarch64-linux-android
   cargo test
   cargo fmt --all
   ```
3. Open a Pull Request

## License

Licensed under any one of:

- [GPL-3.0-or-later](LICENSE-GPL)
- [AGPL-3.0-or-later](LICENSE-AGPL)
- [Apache-2.0](LICENSE-APACHE)

## Acknowledgements

[Zed Industries](https://github.com/zed-industries/zed) (GPUI framework) · [wgpu](https://wgpu.rs/) · [cosmic-text](https://github.com/pop-os/cosmic-text) · [swash](https://github.com/dfrg/swash) · [Google Noto Fonts](https://github.com/googlefonts/noto-emoji)
