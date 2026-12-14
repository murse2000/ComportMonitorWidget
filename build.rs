use std::path::Path;
use winresource::VersionInfo;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=app.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    res.set_manifest_file("app.manifest");
    res.set_language(0x0409);
    if Path::new("assets/app.ico").exists() {
        res.set_icon("assets/app.ico");
    }

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts = version.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    let major = parts.next().unwrap_or(0) & 0xffff;
    let minor = parts.next().unwrap_or(0) & 0xffff;
    let patch = parts.next().unwrap_or(0) & 0xffff;
    let packed = (major << 48) | (minor << 32) | (patch << 16);
    res.set_version_info(VersionInfo::FILEVERSION, packed);
    res.set_version_info(VersionInfo::PRODUCTVERSION, packed);
    res.set("FileDescription", "COM Port Monitor Widget");
    res.set("ProductName", "COM 포트 모니터");
    res.set("OriginalFilename", "ComportMonitorWidget.exe");
    res.set("FileVersion", &format!("{major}.{minor}.{patch}"));
    res.set("ProductVersion", &format!("{major}.{minor}.{patch}"));
    res.compile().expect("failed to compile Windows resources");
}
