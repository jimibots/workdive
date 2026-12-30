fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let file = "src/desktop/macos/screenshot.m";
        println!("cargo:rerun-if-changed={file}");
        // cc otherwise targets the SDK version and Clang can fold away
        // @available(macOS 14, *), bypassing Quartz on older systems.
        const TARGET: &str = "MACOSX_DEPLOYMENT_TARGET";
        println!("cargo:rerun-if-env-changed={TARGET}");
        let mut build = cc::Build::new();
        if std::env::var_os(TARGET).is_none() {
            build.env(TARGET, "11.0");
        }
        build.flag("-fobjc-arc").flag("-fblocks");
        // Cargo runs the same build script for tests and normal builds. Only
        // the Rust unit tests link this second copy of the bridge.
        let mut base = build.clone();
        let fixture = "tests/fixtures/screencapturekit.m";
        println!("cargo:rerun-if-changed={fixture}");
        base.clone()
            .file(fixture)
            .cargo_metadata(false)
            .compile("workdive_capture_fixture");
        // Recording bridge (upstream) shares the same ARC/block flags.
        let recorder = "src/recording/macos_recorder.m";
        println!("cargo:rerun-if-changed={recorder}");
        base.clone().file(recorder).compile("workdive_recorder");
        base.clone().file(file).compile("workdive_capture");
        // IME bridge: one copy for the binary, one for the Rust unit tests.
        let input = "src/overlay/macos/input.m";
        println!("cargo:rerun-if-changed={input}");
        let ime_fixture = "tests/fixtures/ime_input.m";
        println!("cargo:rerun-if-changed={ime_fixture}");
        base.clone()
            .file(ime_fixture)
            .cargo_metadata(false)
            .compile("workdive_ime_fixture");
        base.clone().file(input).compile("workdive_input");
        // First-launch permission prompts (Screen Recording, Accessibility,
        // Input Monitoring) and the System Settings deep links.
        let permissions = "src/permissions.m";
        println!("cargo:rerun-if-changed={permissions}");
        base.clone()
            .file(permissions)
            .compile("workdive_permissions");
        // First-launch graphical setup window: AppKit host around the
        // tiny-skia wizard pixels.
        let wizard = "src/overlay/macos/wizard.m";
        println!("cargo:rerun-if-changed={wizard}");
        base.clone().file(wizard).compile("workdive_wizard");
        for framework in [
            "AVFoundation",
            "VideoToolbox",
            "CoreMedia",
            "CoreVideo",
            "AudioToolbox",
            "CoreGraphics",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-arg=-fapple-link-rtlib");
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    }
}
