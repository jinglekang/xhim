/// Share the 128 px PNG frame between CPUI and the Fcitx icon theme.
pub fn png(ico: &[u8]) -> &[u8] {
    let [0, 0, 1, 0, lo, hi, data @ ..] = ico else {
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
    png
}
