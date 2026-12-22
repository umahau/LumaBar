use std::path::PathBuf;
use std::process::Command;

#[cfg(windows)]
fn find_vcvars64() -> Option<PathBuf> {
    if let Some(vc_install_dir) = std::env::var_os("VCINSTALLDIR") {
        let path = PathBuf::from(vc_install_dir)
            .join("Auxiliary")
            .join("Build")
            .join("vcvars64.bat");
        if path.is_file() {
            return Some(path);
        }
    }

    let vswhere = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"))
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    if !vswhere.is_file() {
        return None;
    }

    let output = Command::new(vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let installation = String::from_utf8_lossy(&output.stdout);
    let installation = installation.trim();
    if installation.is_empty() {
        return None;
    }
    let path = PathBuf::from(installation)
        .join("VC")
        .join("Auxiliary")
        .join("Build")
        .join("vcvars64.bat");
    path.is_file().then_some(path)
}

#[cfg(windows)]
fn build_native_tap() {
    use std::os::windows::process::CommandExt;

    let manifest_dir =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR 未设置"));
    let native_dir = manifest_dir.join("native");
    let build_dir = native_dir.join("build");
    let dll_path = native_dir.join("bin").join("lumabar-xaml-tap.dll");
    let vcvars =
        find_vcvars64().expect("未找到 Visual Studio vcvars64.bat，请确认已安装 MSVC C++ 工具链");

    // raw_arg 原样传递整条命令，避免 Rust 默认参数转义破坏 cmd 的引号规则。
    let command = format!(
        "\"call \"{}\" >nul && cmake -S \"{}\" -B \"{}\" -G Ninja -DCMAKE_BUILD_TYPE=Release -DLUMABAR_TAP_SUFFIX= && cmake --build \"{}\" --target lumabar_xaml_tap\"",
        vcvars.display(),
        native_dir.display(),
        build_dir.display(),
        build_dir.display()
    );
    let status = Command::new("cmd.exe")
        .raw_arg("/D /S /C ")
        .raw_arg(command)
        .status()
        .expect("启动原生 TAP DLL 构建失败");
    if !status.success() {
        panic!("原生 TAP DLL 构建失败，退出码: {:?}", status.code());
    }
    if !dll_path.is_file() {
        panic!("原生 TAP DLL 构建完成但未找到: {}", dll_path.display());
    }
}

fn main() {
    println!("cargo:rerun-if-changed=assets/lumabar.rc");
    println!("cargo:rerun-if-changed=assets/lumabar.ico");
    for path in [
        "native/CMakeLists.txt",
        "native/xaml-tap/dllmain.cpp",
        "native/xaml-tap/session.hpp",
        "native/xaml-tap/simplefactory.hpp",
        "native/xaml-tap/tapsite.cpp",
        "native/xaml-tap/tapsite.hpp",
        "native/xaml-tap/visualtreelogger.cpp",
        "native/xaml-tap/visualtreelogger.hpp",
        "native/xaml-tap/xaml-tap.def",
        "native/bin/lumabar-xaml-tap.dll",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    embed_resource::compile("assets/lumabar.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();

    #[cfg(windows)]
    {
        build_native_tap();
        // D3D11/DXGI 只用于屏幕采样诊断，延迟加载可避免常驻界面白占图形栈内存。
        println!("cargo:rustc-link-arg=/DELAYLOAD:d3d11.dll");
        println!("cargo:rustc-link-arg=/DELAYLOAD:dxgi.dll");
        println!("cargo:rustc-link-lib=delayimp");
    }
}
