fn main() {
    #[cfg(windows)]
    {
        println!("cargo::rerun-if-changed=resources");
        embed_resource::compile_for_everything("resources/icons.rc", embed_resource::NONE)
            .manifest_required()
            .expect("compile XHIM taskbar icons");
    }
    // COM finds these entry points by name. Keep them out of the MSVC import library.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for name in [
            "DllGetClassObject",
            "DllCanUnloadNow",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            println!("cargo::rustc-cdylib-link-arg=/EXPORT:{name},PRIVATE");
        }
    }
}
