#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=macos/Info.plist");
    println!("cargo:rerun-if-changed=macos/speech_bridge.m");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));

    // Embed Info.plist directly into the standalone Mach-O binary so macOS TCC allows
    // Microphone & Speech Recognition permission prompts without requiring an `.app` bundle.
    let plist_path = manifest_dir.join("macos/Info.plist");
    println!(
        "cargo:rustc-link-arg-bin=r3=-Wl,-sectcreate,__TEXT,__info_plist,{}",
        plist_path.display()
    );

    // Compile the tiny Objective-C Speech + AVFoundation bridge with Apple's system `clang`.
    let obj_path = out_dir.join("speech_bridge.o");
    let lib_path = out_dir.join("libt3_speech_bridge.a");
    let src_path = manifest_dir.join("macos/speech_bridge.m");

    let clang_status = Command::new("clang")
        .args(["-c", "-fobjc-arc", "-O2", "-fPIC"])
        .arg(&src_path)
        .arg("-o")
        .arg(&obj_path)
        .status()
        .expect("failed to invoke clang for macOS speech bridge");
    assert!(
        clang_status.success(),
        "clang failed compiling macos/speech_bridge.m"
    );

    let ar_status = Command::new("ar")
        .args(["rcs"])
        .arg(&lib_path)
        .arg(&obj_path)
        .status()
        .expect("failed to invoke ar for libt3_speech_bridge.a");
    assert!(
        ar_status.success(),
        "ar failed archiving libt3_speech_bridge.a"
    );

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=t3_speech_bridge");
    println!("cargo:rustc-link-lib=framework=Speech");
    println!("cargo:rustc-link-lib=framework=AVFoundation");
    println!("cargo:rustc-link-lib=framework=Foundation");
}
