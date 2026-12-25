fn main() {
    #[cfg(windows)]
    {
        let version = env!("CARGO_PKG_VERSION");
        let numbers = version.replace('.', ",");
        let output =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("engine.rc");
        std::fs::write(
            &output,
            format!(
                r#"1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "080404B0"
        BEGIN
            VALUE "FileDescription", "XHIM Engine"
            VALUE "FileVersion", "{version}.0"
            VALUE "ProductName", "XHIM"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0804, 1200
    END
END"#
            ),
        )
        .unwrap();
        embed_resource::compile(output, embed_resource::NONE)
            .manifest_required()
            .expect("compile engine version information");
    }
}
