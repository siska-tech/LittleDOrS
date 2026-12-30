// SPDX-License-Identifier: Apache-2.0
use example_sim::{Card, Device, key};
use littledors_kit::App;
use samples::{audio::Audio, drawing::Drawing, input::Input, stars::Stars, storage::Storage, template::Game};

/// Runs, draws, makes no wrong request, and ends with Esc.
fn smoke<A: App>(app: A) {
    let mut device = Device::start(app, Card::default());
    device.run_ms(2000);
    assert!(device.frames() > 0);
    assert!(device.screen().iter().any(|b| *b != 0));
    device.hold(key::ESC, 60);
    device.run_ms(500);
    assert_eq!(device.status, 0, "Esc ends the sample");
    assert_eq!(device.errors(), []);
    device.stop();
}

#[test]
fn every_sample_starts_and_ends() {
    smoke(Drawing::new());
    smoke(Input::new());
    smoke(Audio::new());
    smoke(Storage::new());
    smoke(Game::new());
    smoke(Stars::new());
}

#[test]
fn can_be_stopped_at_any_time() {
    for ms in 0..60 {
        let mut device = Device::start(Drawing::new(), Card::default());
        device.run_ms(ms);
        device.stop();
    }
}

#[test]
fn sound_has_no_gaps() {
    let mut device = Device::start(Audio::new(), Card::default());
    device.run_ms(3000);
    let sound = device.sound();
    let loud = sound.iter().filter(|s| s[0].unsigned_abs() > 500).count();
    assert!(loud > sound.len() / 4, "{loud} of {}", sound.len());
    device.stop();
}

#[test]
fn the_counter_survives_a_restart() {
    let mut device = Device::start(Storage::new(), Card::default());
    for _ in 0..3 {
        device.hold(key::UP, 50);
    }
    device.hold(key::SPACE, 50);
    // Esc while it is still saving: the file is finished first.
    device.hold(key::ESC, 50);
    device.run_ms(1000);
    assert_eq!(device.status, 0);
    let card = device.stop();
    assert_eq!(card.files.keys().collect::<Vec<_>>(), ["/sd/data/COUNTER.TXT"]);
    assert_eq!(samples::storage::decode(&card.files["/sd/data/COUNTER.TXT"]), Some(3));

    // Save again over the old file.
    let mut device = Device::start(Storage::new(), card);
    device.hold(key::UP, 50);
    device.hold(key::SPACE, 50);
    device.run_ms(1000);
    let card = device.stop();
    assert_eq!(samples::storage::decode(&card.files["/sd/data/COUNTER.TXT"]), Some(4));
    assert_eq!(card.files.len(), 1);
}

/// Stopped at every moment of a save, one complete version can be read.
#[test]
fn a_stopped_save_keeps_one_version() {
    let mut first = Device::start(Storage::new(), Card::default());
    first.hold(key::UP, 50);
    first.hold(key::SPACE, 50);
    first.run_ms(1000);
    let card = first.stop();
    for ms in 0..120 {
        let mut device = Device::start(Storage::new(), card.clone());
        device.hold(key::UP, 50);
        device.key(key::SPACE, true);
        device.run_ms(ms);
        let card = device.stop();
        let mut again = Device::start(Storage::new(), card);
        again.hold(key::UP, 50);
        again.hold(key::SPACE, 50);
        again.run_ms(1000);
        let count = samples::storage::decode(&again.stop().files["/sd/data/COUNTER.TXT"]);
        assert!(matches!(count, Some(2 | 3)), "after {ms} ms: {count:?}");
    }
}

#[test]
fn a_locked_card_is_no_disaster() {
    let mut device = Device::start(Storage::new(), Card { read_only: true, ..Card::default() });
    device.hold(key::UP, 50);
    device.hold(key::SPACE, 50);
    device.run_ms(500);
    assert_eq!(device.status, littledors_sdk::CONTINUE);
    assert!(device.stop().files.is_empty());
}
