//! libaom-sys asks for the static C runtime, and everything else uses the shared one. Two of
//! them in one program would each have their own heap. The app does the same for itself.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && !features.split(',').any(|f| f == "crt-static")
    {
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:libcmt");
    }
}
