use littlevanguard::{
    Game, Input, PANEL_HEIGHT, Save, Screen, WIDTH,
    audio::{BANK_MAX_BYTES, Mixer},
    render,
};

static mut GAME: Game = Game::new(Save::EMPTY);
static mut PIXELS: [[u16; WIDTH]; PANEL_HEIGHT] = [[0; WIDTH]; PANEL_HEIGHT];
static mut STORE: [u8; 16] = [0; 16];
static mut MIXER: Mixer = Mixer::new();
static mut BANK: [u8; BANK_MAX_BYTES] = [0; BANK_MAX_BYTES];
static mut BANK_LEN: usize = 0;
static mut PCM: [i16; 1024] = [0; 1024];

#[unsafe(no_mangle)]
pub extern "C" fn save_address() -> *mut u8 {
    (&raw mut STORE).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn reset() {
    unsafe {
        GAME = Game::new(Save::decode(&*(&raw const STORE)).unwrap_or(Save::EMPTY));
        MIXER = Mixer::new();
        if BANK_LEN != 0 {
            let bank = core::slice::from_raw_parts((&raw const BANK).cast(), BANK_LEN);
            (&mut *(&raw mut MIXER)).set_bank(bank);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn update(held: u16, pressed: u16) -> u32 {
    // The web adapter is single-threaded. These references end before return.
    unsafe {
        let game = &mut *(&raw mut GAME);
        let mixer = &mut *(&raw mut MIXER);
        game.step(Input { held, pressed });
        mixer.scene(game.track());
        mixer.cue(game.take_audio());
        STORE = game.save.encode();
        u32::from(game.screen == Screen::Exit)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn draw() -> *const u16 {
    unsafe {
        for (y, line) in (&mut *(&raw mut PIXELS)).iter_mut().enumerate() {
            render::panel_row(&*(&raw const GAME), y, line);
        }
    }
    (&raw const PIXELS).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn sound(frames: u32) -> *const i16 {
    unsafe {
        let output = &mut *(&raw mut PCM);
        (&mut *(&raw mut MIXER)).render(&mut output[..(frames as usize).min(1024)]);
    }
    (&raw const PCM).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn bank_address() -> *mut u8 {
    (&raw mut BANK).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn mount_bank(length: usize) -> bool {
    unsafe {
        if length > BANK_MAX_BYTES || BANK_LEN != 0 {
            return false;
        }
        // The JS adapter populates this private storage once, before mounting.
        let bank = core::slice::from_raw_parts((&raw const BANK).cast(), length);
        if (&mut *(&raw mut MIXER)).set_bank(bank) {
            BANK_LEN = length;
            return true;
        }
        false
    }
}
