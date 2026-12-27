//! Build script for the C ABI library.

fn main() {
    // Give the macOS library an `@rpath` install name. Without one the linker records the
    // absolute path of the build directory (a CI runner's), and anything linked against the
    // released `libcavs_sdk.dylib` (a Go program, an Unreal module) fails to load it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/libcavs_sdk.dylib");
    }
}
