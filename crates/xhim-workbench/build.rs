#[path = "../../resources/icon.rs"]
mod icon;
use std::{env, fs, path::PathBuf};

fn main() {
    const ICON: &str = "../../resources/xhim.ico";
    println!("cargo::rerun-if-changed={ICON}");

    println!("cargo::rerun-if-changed=../../resources/icon.rs");
    let ico = fs::read(ICON).expect("read XHIM icon");
    let png = icon::png(&ico);
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("xhim.png"), png).expect("write workbench logo");

    #[cfg(windows)]
    {
        println!("cargo::rerun-if-changed=resources");
        embed_resource::compile_for_everything("resources/workbench.rc", embed_resource::NONE)
            .manifest_required()
            .expect("compile workbench application icon");
    }
}
