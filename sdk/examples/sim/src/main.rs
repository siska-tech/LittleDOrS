// SPDX-License-Identifier: Apache-2.0
//! `sim SAMPLE [SCRIPT]` writes `SAMPLE.png` and `SAMPLE.wav` to the folder
//! `target/sim`. SCRIPT is a list of words: `500` runs for 500 ms, `right`
//! presses a key, `right:800` holds it for 800 ms, `shot` writes one more
//! picture.
use example_sim::{Card, Device, W, key, png, wav};
use littledors_kit::App;

fn run<A: App>(name: &str, app: A, script: &[String]) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/sim");
    std::fs::create_dir_all(&dir).unwrap();
    let mut device = Device::start(app, Card::default());
    let mut shots = 0;
    let mut shot = |device: &Device<A>| {
        let file = dir.join(if shots == 0 { format!("{name}.png") } else { format!("{name}-{shots}.png") });
        std::fs::write(&file, png(&device.screen(), W)).unwrap();
        println!("{}", file.display());
        shots += 1;
    };
    for word in script {
        let (what, ms) = word.split_once(':').unwrap_or((word, "60"));
        let code = match what {
            "left" => key::LEFT,
            "right" => key::RIGHT,
            "up" => key::UP,
            "down" => key::DOWN,
            "space" => key::SPACE,
            "x" => u16::from(b'x'),
            "esc" => key::ESC,
            "shot" => {
                shot(&device);
                continue;
            }
            time => {
                device.run_ms(time.parse().unwrap_or_else(|_| panic!("unknown word {word}")));
                continue;
            }
        };
        device.hold(code, ms.parse().expect("milliseconds"));
    }
    shot(&device);
    std::fs::write(dir.join(format!("{name}.wav")), wav(&device.sound())).unwrap();
    println!("status {:#x}, {} pictures, refused requests {:?}", device.status, device.frames(), device.errors());
    device.stop();
}

fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_default();
    let mut script: Vec<String> = args.collect();
    if script.is_empty() {
        script.push("1000".into());
    }
    match name.as_str() {
        "drawing" => run(&name, samples::drawing::Drawing::new(), &script),
        "input" => run(&name, samples::input::Input::new(), &script),
        "audio" => run(&name, samples::audio::Audio::new(), &script),
        "storage" => run(&name, samples::storage::Storage::new(), &script),
        "template" => run(&name, samples::template::Game::new(), &script),
        "stars" => run(&name, samples::stars::Stars::new(), &script),
        _ => {
            eprintln!("sim drawing|input|audio|storage|template|stars [500|right|right:800|shot]...");
            std::process::exit(2);
        }
    }
}
