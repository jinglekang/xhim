fn main() {
    println!("cargo::rerun-if-changed=../../resources/xhim.ico");
    #[cfg(windows)]
    {
        println!("cargo::rerun-if-changed=resources");
        embed_resource::compile_for_everything("resources/workbench.rc", embed_resource::NONE)
            .manifest_required()
            .expect("compile workbench application icon");
    }
}
