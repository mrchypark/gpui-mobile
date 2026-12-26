fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        // Platform file preview is not package-feature gated.
        println!("cargo:rustc-link-lib=framework=QuickLook");
        if std::env::var_os("CARGO_FEATURE_IMAGE_PICKER").is_some() {
            println!("cargo:rustc-link-lib=framework=ImageIO");
        }
        if std::env::var_os("CARGO_FEATURE_FILE_SELECTOR").is_some() {
            println!("cargo:rustc-link-lib=framework=UniformTypeIdentifiers");
        }
    }
    println!("cargo:rerun-if-changed=src/packages/camera/GpuiCameraFrames.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios")
        && std::env::var_os("CARGO_FEATURE_CAMERA").is_some()
    {
        cc::Build::new()
            .file("src/packages/camera/GpuiCameraFrames.m")
            .flag("-fobjc-arc")
            .compile("gpui_camera_frames");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
    println!("cargo:rerun-if-changed=src/packages/ar/GpuiAr.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios")
        && std::env::var_os("CARGO_FEATURE_AR").is_some()
    {
        cc::Build::new()
            .file("src/packages/ar/GpuiAr.m")
            .flag("-fobjc-arc")
            .compile("gpui_ar");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=UIKit");
        if std::env::var("CARGO_CFG_TARGET_ABI").as_deref() != Ok("sim") {
            println!("cargo:rustc-link-lib=framework=ARKit");
        }
    }
}
