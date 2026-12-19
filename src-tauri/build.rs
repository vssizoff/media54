use std::path::{Path, PathBuf};
use std::process::Command;

fn find_windeployqt() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["QTDIR", "QT_DIR"] {
        if let Some(value) = std::env::var_os(var).filter(|value| !value.is_empty()) {
            roots.push(PathBuf::from(value));
        }
    }
    if let Some(prefixes) = std::env::var_os("CMAKE_PREFIX_PATH") {
        for part in std::env::split_paths(&prefixes) {
            if !part.as_os_str().is_empty() {
                roots.push(part);
            }
        }
    }
    for root in roots {
        for name in ["windeployqt.exe", "windeployqt6.exe"] {
            let candidate = root.join("bin").join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Linux: кладёт helper в `gen/projector-qt` для упаковки в ресурсы
/// deb/AppImage/rpm (`/usr/lib/<name>/projector/media54-projector-helper`).
fn stage_linux_helper(helper: &Path) {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let stage = manifest.join("gen").join("projector-qt");
    if let Err(error) = std::fs::create_dir_all(&stage) {
        println!("cargo:warning=Не удалось создать {}: {error}", stage.display());
        return;
    }
    let staged_helper = stage.join("media54-projector-helper");
    if let Err(error) = std::fs::copy(helper, &staged_helper) {
        println!(
            "cargo:warning=Не удалось скопировать projector helper в {}: {error}",
            staged_helper.display()
        );
    }
}

/// Готовит каталог `gen/projector-qt` для упаковки в Tauri resources:
/// helper + Qt DLL/плагины, необходимые ему для запуска без установленного Qt.
fn stage_windows_qt(helper: &Path) {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let stage = manifest.join("gen").join("projector-qt");
    if let Err(error) = std::fs::create_dir_all(&stage) {
        println!("cargo:warning=Не удалось создать {}: {error}", stage.display());
        return;
    }
    let staged_helper = stage.join("media54-projector-helper.exe");
    if let Err(error) = std::fs::copy(helper, &staged_helper) {
        println!(
            "cargo:warning=Не удалось скопировать projector helper в {}: {error}",
            staged_helper.display()
        );
        return;
    }
    let Some(windeployqt) = find_windeployqt() else {
        println!(
            "cargo:warning=windeployqt.exe не найден (задайте QTDIR/CMAKE_PREFIX_PATH); Qt DLL для проектора не будут упакованы"
        );
        return;
    };
    let status = Command::new(&windeployqt)
        .args([
            "--release",
            "--no-translations",
            "--no-opengl-sw",
            "--no-system-dxc-compiler",
            "--force",
            "--dir",
        ])
        .arg(&stage)
        .arg(&staged_helper)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => println!("cargo:warning=windeployqt завершился с ошибкой: {status}"),
        Err(error) => println!("cargo:warning=Не удалось запустить windeployqt: {error}"),
    }
}

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if matches!(target_os.as_str(), "linux" | "windows") {
        // tauri_build проверяет существование путей из bundle.resources до
        // того, как мы успеем собрать helper и разложить Qt/рантайм.
        if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
            let manifest = PathBuf::from(manifest);
            let _ = std::fs::create_dir_all(manifest.join("gen").join("projector-qt"));
            if target_os == "windows" {
                let _ = std::fs::create_dir_all(
                    manifest
                        .join("..")
                        .join("native")
                        .join("runtime")
                        .join("win64")
                        .join("bin"),
                );
            }
        }
    }
    tauri_build::build();
    if !matches!(target_os.as_str(), "linux" | "windows")
        || std::env::var_os("HOST") != std::env::var_os("TARGET")
    {
        return;
    }

    println!("cargo:rerun-if-changed=../native/projector-helper/main.cpp");
    println!("cargo:rerun-if-changed=../native/projector-helper/CMakeLists.txt");
    println!("cargo:rerun-if-env-changed=MEDIA54_PROJECTOR_HELPER");
    if target_os == "windows" {
        for var in ["QTDIR", "QT_DIR", "CMAKE_PREFIX_PATH"] {
            println!("cargo:rerun-if-env-changed={var}");
        }
        let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
        let runtime_bin = manifest
            .join("..")
            .join("native")
            .join("runtime")
            .join("win64")
            .join("bin");
        if runtime_bin.is_dir() {
            println!(
                "cargo:rustc-env=MEDIA54_RUNTIME_BIN={}",
                runtime_bin.display()
            );
        } else {
            println!(
                "cargo:warning=Не найден Windows-рантайм {}; выполните scripts/fetch-windows-runtime.ps1",
                runtime_bin.display()
            );
        }
    }

    let helper_name = if target_os == "windows" {
        "media54-projector-helper.exe"
    } else {
        "media54-projector-helper"
    };
    let source = Path::new("../native/projector-helper");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let build = out.join("projector-helper-build");
    let mut configure = Command::new("cmake");
    configure
        .args(["-S", source.to_str().unwrap(), "-B"])
        .arg(&build)
        .args(["-DCMAKE_BUILD_TYPE=Release"]);
    if target_os == "windows"
        && !std::env::var_os("CMAKE_PREFIX_PATH").is_some_and(|value| !value.is_empty())
    {
        if let Some(qt) = std::env::var_os("QTDIR")
            .filter(|value| !value.is_empty())
            .or_else(|| std::env::var_os("QT_DIR").filter(|value| !value.is_empty()))
        {
            configure.arg(format!("-DCMAKE_PREFIX_PATH={}", PathBuf::from(qt).display()));
        }
    }
    let configured = configure.status();
    if configured.as_ref().is_ok_and(|s| s.success()) {
        let built = Command::new("cmake")
            .arg("--build")
            .arg(&build)
            .args(["--config", "Release"])
            .status();
        if built.as_ref().is_ok_and(|s| s.success()) {
            // Visual Studio кладёт exe в build/Release, Ninja/MinGW — в build.
            let candidates = [
                build.join(helper_name),
                build.join("Release").join(helper_name),
                build.join("Debug").join(helper_name),
            ];
            let built_helper = candidates
                .into_iter()
                .find(|candidate| candidate.is_file());
            if let Some(built_helper) = built_helper {
                // OUT_DIR = target/<profile>/build/<pkg>/<hash>/out,
                // ancestors().nth(4) — каталог профиля рядом с бинарником.
                let profile_dir = out.ancestors().nth(4);
                let helper = profile_dir
                    .map(|dir| dir.join(helper_name))
                    .filter(|target| std::fs::copy(&built_helper, target).is_ok())
                    .unwrap_or(built_helper);
                println!(
                    "cargo:rustc-env=MEDIA54_PROJECTOR_HELPER={}",
                    helper.display()
                );
                if target_os == "windows" {
                    stage_windows_qt(&helper);
                } else if target_os == "linux" {
                    stage_linux_helper(&helper);
                }
            } else {
                println!(
                    "cargo:warning=Qt6 projector helper build succeeded but {helper_name} was not found"
                );
            }
        } else {
            println!("cargo:warning=Qt6 projector helper build failed");
        }
    } else {
        println!("cargo:warning=Qt6 projector helper was not built; install Qt6 + CMake or set MEDIA54_PROJECTOR_HELPER");
    }
}
