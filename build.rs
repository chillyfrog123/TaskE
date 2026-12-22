use std::{env, path::PathBuf, process::Command};

fn main() {
    for file in [
        "assets/TaskE.rc",
        "assets/TaskE.ico",
        "service/TaskENetwork.cpp",
        "service/History.h",
        "service/power/Cargo.toml",
        "service/power/Cargo.lock",
        "src/metrics.rs",
        "src/metrics",
        "src/power.rs",
        "src/power",
        "src/power_daemon.rs",
        "src/storage.rs",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    embed_resource::compile_for("assets/TaskE.rc", ["TaskE"], embed_resource::NONE)
        .manifest_required()
        .expect("failed to embed TaskE's Windows icon");

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let compiler = cc::Build::new().cpp(true).get_compiler();
    assert!(compiler.is_like_msvc(), "TaskE requires MSVC");
    let status = compiler
        .to_command()
        .current_dir(&out)
        .args([
            "/nologo",
            "/std:c++17",
            "/EHsc",
            "/O2",
            "/MT",
            "/guard:cf",
            "/Fe:TaskENetwork.exe",
        ])
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("service/TaskENetwork.cpp"))
        .args(["/link", "/DYNAMICBASE", "/NXCOMPAT"])
        .status()
        .unwrap();
    assert!(status.success(), "Network monitor compilation failed");
    // Isolate the helper build so it never waits on the parent Cargo target lock.
    let target = env::var("TARGET").unwrap();
    let work = out.join("power-build");
    let status = Command::new(env::var_os("CARGO").unwrap())
        .args([
            "build",
            "--locked",
            "--release",
            "--manifest-path",
            "service/power/Cargo.toml",
            "--target",
            &target,
            "--target-dir",
        ])
        .arg(&work)
        .status()
        .unwrap();
    assert!(status.success(), "Power monitor compilation failed");
    std::fs::copy(
        work.join(target).join("release/TaskEPower.exe"),
        out.join("TaskEPower.exe"),
    )
    .unwrap();
}
