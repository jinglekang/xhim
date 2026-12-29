fn main() {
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
        embed_resource::compile("resources/settings.rc", &defines)
            .manifest_required()
            .expect("compile XHIM settings resources");
    }
}
