use std::{env, fs, path::PathBuf};

fn main() {
    const ICON: &str = "../../resources/xhim.ico";
    println!("cargo::rerun-if-changed={ICON}");

    // CPUI reads PNG. Reuse the 128 px frame of the Windows icon at all display scales.
    let ico = fs::read(ICON).expect("read XHIM icon");
    let [0, 0, 1, 0, lo, hi, data @ ..] = ico.as_slice() else {
        panic!("invalid XHIM icon header");
    };
    let count = u16::from_le_bytes([*lo, *hi]) as usize;
    let entries = data
        .as_chunks::<16>()
        .0
        .get(..count)
        .expect("truncated XHIM icon directory");
    let entry = entries
        .iter()
        .find(|e| e[..2] == [128, 128])
        .expect("missing 128 px XHIM icon");
    let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
    let start = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
    let png = ico
        .get(start..)
        .and_then(|frame| frame.get(..len))
        .expect("invalid XHIM icon frame range");
    assert!(
        png.starts_with(b"\x89PNG\r\n\x1a\n"),
        "expected PNG icon frame"
    );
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
