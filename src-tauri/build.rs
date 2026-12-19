fn main() {
    tauri_build::build();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux")
        || std::env::var_os("HOST") != std::env::var_os("TARGET")
    {
        return;
    }

    println!("cargo:rerun-if-changed=../native/projector-helper/main.cpp");
    println!("cargo:rerun-if-changed=../native/projector-helper/CMakeLists.txt");
    let source = std::path::Path::new("../native/projector-helper");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let build = out.join("projector-helper-build");
    let configured = std::process::Command::new("cmake")
        .args(["-S", source.to_str().unwrap(), "-B"])
        .arg(&build)
        .args(["-DCMAKE_BUILD_TYPE=Release"])
        .status();
    if configured.as_ref().is_ok_and(|s| s.success()) {
        let built = std::process::Command::new("cmake")
            .arg("--build")
            .arg(&build)
            .args(["--config", "Release"])
            .status();
        if built.as_ref().is_ok_and(|s| s.success()) {
            let built_helper = build.join("media54-projector-helper");
            let profile_dir = out.ancestors().nth(4);
            let helper = profile_dir
                .map(|dir| dir.join("media54-projector-helper"))
                .filter(|target| std::fs::copy(&built_helper, target).is_ok())
                .unwrap_or(built_helper);
            println!(
                "cargo:rustc-env=MEDIA54_PROJECTOR_HELPER={}",
                helper.display()
            );
        } else {
            println!("cargo:warning=Qt6 projector helper build failed");
        }
    } else {
        println!("cargo:warning=Qt6 projector helper was not built; install Qt6 + CMake or set MEDIA54_PROJECTOR_HELPER");
    }
}
