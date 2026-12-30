use littledors_sdk::input::*;

fn event(kind: u8, source: u8, generation: u32, code: u16, modifiers: u8, flags: u8) -> Event {
    Event {
        kind,
        source,
        source_generation: generation,
        focus_generation: 7,
        code,
        modifiers,
        flags,
    }
}

#[test]
fn input_1_golden_and_namespace_validation() {
    let golden = [
        1,
        0,
        KEY,
        USB,
        4,
        3,
        2,
        1,
        7,
        0,
        0,
        0,
        0x87,
        0,
        0x22,
        USAGE | DOWN,
    ];
    assert_eq!(
        Event::decode(golden, 7),
        Some(event(KEY, USB, 0x01020304, 0x87, 0x22, USAGE | DOWN))
    );
    assert_eq!(Event::decode(golden, 6), None);
    for flags in [
        0,
        DOWN,
        USAGE | NATIVE,
        NATIVE | TRANSLATED,
        REPEAT | USAGE,
        DOWN | REPEAT | TRANSLATED,
    ] {
        let mut changed = golden;
        changed[15] = flags;
        assert_eq!(Event::decode(changed, 7), None, "{flags}");
    }
    assert!(Event::decode([1, 0, RESET, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0], 7).is_some());
}

#[test]
fn boot_report_us_jis_actions_and_resynchronization() {
    let cases = [
        (0x1f, 2, '@', '"'),
        (0x2e, 0, '=', '^'),
        (0x2f, 2, '{', '`'),
        (0x32, 2, '|', '|'),
        (0x33, 2, ':', '+'),
        (0x34, 0, '\'', ':'),
        (0x36, 2, '<', '<'),
    ];
    for (layout, idx) in [(Layout::Us, 0), (Layout::Jis, 1)] {
        let mut map = Keymap::new(layout, 7);
        map.event(event(CONNECT, USB, 1, 0, 0, 0), 0);
        for (code, mods, us, jis) in cases {
            let key = event(KEY, USB, 1, code, mods, USAGE | DOWN);
            assert_eq!(map.event(key, 0), Some(Action::Character([us, jis][idx])));
            assert_eq!(
                map.event(
                    Event {
                        flags: USAGE,
                        ..key
                    },
                    1
                ),
                None
            );
            assert_eq!(map.tick(600), None);
        }
        assert_eq!(
            map.event(event(KEY, USB, 1, 0x39, 0, USAGE | DOWN), 0),
            None
        );
        assert_eq!(
            map.event(event(KEY, USB, 1, 4, 0, USAGE | DOWN), 0),
            Some(Action::Character('A'))
        );
        assert_eq!(map.tick(399), None);
        assert_eq!(map.tick(400), Some(Action::Character('A')));
        assert_eq!(map.tick(449), None);
        assert_eq!(map.tick(900), Some(Action::Character('A')));
        assert_eq!(map.tick(901), None);
        let chord = event(KEY, USB, 1, 4, 1, USAGE | DOWN);
        assert_eq!(
            map.event(chord, 902),
            Some(Action::Chord {
                code: 4,
                modifiers: 1
            })
        );
        assert_eq!(map.tick(1500), None);
        assert_eq!(
            map.event(event(RESET, 0, 0, 0, 0, 0), 1600),
            Some(Action::Reset)
        );
        map.event(event(CONNECT, USB, 2, 0, 0, 0), 1800);
        assert_eq!(
            map.event(event(KEY, USB, 1, 4, 0, USAGE | DOWN), 1850),
            None
        );
        let new = event(KEY, USB, 2, 4, 0, USAGE | DOWN);
        assert_eq!(
            map.event(
                Event {
                    focus_generation: 6,
                    ..new
                },
                1900
            ),
            None
        );
        assert_eq!(map.event(new, 1900), Some(Action::Character('a')));
    }
}

#[test]
fn khd_repeat_needs_a_press_and_pulse_never_repeats() {
    let mut map = Keymap::new(Layout::Jis, 7);
    map.event(event(CONNECT, KHD1, 1, 0, 0, 0), 0);
    let press = event(KEY, KHD1, 1, 4, 2, USAGE | DOWN);
    let repeat = Event {
        flags: press.flags | REPEAT,
        ..press
    };
    assert_eq!(map.event(repeat, 0), None);
    assert_eq!(map.event(press, 0), Some(Action::Character('A')));
    assert_eq!(map.tick(400), None);
    assert_eq!(map.event(repeat, 500), Some(Action::Character('A')));
    assert_eq!(
        map.event(event(DISCONNECT, KHD1, 1, 0, 0, 0), 600),
        Some(Action::Reset)
    );
    assert_eq!(map.event(repeat, 700), None);
    map.event(event(CONNECT, KHD1, 2, 0, 0, 0), 800);
    assert_eq!(
        map.event(
            Event {
                source_generation: 2,
                ..repeat
            },
            900
        ),
        None
    );

    let mut map = Keymap::new(Layout::Us, 7);
    map.event(event(CONNECT, PICOCALC, 1, 0, 0, 0), 0);
    assert_eq!(
        map.event(
            event(KEY, PICOCALC, 1, u16::from(b'A'), 0, DOWN | TRANSLATED),
            0
        ),
        Some(Action::Character('A'))
    );
    assert_eq!(map.tick(1200), None);
}
