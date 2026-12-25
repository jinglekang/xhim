fn main() {
    println!("cargo::rustc-check-cfg=cfg(xhim_bundle)");
    #[cfg(windows)]
    {
        println!("cargo::rerun-if-changed=resources");
        println!("cargo::rerun-if-changed=../../resources/xhim.ico");
        let version = env!("CARGO_PKG_VERSION");
        let defines = [
            format!("XHIM_FILE_VERSION={},0", version.replace('.', ",")),
            format!(r#"XHIM_VERSION_STRING="{version}.0""#),
            format!(r#"XHIM_PRODUCT_VERSION="{version}""#),
        ];
        embed_resource::compile_for_everything("resources/icons.rc", &defines)
            .manifest_required()
            .expect("compile XHIM taskbar icons");
    }
    // COM finds these entry points by name. Keep them out of the MSVC import library.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for name in ["DllGetClassObject", "DllCanUnloadNow"] {
            println!("cargo::rustc-cdylib-link-arg=/EXPORT:{name},PRIVATE");
        }
    }
}
