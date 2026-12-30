//! APP-15 SD apps in the System Manager (host model; no card, Core or
//! device is exercised here). The Core side (RUN of a plain /sd XAP as a
//! RAM capsule) is existing behaviour, see SYSTEM-MANAGER-INTEGRATION.md.
use host_sim::*;
use littledors_runtime::launch::Request;
use littledors_sdk::launch as wire;
use stdapps::launcher::{Launcher, View};
use stdapps::ui::{Key, Lang, Theme};

/// An LDM1 app header for ABI `major.minor`, kind 1 (app) or 2 (service).
fn xap(kind: u8, major: u8, minor: u8) -> Vec<u8> {
    let mut b = b"LDM1\x01\x00\x40\x00".to_vec();
    b.extend_from_slice(&[1, kind, major, minor]);
    b.resize(4096, 0);
    b
}

/// Product-like internal media (no Border Guard inside) plus a card.
fn media(card: bool) -> MemFs {
    let mut fs = MemFs::product();
    fs.remove_tree("/sd");
    fs.remove_tree("/bin/border.xap");
    if card {
        add_card(&mut fs);
    }
    fs.with_home("/bin/launcher.xap")
}

fn add_card(fs: &mut MemFs) {
    fs.mkdir_p("/sd");
    fs.mkdir_p("/sd/bin");
    fs.mkdir_p("/sd/assets");
    fs.file("/sd/bin/BORDER.XAP", &xap(1, 1, 0));
    fs.file(
        "/sd/bin/border.xai",
        "name=Border Guard\nname.ja=ボーダーガード\ncategory=games\ndesc=Arcade shooter (assets on SD)\nicon=game\n".as_bytes(),
    );
    // LZDM-compressed app: the header follows the 12-byte prefix.
    let mut lz = b"LZDM\x01\x01\x00\x00\x00\x10\x00\x00".to_vec();
    lz.extend_from_slice(&xap(1, 1, 0)[..64]);
    fs.file("/sd/bin/megademo.xap", &lz);
    fs.file("/sd/bin/calc.xap", &xap(1, 1, 0)); // same name as an internal app
    fs.file("/sd/bin/junk.xap", &[0; 512]); // not an LDM1 module
    fs.file("/sd/bin/future.xap", &xap(1, 2, 0)); // ABI major 2
    fs.file("/sd/bin/newer.xap", &xap(1, 1, 9)); // ABI minor newer than this SDK
    fs.file("/sd/bin/svc.xap", &xap(2, 1, 0)); // a service, not an app
    fs.file("/sd/bin/launcher.xap", &xap(1, 1, 0)); // hidden name: never listed
    fs.file("/sd/apps/x.ldp", &[0; 64]); // sealed packages are not scanned here
}

fn manager(fs: MemFs, face: &[u8], lang: Lang) -> Session<'_, Launcher> {
    Session::new(Launcher::new(), fs, face, lang, Theme::LIGHT)
}

fn select(s: &mut Session<'_, Launcher>, file: &str) {
    s.key(Key::F(2));
    for _ in 0..40 {
        if s.app.selected_key().as_str() == file {
            return;
        }
        s.key(Key::Right);
    }
    panic!("{file} not in the Apps view");
}

#[test]
fn sd_apps_join_the_internal_ones_with_origin_abi_check_and_no_shadowing() {
    let face = face(false);
    let mut fs = media(true);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let mut s = manager(fs, &face, Lang::En);
    assert_eq!(s.app.origin("border.xap"), Some(true));
    assert_eq!(s.app.origin("megademo.xap"), Some(true));
    assert_eq!(s.app.origin("calc.xap"), Some(false), "the internal app wins");
    for gone in ["junk.xap", "future.xap", "newer.xap", "svc.xap", "launcher.xap", "x.ldp"] {
        assert_eq!(s.app.origin(gone), None, "{gone} must not be listed");
    }
    assert_eq!(s.app.sd_counts(), (2, 4, 1));
    assert_eq!(s.app.display_name("border.xap", Lang::Ja), Some("ボーダーガード"));
    select(&mut s, "border.xap");
    s.screen.save("sd-apps-panel-en");
    s.key(Key::F(5));
    assert_eq!(s.app.view(), View::List);
    s.screen.save("sd-apps-list-en");
    // Launch: the Core is asked for the SD path, nothing is written.
    s.key(Key::Esc);
    select(&mut s, "border.xap");
    s.key(Key::Enter);
    assert!(s.exited);
    let mut fs = s.into_fs();
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/sd/bin/border.xap"));
    // The game ends normally; the manager is back with the selection.
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let s = manager(fs, &face, Lang::En);
    assert_eq!(s.app.selected_key().as_str(), "border.xap");
    assert_eq!(s.app.message_text(Lang::En), "");
}

#[test]
fn without_a_card_the_internal_apps_are_unchanged() {
    let face = face(false);
    let with = {
        let mut fs = media(true);
        fs.next_app();
        manager(fs, &face, Lang::En)
    };
    let mut fs = media(false);
    fs.next_app();
    let s = manager(fs, &face, Lang::En);
    assert_eq!(s.app.sd_counts(), (0, 0, 0));
    assert_eq!(s.app.origin("border.xap"), None);
    for internal in ["calc.xap", "files.xap", "littwren.xap", "hello.xap", "mem.xap"] {
        assert_eq!(s.app.origin(internal), Some(false), "{internal}");
        assert_eq!(with.app.origin(internal), Some(false), "{internal} with a card");
    }
    // The card adds only the two valid SD apps.
    s.screen.save("sd-apps-none-en");
}

#[test]
fn a_pulled_card_fails_safely_and_a_reinserted_one_is_found_again() {
    let face = face(false);
    let mut fs = media(true);
    fs.next_app();
    let mut s = manager(fs, &face, Lang::Ja);
    select(&mut s, "border.xap");
    // The card is pulled while the manager is on screen, then Enter.
    s.fs.remove_tree("/sd");
    s.key(Key::Enter);
    assert!(s.exited, "the request is recorded; the Core finds no file");
    let mut fs = s.into_fs();
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/sd/bin/border.xap"));
    assert!(fs.start_failed(wire::NOT_FOUND));
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let s = manager(fs, &face, Lang::Ja);
    assert!(s.app.message_text(Lang::Ja).contains("見つかりません"), "{}", s.app.message_text(Lang::Ja));
    assert_eq!(s.app.origin("border.xap"), None, "rescanned without the card");
    assert_eq!(s.app.origin("calc.xap"), Some(false));
    s.screen.save("sd-apps-pulled-ja");
    // Reinsert: the next manager start lists it again.
    let mut fs = s.into_fs();
    add_card(&mut fs);
    let s = manager(fs, &face, Lang::Ja);
    assert_eq!(s.app.origin("border.xap"), Some(true));
}

#[test]
fn missing_game_assets_end_with_a_specific_safe_message() {
    let face = face(false);
    let mut fs = media(true);
    fs.next_app();
    let mut s = manager(fs, &face, Lang::En);
    select(&mut s, "border.xap");
    s.key(Key::Enter);
    let mut fs = s.into_fs();
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/sd/bin/border.xap"));
    // Border Guard found neither /assets nor /sd/assets: status NOT_FOUND (-7).
    assert_eq!(fs.exit_app(littledors_sdk::NOT_FOUND), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let s = manager(fs, &face, Lang::En);
    assert_eq!(s.app.message_text(Lang::En), "A file the app needs is missing");
    s.screen.save("sd-apps-missing-assets-en");
}

/// One second passes with the manager on screen.
fn second(s: &mut Session<'_, Launcher>) {
    s.fs.now += 1000;
    s.settle();
}

#[test]
fn a_card_mounted_after_the_manager_started_appears_without_a_key() {
    let face = face(false);
    let mut fs = media(false);
    fs.next_app();
    let mut s = manager(fs, &face, Lang::En);
    select(&mut s, "files.xap");
    assert_eq!(s.app.origin("border.xap"), None);
    second(&mut s);
    assert_eq!(s.app.sd_counts(), (0, 0, 0), "still no card");
    add_card(&mut s.fs);
    s.settle(); // within the same second: not asked yet
    second(&mut s);
    assert_eq!(s.app.origin("border.xap"), Some(true));
    assert_eq!(s.app.sd_counts(), (2, 4, 1));
    assert_eq!(s.app.selected_key().as_str(), "files.xap", "the selection stays");
    s.screen.save("sd-apps-late-mount-en");
    // Pulled again: the SD apps leave, the internal ones stay.
    s.fs.remove_tree("/sd");
    second(&mut s);
    assert_eq!(s.app.origin("border.xap"), None);
    assert_eq!(s.app.origin("calc.xap"), Some(false));
    assert_eq!(s.app.selected_key().as_str(), "files.xap");
    // The list view follows too.
    s.key(Key::F(5));
    add_card(&mut s.fs);
    second(&mut s);
    assert_eq!(s.app.origin("megademo.xap"), Some(true));
}

#[test]
fn a_late_card_restores_the_selection_saved_on_an_sd_app() {
    let face = face(false);
    let mut fs = media(true);
    fs.next_app();
    let mut s = manager(fs, &face, Lang::En);
    select(&mut s, "border.xap");
    s.key(Key::Enter);
    let mut fs = s.into_fs();
    assert_eq!(fs.exit_app(0), Request::Exec);
    fs.next_app();
    // The card is being mounted again when the manager comes back.
    fs.remove_tree("/sd");
    assert_eq!(fs.exit_app(0), Request::Exec);
    fs.next_app();
    let mut s = manager(fs, &face, Lang::En);
    assert_ne!(s.app.selected_key().as_str(), "border.xap");
    add_card(&mut s.fs);
    second(&mut s);
    assert_eq!(s.app.selected_key().as_str(), "border.xap");
}

#[test]
fn enter_after_the_selected_app_left_with_its_card_starts_nothing() {
    let face = face(false);
    for list in [false, true] {
        let mut fs = media(true);
        fs.next_app();
        let mut s = manager(fs, &face, Lang::En);
        select(&mut s, "border.xap");
        if list {
            s.key(Key::F(5));
            while s.app.selected_key().as_str() != "border.xap" {
                s.key(Key::Down);
            }
        }
        // Pulled and put back without a key: the selection returns.
        s.fs.remove_tree("/sd");
        second(&mut s);
        assert_ne!(s.app.selected_key().as_str(), "border.xap");
        assert_eq!(s.app.message_text(Lang::En), "App not found");
        add_card(&mut s.fs);
        second(&mut s);
        assert_eq!(s.app.selected_key().as_str(), "border.xap", "list {list}");
        assert_eq!(s.app.message_text(Lang::En), "");
        // Pulled again, and the Enter meant for the game comes late.
        s.fs.remove_tree("/sd");
        second(&mut s);
        s.key(Key::Enter);
        assert!(!s.exited, "nothing starts, list {list}");
        // The user has seen it: the next Enter starts the app on screen.
        s.key(Key::Enter);
        assert!(s.exited);
    }
}

#[test]
fn a_move_after_the_selected_app_left_acts_at_once() {
    let face = face(false);
    let mut fs = media(true);
    fs.next_app();
    let mut s = manager(fs, &face, Lang::En);
    select(&mut s, "border.xap");
    s.fs.remove_tree("/sd");
    second(&mut s);
    s.key(Key::Home);
    select(&mut s, "calc.xap");
    assert_eq!(s.app.message_text(Lang::En), "");
    s.key(Key::Enter);
    assert!(s.exited);
}
