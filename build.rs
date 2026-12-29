fn main() {
    // The icon of both programs in the file manager and on the taskbar. Nothing else depends on it, so where the
    // tool for it is missing the build goes on.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        if let Err(e) = winresource::WindowsResource::new().set_icon("assets/icon.ico").compile() {
            println!("cargo:warning=built without an icon: {e}");
        }
    }
    // One look on every system, so that what was checked on one is what people get on the others.
    #[cfg(feature = "gui")]
    slint_build::compile_with_config("ui/window.slint", slint_build::CompilerConfiguration::new().with_style("fluent".into())).expect("ui/window.slint");
}
