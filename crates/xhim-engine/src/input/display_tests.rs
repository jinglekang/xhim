//! Offset contracts only: no exported model or candidate ranking is involved.
use super::*;
use xhim_core::Candidate;

#[test]
fn display_offsets_keep_astral_and_combining_prefixes_out_of_tsf_units() {
    let mut edit = Preedit::default();
    assert!(edit.replace(0..0, "aabbccdd"));
    let mut prefix = Composition::default();
    prefix.active = 0..4;
    prefix.code = "aabb".into();
    prefix.suffix_parts = vec!["ccdd".into()];
    prefix.items = vec![Candidate {
        text: "行𠮷🙂e\u{301}".into(),
        parts: vec!["aabb".into()],
        syllables: vec![0..2, 2..4],
        kind: "prefix",
        cost: 0.,
    }]
    .into();
    assert!(edit.lock(&prefix, 0));

    let mut suffix = Composition::default();
    suffix.active = 4..8;
    suffix.items = vec![Candidate {
        text: "测试".into(),
        parts: vec!["ccdd".into()],
        syllables: vec![0..2, 2..4],
        kind: "exact",
        cost: 0.,
    }]
    .into();
    let display = Display::new(&edit, &suffix, 0);
    assert_eq!(display.text, "行𠮷🙂e\u{301}cc'dd");
    // Five Unicode scalars, seven UTF-16 units, fourteen UTF-8 bytes.
    for (raw, bytes, utf16) in [
        (4..4, 14..14, 7..7),
        (8..8, 19..19, 12..12),
        (0..4, 0..14, 0..7),
        (4..6, 14..16, 7..9),
        (6..6, 16..16, 9..9),   // caret before the separator
        (6..8, 17..19, 10..12), // selection excludes the separator
        (4..8, 14..19, 7..12),
    ] {
        assert_eq!(display.byte_selection(raw.clone()), bytes);
        assert_eq!(display.selection(raw), utf16);
    }
    for start in 0..=8 {
        for end in start..=8 {
            let bytes = display.byte_selection(start..end);
            assert!(display.text.get(bytes).is_some());
        }
    }
    // Editing inside the locked prefix exposes ASCII keys again.
    assert!(edit.select(2..2));
    let editable = Display::new(&edit, &suffix, 0);
    assert!(editable.text.is_ascii());
    for raw in [0..0, 2..4, 6..8, 8..8] {
        assert_eq!(
            editable.byte_selection(raw.clone()),
            editable.selection(raw)
        );
    }
}
