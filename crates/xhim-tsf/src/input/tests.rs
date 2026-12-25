use super::*;
#[test]
fn pass_through_and_number_row() {
    let key = |vk: VIRTUAL_KEY, m, active| translate(vk.0 as usize, m, true, active);
    let plain = Modifiers::default;
    let shift = || Modifiers {
        shift: true,
        ..plain()
    };
    for vk in [
        VK_1, VK_ESCAPE, VK_BACK, VK_SPACE, VK_F2, VK_F3, VK_DECIMAL, VK_HOME, VK_UP, VK_DOWN,
    ] {
        assert_eq!(key(vk, plain(), None), None);
    }
    for vk in [VK_A, VK_C, VK_V, VK_TAB, VK_LEFT, VK_UP, VK_DOWN, VK_DELETE] {
        assert_eq!(
            key(
                vk,
                Modifiers {
                    ctrl: true,
                    ..plain()
                },
                Some(false)
            ),
            None
        );
        assert_eq!(
            key(
                vk,
                Modifiers {
                    other: true,
                    ..plain()
                },
                Some(false)
            ),
            None
        );
    }
    assert_eq!(
        key(
            VK_A,
            Modifiers {
                caps: true,
                ..plain()
            },
            None
        ),
        None
    );
    assert_eq!(key(VK_A, shift(), None), Some(Key::Type('A')));
    assert_eq!(key(VK_1, shift(), Some(false)), Some(Key::Type('!')));
    for (vk, next) in [(VK_UP, false), (VK_DOWN, true)] {
        assert_eq!(key(vk, plain(), Some(false)), Some(Key::Step(next)));
        assert_eq!(key(vk, plain(), Some(true)), Some(Key::Step(next)));
        assert_eq!(key(vk, shift(), Some(false)), None);
        assert_eq!(translate(vk.0 as usize, plain(), false, Some(false)), None);
    }
    assert_eq!(key(VK_SPACE, plain(), Some(false)), Some(Key::Confirm));
    assert_eq!(key(VK_1, plain(), Some(false)), Some(Key::Pick(0)));
    assert_eq!(key(VK_5, plain(), Some(false)), Some(Key::Pick(4)));
    assert_eq!(key(VK_NUMPAD1, plain(), Some(false)), Some(Key::Type('1')));
    assert_eq!(key(VK_OEM_2, shift(), Some(false)), Some(Key::Type('?')));
}

#[test]
fn punctuation_is_direct_in_chinese_and_passthrough_in_english() {
    for (vk, shift, ch) in [
        (VK_OEM_COMMA, false, ','),
        (VK_OEM_PERIOD, false, '.'),
        (VK_OEM_1, true, ':'),
        (VK_OEM_7, true, '"'),
        (VK_OEM_2, true, '?'),
        (VK_1, true, '!'),
        (VK_OEM_MINUS, true, '_'),
    ] {
        let translate_symbol = |enabled, active| {
            translate(
                vk.0 as usize,
                Modifiers {
                    shift,
                    ..Default::default()
                },
                enabled,
                active,
            )
        };
        assert_eq!(translate_symbol(true, None), Some(Key::Punctuation(ch)));
        assert_eq!(translate_symbol(true, Some(false)), Some(Key::Type(ch)));
        assert_eq!(translate_symbol(false, None), None);
        assert_eq!(
            translate(
                vk.0 as usize,
                Modifiers {
                    shift,
                    ctrl: true,
                    ..Default::default()
                },
                true,
                None
            ),
            None
        );
    }
}
