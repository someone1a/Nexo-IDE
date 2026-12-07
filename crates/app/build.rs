use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-changed=../../assets/icons/nexo-preview.ico");
    if env::var_os("CARGO_FEATURE_DESKTOP").is_none()
        || env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
        || env::var("PROFILE").as_deref() != Ok("release")
    {
        return;
    }

    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let manifest =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory"));
    let icon = manifest
        .ancestors()
        .nth(2)
        .expect("repository directory")
        .join("assets/icons/nexo-preview.ico");
    let icon = icon.to_string_lossy().replace('\\', "/");
    let version = env!("CARGO_PKG_VERSION");
    let numeric = format!(
        "{},{},{},0",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    let source = output.join("nexo-preview.rc");
    let resource = output.join("nexo-preview.res");
    fs::write(
        &source,
        format!(
            r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEOS 0x00040004
FILETYPE 0x00000001
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "Nexo IDE Developer Preview"
            VALUE "FileVersion", "{version}"
            VALUE "ProductName", "Nexo IDE Developer Preview"
            VALUE "ProductVersion", "{version}"
            VALUE "OriginalFilename", "nexo-app.exe"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
        ),
    )
    .expect("write Windows resources");
    let status = Command::new(env::var_os("RC").unwrap_or_else(|| "rc.exe".into()))
        .args(["/nologo", "/c", "65001", "/fo"])
        .arg(&resource)
        .arg(&source)
        .status()
        .expect("run Windows SDK rc.exe from the Visual Studio Developer PowerShell or set RC");
    assert!(
        status.success(),
        "Windows resource compiler failed: {status}"
    );
    println!("cargo:rustc-link-arg-bin=nexo-app={}", resource.display());
}
