//! Windows executable icon and version info, so a zipped `Duplex.exe` shows
//! the app icon and "Duplex" in Explorer instead of Cargo's defaults.
//! No-op on other platforms (bundling there owns the icon).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/duplex.ico");
    embed_windows_resources();
    use_one_c_runtime();
}

// libaom-sys asks for the static C runtime, and everything else uses the shared one. Two of
// them in one program would each have their own heap.
fn use_one_c_runtime() {
    use std::env;
    let features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && !features.split(',').any(|f| f == "crt-static")
    {
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:libcmt");
    }
}

// Decides by target, not host: a build script runs on the host, so
// `cfg(windows)` here would mean the host and break cross-compilation.
fn embed_windows_resources() {
    use std::{env, fs, path::PathBuf};
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into());
    let mut file_version: Vec<u32> = version
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap_or(0)
        })
        .collect();
    file_version.resize(4, 0);
    let file_version = file_version[..4]
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");

    let icon = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("assets/duplex.ico");
    let icon = icon.display().to_string().replace('\\', r"\\");

    let rc = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {file_version}
PRODUCTVERSION {file_version}
FILEFLAGSMASK 0x3f
FILEFLAGS 0x0
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Duplex"
            VALUE "FileDescription", "Duplex"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "Duplex"
            VALUE "OriginalFilename", "Duplex.exe"
            VALUE "ProductName", "Duplex"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    );
    let rc_path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("duplex.rc");
    fs::write(&rc_path, rc).expect("write duplex.rc");

    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
