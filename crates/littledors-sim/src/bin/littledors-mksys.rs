use std::{borrow::Cow, env, fs, path::Path, process::ExitCode};

use littledors_runtime::{
    APP_BASE, APP_BYTES, COMPRESSED_MAGIC, COMPRESSED_PREFIX, HEADER, Kind, LoadPlan, Module,
    SERVICE_BASE, SERVICE_BYTES, lz4,
};
#[path = "mksys/image_builder.rs"]
mod image_builder;
use image_builder::ImageBuilder;

#[path = "mksys/flash_media.rs"]
mod flash_media;
use flash_media::{ASSET_END, ASSET_START, Board, XAP_START};

const GENERAL_BASE: u32 = SERVICE_BASE + 2 * SERVICE_BYTES as u32;
const EXPANDED_SHELL_BASE: u32 = 0x2007_a000;
const GENERAL_BYTES: usize = (EXPANDED_SHELL_BASE - GENERAL_BASE) as usize;

fn validate_picocalc_app(module: &Module<'_>, general: bool, path: &str) -> Result<(), String> {
    if module.kind != Kind::App {
        return Err(format!("expected PicoCalc XAP for {path}"));
    }
    if general && !module.relocatable {
        return Err(format!(
            "PicoCalc GENERAL requires a relocatable XAP for {path}"
        ));
    }
    let (base, capacity) = if general {
        (GENERAL_BASE, GENERAL_BYTES)
    } else {
        (APP_BASE, APP_BYTES)
    };
    module
        .load(&mut vec![0; capacity], base)
        .map_err(|error| format!("incompatible PicoCalc XAP for {path}: {error:?}"))?;
    Ok(())
}

// Validate against the canonical LDM1 form but install the original bytes.
fn module_bytes(stored: &[u8]) -> Result<Cow<'_, [u8]>, String> {
    if !stored.starts_with(COMPRESSED_MAGIC) {
        return Ok(Cow::Borrowed(stored));
    }
    let (prefix, rest) = stored
        .split_first_chunk::<COMPRESSED_PREFIX>()
        .ok_or("truncated compressed module prefix")?;
    let (header, payload) = rest
        .split_first_chunk::<HEADER>()
        .ok_or("truncated compressed module header")?;
    let (plan, encoded) =
        LoadPlan::inspect_compressed(prefix, header, stored.len()).map_err(debug)?;
    let (mut block, table) = payload.split_at(encoded);
    let image_len = plan.data.end.next_multiple_of(4);
    if image_len > 360 * 1024 {
        return Err("compressed module image exceeds supported target capacity".into());
    }
    let mut raw = header.to_vec();
    raw.resize(HEADER + image_len, 0);
    lz4::decode(encoded, &mut raw[HEADER..], &mut [0; 512], |out| {
        let (source, remaining) = block
            .split_at_checked(out.len())
            .ok_or(littledors_runtime::Error::Read)?;
        out.copy_from_slice(source);
        block = remaining;
        Ok(())
    })
    .map_err(debug)?;
    raw.extend_from_slice(table);
    Ok(Cow::Owned(raw))
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    if let [flag, rest @ ..] = args.as_slice()
        && flag == "--validate-flash"
    {
        return flash_media::cli(rest);
    }
    if let [flag, rest @ ..] = args.as_slice()
        && flag == "--migrate-littlefs"
    {
        #[cfg(feature = "canonical-image")]
        return image_builder::canonical::migrate_cli(rest);
        #[cfg(not(feature = "canonical-image"))]
        {
            let _ = rest;
            return Err(image_builder::FEATURE_REQUIRED.into());
        }
    }
    let [profile, modules, output, options @ ..] = args.as_slice() else {
        return Err(
            "usage: littledors-mksys picocalc-rp2040|picocalc-rp2350|kagura-hd-rp2040|kagura-hd-rp2350|standalone|kagura|kagura-dev|xiao-pio-usb-dev|kagura-hd|kagura-hd-host|storage-dev MODULE_DIR OUTPUT [--canonical] [--board BOARD] [--memory-minimal|--memory-general|--memory-large-app] [--autoexec FILE] [--sd-msc] [--realtime XSV] [--shell SHELL] [--littwren XAP LWC_DIR] [--immutable ASSET_DIR] [--io FILE] [--storage XSV] [--install-xap APP] [--frame FILE] [--apps DIR] [--app-fixture PACKAGE] [--boot-fixture] [--stage4c-sd-ime EXTENT] [--oversize APP] [--megademo APP] [--psramdemo APP] [--external APP SERVICE | --device-reference APP SERVICE | --display-reference APP SERVICE | --graphics-demo APP SERVICE | --picocalc APP LCD KEYBOARD | --kagura-display APP GPU]".into(),
        );
    };
    let services = match profile.as_str() {
        "standalone" => {
            "SERVICE=/sys/counter.xsv\nSERVICE=/sys/usbcdc.xsv\nSERVICE=/sys/usbmsc.xsv\n"
        }
        "kagura" => "SERVICE=/sys/counter.xsv\n# XLINK target transport is pending\n",
        "picocalc-rp2040" | "picocalc-rp2350" | "kagura-hd-rp2040" | "kagura-hd-rp2350" => "",
        "kagura-dev" => "SERVICE=/sys/counter.xsv\nSERVICE=/sys/xlink.xsv\n",
        "xiao-pio-usb-dev" => {
            "SERVICE=/sys/usbhid.xsv\nSERVICE=/sys/usbcdc.xsv\nSERVICE=/sys/usbmsc.xsv\n"
        }
        "kagura-hd" => {
            "SERVICE=/sys/usbhid.xsv\nSERVICE=/sys/xlink.xsv\nSERVICE=/sys/usbcdc.xsv\nSERVICE=/sys/usbmsc.xsv\n"
        }
        "storage-dev" => "SERVICE=/sys/sdcard.xsv\nSERVICE=/sys/fatfs.xsv\n",
        "kagura-hd-host" => concat!(
            "SERVICE=/sys/kagurahd.xsv\n",
            "SERVICE=/sys/sdcard.xsv\n",
            "SERVICE=/sys/fatfs.xsv\n",
        ),
        _ => return Err("unknown system profile".into()),
    };
    let (canonical, options) = match options {
        [flag, rest @ ..] if flag == "--canonical" => (true, rest),
        _ => (false, options),
    };
    let (requested, options) = match options {
        [flag, board, rest @ ..] if flag == "--board" => (Some(board.as_str()), rest),
        _ => (None, options),
    };
    let board = Board::for_profile(profile, requested)?;
    let layout = littledors_storage::LAYOUT;
    board.check_layout(layout)?;
    let picocalc = matches!(profile.as_str(), "picocalc-rp2040" | "picocalc-rp2350");
    let kagura_display = matches!(profile.as_str(), "kagura-hd-rp2040" | "kagura-hd-rp2350");
    let physical = picocalc || kagura_display;
    let (usbfile, options) = match options {
        [rest @ .., flag, file] if flag == "--usbfile" && physical => (Some((file, flag)), rest),
        [rest @ .., flag, file]
            if flag == "--usbfile-xip" && matches!(profile.as_str(), "picocalc-rp2350" | "kagura-hd-rp2350") =>
        {
            (Some((file, flag)), rest)
        }
        [rest @ .., flag, file]
            if flag == "--usbfile-on-demand"
                && matches!(profile.as_str(), "picocalc-rp2350" | "kagura-hd-rp2350" | "kagura")
                && board.bytes == littledors_storage::flash_layout::PICO2_FLASH_BYTES =>
        {
            (Some((file, flag)), rest)
        }
        _ => (None, options),
    };
    let (sd_ime, options) = match options {
        [rest @ .., flag, file] if flag == "--stage4c-sd-ime" => (Some(file), rest),
        _ => (None, options),
    };
    let mut builder = ImageBuilder::new(canonical)?;
    for directory in ["/sys", "/bin", "/docs"] {
        builder.create_dir(directory)?;
    }
    if usbfile.is_some() {
        builder.create_dir("/data")?;
    }
    let (memory, options) = match options {
        [flag, rest @ ..] if flag == "--memory-minimal" => ("MEMORY=MINIMAL\n", rest),
        [flag, rest @ ..]
            if flag == "--memory-general"
                && matches!(profile.as_str(), "kagura" | "picocalc-rp2350") =>
        {
            ("MEMORY=GENERAL\n", rest)
        }
        [flag, ..] if flag == "--memory-general" => {
            return Err("MEMORY=GENERAL requires kagura or picocalc-rp2350".into());
        }
        [flag, rest @ ..] if flag == "--memory-large-app" && profile == "kagura" => {
            ("MEMORY=LARGE APP\n", rest)
        }
        _ => ("", options),
    };
    let large = memory == "MEMORY=LARGE APP\n";
    let expanded = large || memory == "MEMORY=GENERAL\n";
    let picocalc_general = picocalc && expanded;
    let services = if large { "" } else { services };
    let (autoexec, options) = match options {
        [flag, path, rest @ ..] if flag == "--autoexec" => {
            let script = fs::read(path).map_err(debug)?;
            if script.len() > 4096 || std::str::from_utf8(&script).is_err() {
                return Err("AUTOEXEC must be UTF-8 and at most 4096 bytes".into());
            }
            (Some(script), rest)
        }
        _ => (None, options),
    };
    let (sd_msc, options) = match options {
        [flag, rest @ ..] if flag == "--sd-msc" && profile == "storage-dev" => (true, rest),
        _ => (false, options),
    };
    let (realtime, options) = match options {
        [flag, path, rest @ ..] if flag == "--realtime" => {
            if picocalc_general {
                return Err("PicoCalc GENERAL does not support REALTIME".into());
            }
            let bytes = fs::read(path).map_err(debug)?;
            let unpacked = module_bytes(&bytes)?;
            let module = littledors_runtime::Module::parse(&unpacked).map_err(debug)?;
            if module.kind != littledors_runtime::Kind::Service || !module.relocatable {
                return Err("REALTIME requires a relocatable XSV".into());
            }
            builder.add_ctz_file("/sys/rt.xsv", &bytes)?;
            ("REALTIME=/sys/rt.xsv\n", rest)
        }
        _ => ("", options),
    };
    let (shell, options) = match options {
        [flag, shell, rest @ ..] if flag == "--shell" => (Some(Path::new(shell)), rest),
        _ => (None, options),
    };
    let (app_extent, options) = match options {
        [flag, app, lwc, rest @ ..] if flag == "--littwren" => {
            if memory != "MEMORY=GENERAL\n" || !realtime.is_empty() {
                return Err("Littwren requires MEMORY=GENERAL without REALTIME".into());
            }
            (
                add_littwren(&mut builder, board, Path::new(app), Path::new(lwc))?,
                rest,
            )
        }
        _ => (None, options),
    };
    let (asset_extent, options) = match options {
        [flag, dir, rest @ ..] if flag == "--immutable" => {
            if memory != "MEMORY=GENERAL\n"
                || littledors_storage::LAYOUT != littledors_storage::flash_layout::CORE_256K
            {
                return Err("immutable assets require the Pico 2 GENERAL legacy layout".into());
            }
            let extent = add_immutable(&mut builder, Path::new(dir))?;
            board.partition(
                ASSET_START,
                extent.len(),
                ASSET_START..ASSET_END,
                "immutable assets",
                littledors_storage::BLOCK_SIZE as u32,
            )?;
            (Some(extent), rest)
        }
        _ => (None, options),
    };
    let (io, options) = match options {
        [flag, file, rest @ ..] if flag == "--io" => (Some(fs::read(file).map_err(debug)?), rest),
        _ if profile == "kagura-hd" => (
            Some(b"IO 1\nXLINK UART 0 0 1\nUSBHID PIO_USB 0 6 7\nINPUT KAGURA_HD\n".to_vec()),
            options,
        ),
        _ if matches!(profile.as_str(), "storage-dev" | "kagura-hd-host") => (
            Some(b"IO 1\nSD SPI 0 18 19 16 17\nSD_DETECT GPIO 20\n".to_vec()),
            options,
        ),
        _ => (None, options),
    };
    if kagura_display && io.as_deref() != Some(b"IO 1\n") {
        return Err("KAGURA-HD requires the dedicated Host IO.SYS".into());
    }
    let (storage, options) = match options {
        [flag, file, rest @ ..] if flag == "--storage" && picocalc_general => {
            let bytes = fs::read(file).map_err(debug)?;
            let module = Module::parse(&bytes).map_err(debug)?;
            if module.kind != Kind::Service || !module.relocatable {
                return Err("PicoCalc GENERAL storage requires a relocatable RAM XSV".into());
            }
            module
                .load(&mut vec![0; littledors_runtime::SERVICE_BYTES], 0x2002_8000)
                .map_err(debug)?;
            builder.add_ctz_file("/sys/storage.xsv", &bytes)?;
            ("SERVICE=/sys/storage.xsv\n", rest)
        }
        _ => ("", options),
    };
    if picocalc {
        use littledors_runtime::{
            io_map::{Board, Map},
            resources::Id,
        };
        let input = io.as_deref().ok_or("PicoCalc requires --io")?;
        let reserved = [Id(littledors_sdk::resource::GPIO, 0)];
        let plan = Map::parse(Board::Pico, &reserved, input).map_err(debug)?;
        if !storage.is_empty()
            && (!matches!(plan.get(b"SD"), Some(littledors_runtime::io_map::Device::Spi { .. }))
                || !matches!(plan.get(b"SD_DETECT"), Some(littledors_runtime::io_map::Device::Gpio(_))))
        {
            return Err("PicoCalc storage requires SD SPI and SD_DETECT GPIO bindings".into());
        }
        // M4.5: the LCD XSV selects its transfer profile by binding name. The
        // compatibility names come first; the others are opt-in fast
        // candidates that must use the same pins as their panel's reference.
        const PANELS: [&[u8]; 11] = [
            b"ILI9488_SPI",
            b"ST7365P_SPI",
            b"ILI9488_DMA12",
            b"ILI9488_DMA25",
            b"ILI9488_DMA37",
            b"ST7365P_DMA12",
            b"ST7365P_DMA25",
            b"ST7365P_DMA37",
            b"ST7365P_565_25",
            b"ST7365P_565_37",
            b"ST7365P_565_75",
        ];
        let mut selected = PANELS.iter().filter(|name| plan.get(name).is_some());
        let (Some(spi_name), None) = (selected.next(), selected.next()) else {
            return Err("Select exactly one PicoCalc panel binding".into());
        };
        let (reference_name, reference_bytes) = if spi_name.starts_with(b"ILI9488") {
            (
                b"ILI9488_SPI".as_slice(),
                include_bytes!("../../../../boards/picocalc/IO.SYS").as_slice(),
            )
        } else {
            (
                b"ST7365P_SPI".as_slice(),
                include_bytes!("../../../../boards/picocalc/ST7365P.IO.SYS").as_slice(),
            )
        };
        let reference = Map::parse(Board::Pico, &reserved, reference_bytes).map_err(debug)?;
        if plan.get(spi_name) != reference.get(reference_name) {
            return Err(format!(
                "invalid PicoCalc binding {}",
                std::str::from_utf8(spi_name).unwrap()
            ));
        }
        for name in [b"LCD_DC".as_slice(), b"LCD_RESET", b"KEYBOARD"] {
            if plan.get(name) != reference.get(name) {
                return Err(format!(
                    "invalid PicoCalc binding {}",
                    std::str::from_utf8(name).unwrap()
                ));
            }
        }
    }
    if let Some(bytes) = io {
        builder.add_ctz_file("/IO.SYS", &bytes)?;
    }
    let mut installed_apps = std::collections::BTreeSet::new();
    let mut options = options;
    while let [flag, file, rest @ ..] = options
        && flag == "--install-xap"
        && picocalc
    {
        let path = Path::new(file);
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|name| {
                (1..=24).contains(&name.len())
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
            .ok_or("--install-xap requires an ASCII module name")?;
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xap"))
        {
            return Err("--install-xap requires an XAP file".into());
        }
        let destination = format!("/bin/{}.xap", name.to_ascii_lowercase());
        if !installed_apps.insert(destination.clone()) {
            return Err(format!("duplicate --install-xap destination: {destination}"));
        }
        let stored = fs::read(path).map_err(debug)?;
        let unpacked = module_bytes(&stored)?;
        let module = Module::parse(&unpacked).map_err(debug)?;
        validate_picocalc_app(&module, picocalc_general, &destination)?;
        builder.add_ctz_file(&destination, &stored)?;
        options = rest;
    }
    let options = if let [flag, frame, rest @ ..] = options
        && flag == "--frame"
        && profile == "kagura-hd-host"
    {
        let bytes = fs::read(frame).map_err(debug)?;
        if bytes.len() != 640 * 360 / 2 {
            return Err("frame must be exactly 115200 packed 4bpp bytes".into());
        }
        builder.add_ctz_file("/sys/frame0.bin", &bytes)?;
        rest
    } else {
        options
    };
    let options = if let [flag, dir, rest @ ..] = options
        && flag == "--apps"
    {
        for filename in ["EDIT", "FILEMGR", "HEXDUMP", "CRC", "PKG"] {
            let bytes = fs::read(Path::new(dir).join(format!("{filename}.XAP"))).map_err(debug)?;
            let unpacked = module_bytes(&bytes)?;
            let module = littledors_runtime::Module::parse(&unpacked).map_err(debug)?;
            if module.kind != littledors_runtime::Kind::App {
                return Err(format!("incompatible standard application {filename}"));
            }
            if picocalc_general {
                validate_picocalc_app(&module, true, filename)?;
            } else {
                module
                    .load(&mut vec![0; APP_BYTES], APP_BASE)
                    .map_err(debug)?;
            }
            builder.add_ctz_file(
                &format!("/bin/{}.xap", filename.to_ascii_lowercase()),
                &bytes,
            )?;
        }
        rest
    } else {
        options
    };
    let options = if let [flag, package, rest @ ..] = options
        && flag == "--app-fixture"
    {
        for (path, contents) in [
            ("/000-CHECK.TXT", b"123456789".as_slice()),
            (
                "/001-EDIT.TXT",
                b"/000-CHECK.TXT\nREPLACE 0 edited in RAM\n",
            ),
            ("/002-SAVE.TXT", b"/000-CHECK.TXT\nSAVE\n"),
        ] {
            builder.add_inline_file(path, contents)?;
        }
        let mut capsule = fs::read(package).map_err(debug)?;
        builder.add_ctz_file("/003-PACKAGE.LDP", &capsule)?;
        let byte = capsule.last_mut().ok_or("empty package fixture")?;
        *byte ^= 1;
        builder.add_ctz_file("/004-BAD.LDP", &capsule)?;
        rest
    } else {
        options
    };
    let options = if let [flag, rest @ ..] = options
        && matches!(flag.as_str(), "--boot-fixture" | "--boot-menu-fixture")
        && profile == "kagura-dev"
    {
        let mut image = [0; 64];
        image[..8].copy_from_slice(b"K65BASIC");
        image[10..12].copy_from_slice(&0x9840u16.to_le_bytes());
        if flag == "--boot-fixture" {
            builder.add_ctz_file("/system.img", &image)?;
        }
        builder.add_ctz_file("/slot1.img", &image)?;
        builder.add_inline_file("/slot1.nam", b"MODEL FIXTURE")?;
        rest
    } else {
        options
    };
    let options = if let [flag, file, rest @ ..] = options
        && flag == "--oversize"
    {
        let bytes = fs::read(file).map_err(debug)?;
        let unpacked = module_bytes(&bytes)?;
        let module = littledors_runtime::Module::parse(&unpacked).map_err(debug)?;
        if module.kind != littledors_runtime::Kind::App
            || module.ram <= littledors_runtime::APP_BYTES
        {
            return Err("--oversize requires a valid XAP exceeding the foreground arena".into());
        }
        builder.add_ctz_file("/bin/oversize.xap", &bytes)?;
        rest
    } else {
        options
    };
    if physical && shell.is_none() {
        return Err("Physical profiles require --shell and physical XSVs".into());
    }
    // Optional M4.3 demo: one more foreground XAP beside GFXDEMO in /apps.
    let (megademo, options) = match options {
        [flag, app, rest @ ..] if flag == "--megademo" && physical => (Some(app), rest),
        _ => (None, options),
    };
    // Optional M4.6 EXTENDED memory demo, also in /apps (PicoCalc only).
    let (psramdemo, options) = match options {
        [flag, app, rest @ ..] if flag == "--psramdemo" && picocalc => (Some(app), rest),
        _ => (None, options),
    };
    let options = if let [flag, face, rest @ ..] = options
        && physical
        && flag == "--font-face"
    {
        let face = fs::read(face).map_err(debug)?;
        if !(24..=294_936).contains(&face.len()) || !face.starts_with(b"LDF1") {
            return Err("--font-face requires an LDF1 face".into());
        }
        builder.add_ctz_file("/face.ldf", &face)?;
        rest
    } else {
        options
    };
    let options = if let [flag, jp, vi, dict, rest @ ..] = options
        && (physical || expanded)
        && flag == "--ime-assets"
    {
        for (file, path) in [
            (jp, "/sys/imejp.xsv"),
            (vi, "/sys/imevi.xsv"),
            (dict, "/imejp.ldj"),
        ] {
            let bytes = fs::read(file).map_err(debug)?;
            if path.ends_with(".xsv") {
                let module = littledors_runtime::Module::parse(&bytes).map_err(debug)?;
                if module.kind != littledors_runtime::Kind::Service
                    || module.ram > littledors_runtime::SERVICE_BYTES
                {
                    return Err(format!("incompatible IME capsule for {path}"));
                }
            } else if !bytes.starts_with(b"LDJ1") || bytes.len() > 256 * 1024 {
                return Err("invalid LDJ1 asset".into());
            }
            builder.add_ctz_file(path, &bytes)?;
        }
        rest
    } else {
        options
    };
    let options = if let [flag, file, rest @ ..] = options
        && expanded
        && flag == "--ime-arena-fixture"
    {
        let bytes = fs::read(file).map_err(debug)?;
        let module = littledors_runtime::Module::parse(&bytes).map_err(debug)?;
        if module.kind != littledors_runtime::Kind::App || !module.relocatable {
            return Err("IME Arena fixture requires a relocatable XAP".into());
        }
        builder.add_ctz_file("/bin/imearena.xap", &bytes)?;
        rest
    } else {
        options
    };
    let options = if let [flag, rest @ ..] = options
        && physical
        && flag == "--i18n-fixtures"
    {
        for (path, value) in [
            ("/docs/日本語.txt", b"NAME-JP-OK".as_slice()),
            ("/docs/Tiếng.txt", b"NAME-NFC-OK".as_slice()),
            ("/docs/Tie\u{302}\u{301}ng.txt", b"NAME-NFD-OK".as_slice()),
        ] {
            builder.add_inline_file(path, value)?;
        }
        rest
    } else {
        options
    };
    let external = match options {
        [flag, app, gpu] if kagura_display && flag == "--kagura-display" => {
            use littledors_runtime::{
                APP_BASE, APP_BYTES, Kind, Module, SERVICE_BASE, SERVICE_BYTES,
            };
            builder.create_dir("/apps")?;
            for (file, path, kind, base, capacity) in [
                (app, "/apps/gfxdemo.xap", Kind::App, APP_BASE, APP_BYTES),
                (
                    gpu,
                    "/sys/kagurahd.xsv",
                    Kind::Service,
                    SERVICE_BASE,
                    SERVICE_BYTES,
                ),
            ] {
                let bytes = fs::read(file).map_err(debug)?;
                let unpacked = module_bytes(&bytes)?;
                let image = Module::parse(&unpacked).map_err(debug)?;
                if image.kind != kind || bytes.len() > capacity {
                    return Err(format!("incompatible KAGURA-HD module for {path}"));
                }
                image.load(&mut vec![0; capacity], base).map_err(debug)?;
                builder.add_ctz_file(path, &bytes)?;
            }
            "SERVICE=/sys/kagurahd.xsv\n"
        }
        [flag, app, lcd, keyboard] if picocalc && flag == "--picocalc" => {
            builder.create_dir("/apps")?;
            let path = "/apps/gfxdemo.xap";
            let bytes = fs::read(app).map_err(debug)?;
            let unpacked = module_bytes(&bytes)?;
            let image = Module::parse(&unpacked).map_err(debug)?;
            if bytes.len()
                > if picocalc_general {
                    GENERAL_BYTES
                } else {
                    APP_BYTES
                }
            {
                return Err(format!("incompatible PicoCalc module for {path}"));
            }
            validate_picocalc_app(&image, picocalc_general, path)?;
            builder.add_ctz_file(path, &bytes)?;
            for (file, path, base) in [
                (lcd, "/sys/v-display.xsv", SERVICE_BASE),
                (
                    keyboard,
                    "/sys/picocalc-keyboard.xsv",
                    SERVICE_BASE + SERVICE_BYTES as u32,
                ),
            ] {
                let bytes = fs::read(file).map_err(debug)?;
                let unpacked = module_bytes(&bytes)?;
                let image = Module::parse(&unpacked).map_err(debug)?;
                if image.kind != Kind::Service || bytes.len() > SERVICE_BYTES {
                    return Err(format!("incompatible PicoCalc module for {path}"));
                }
                if picocalc_general && image.relocatable {
                    return Err(format!("PicoCalc GENERAL requires a fixed XSV for {path}"));
                }
                image
                    .load(&mut vec![0; SERVICE_BYTES], base)
                    .map_err(debug)?;
                builder.add_ctz_file(path, &bytes)?;
            }
            "SERVICE=/sys/v-display.xsv\nSERVICE=/sys/picocalc-keyboard.xsv\n"
        }
        _ if picocalc => return Err("PicoCalc requires --picocalc APP LCD KEYBOARD".into()),
        _ if kagura_display => return Err("KAGURA-HD requires --kagura-display APP GPU".into()),
        [] => "",
        [flag, app, service]
            if (flag == "--external" && matches!(profile.as_str(), "kagura" | "storage-dev"))
                || (matches!(
                    flag.as_str(),
                    "--device-reference" | "--display-reference" | "--graphics-demo"
                ) && profile == "kagura") =>
        {
            if flag == "--graphics-demo" {
                builder.create_dir("/apps")?;
            }
            let (service_path, registration) = match flag.as_str() {
                "--device-reference" => ("/sys/v-sensor.xsv", "SERVICE=/sys/v-sensor.xsv\n"),
                "--display-reference" | "--graphics-demo" => {
                    ("/sys/v-display.xsv", "SERVICE=/sys/v-display.xsv\n")
                }
                _ => ("/sys/external.xsv", "SERVICE=/sys/external.xsv\n"),
            };
            for (file, path, kind, base, capacity) in [
                (
                    app,
                    if flag == "--graphics-demo" {
                        "/apps/gfxdemo.xap"
                    } else {
                        "/bin/external.xap"
                    },
                    littledors_runtime::Kind::App,
                    littledors_runtime::APP_BASE,
                    littledors_runtime::APP_BYTES,
                ),
                (
                    service,
                    service_path,
                    littledors_runtime::Kind::Service,
                    0x2002_c000,
                    littledors_runtime::SERVICE_BYTES,
                ),
            ] {
                let bytes = fs::read(file).map_err(debug)?;
                if littledors_runtime::xip::is_descriptor(&bytes) {
                    use littledors_runtime::xip;
                    let (_, address, _) = xip::slot(base, kind).map_err(debug)?;
                    board.range(address, bytes.len())?;
                    let plan =
                        xip::Plan::inspect(&bytes, address, board.bytes, kind).map_err(debug)?;
                    plan.load(&mut vec![0; capacity], base).map_err(debug)?;
                    builder.add_ctz_file(path, &bytes[..HEADER])?;
                    continue;
                }
                let unpacked = module_bytes(&bytes)?;
                let module = littledors_runtime::Module::parse(&unpacked).map_err(debug)?;
                let capacity = if expanded && module.relocatable {
                    if large { 360 * 1024 } else { 328 * 1024 }
                } else {
                    capacity
                };
                if module.kind != kind || bytes.len() > capacity {
                    return Err(format!("incompatible external module for {path}"));
                }
                module.load(&mut vec![0; capacity], base).map_err(debug)?;
                builder.add_ctz_file(path, &bytes)?;
            }
            registration
        }
        _ => return Err("Unexpected system image options".into()),
    };
    if let Some(app) = megademo {
        use littledors_runtime::{APP_BASE, APP_BYTES, Kind, Module};
        let bytes = fs::read(app).map_err(debug)?;
        let unpacked = module_bytes(&bytes)?;
        let image = Module::parse(&unpacked).map_err(debug)?;
        if image.kind != Kind::App || bytes.len() > APP_BYTES {
            return Err("incompatible MEGADEMO application".into());
        }
        if picocalc_general {
            validate_picocalc_app(&image, true, "/apps/megademo.xap")?;
        } else {
            image
                .load(&mut vec![0; APP_BYTES], APP_BASE)
                .map_err(debug)?;
        }
        builder.add_ctz_file("/apps/megademo.xap", &bytes)?;
    }
    if let Some(app) = psramdemo {
        let bytes = fs::read(app).map_err(debug)?;
        let unpacked = module_bytes(&bytes)?;
        let image = Module::parse(&unpacked).map_err(debug)?;
        if image.kind != Kind::App || bytes.len() > APP_BYTES {
            return Err("incompatible PSRAMDEMO application".into());
        }
        validate_picocalc_app(&image, picocalc_general, "/apps/psramdemo.xap")?;
        builder.add_ctz_file("/apps/psramdemo.xap", &bytes)?;
    }
    let timer = if physical
        || large
        || matches!(profile.as_str(), "kagura-hd" | "kagura-hd-host")
        || sd_msc
    {
        ""
    } else {
        "SERVICE=/sys/timer.xsv\n"
    };
    let export = if sd_msc {
        "SERVICE=/sys/usbcdc.xsv\nSERVICE=/sys/usbmsc.xsv\nMSC=SD\n"
    } else {
        ""
    };
    let usbfile_service = if let Some((file, mode)) = usbfile {
        use littledors_runtime::{HEADER, Kind, Module, SERVICE_BASE, SERVICE_BYTES, SERVICE_SLOTS};
        let bytes = fs::read(file).map_err(debug)?;
        let base = SERVICE_BASE + 2 * SERVICE_BYTES as u32;
        let services_count = [services, external, export, timer, storage]
            .iter().flat_map(|part| part.lines()).filter(|line| line.starts_with("SERVICE=")).count();
        let deferred = mode == "--usbfile-on-demand";
        if services_count >= SERVICE_SLOTS || (!deferred && !memory.is_empty()) {
            return Err("USBFILE requires a free service registration; fixed capsules require STANDARD".into());
        }
        let entry = if mode == "--usbfile-xip" || (deferred && littledors_runtime::xip::is_descriptor(&bytes)) {
            use littledors_runtime::xip;
            let (_, flash, _) = xip::slot(base, Kind::Service).map_err(debug)?;
            board.range(flash, bytes.len())?;
            let plan = xip::Plan::inspect(&bytes, flash, board.bytes, Kind::Service).map_err(debug)?;
            if plan.dynamic() != deferred {
                return Err("USBFILE XIP placement does not match requested mode".into());
            }
            let ram_base = if deferred { 0x2003_c000 } else { base };
            plan.load(&mut vec![0; SERVICE_BYTES], ram_base).map_err(debug)?;
            // The extent is provided independently to the model. The LFS
            // image contains only its descriptor and does not alter XIP Flash.
            &bytes[..HEADER]
        } else {
            let module = Module::parse(&bytes).map_err(debug)?;
            if module.kind != Kind::Service || module.relocatable != deferred || (!deferred && module.base != base) {
                return Err("USBFILE RAM placement does not match requested mode".into());
            }
            let ram_base = if deferred { 0x2003_c000 } else { base };
            module.load(&mut vec![0; SERVICE_BYTES], ram_base).map_err(debug)?;
            &bytes
        };
        builder.add_ctz_file("/sys/usbfile.xsv", entry)?;
        "SERVICE=/sys/usbfile.xsv\n"
    } else {
        ""
    };
    if let Some(path) = sd_ime {
        use littledors_runtime::xip;
        if profile != "picocalc-rp2350"
            || !canonical
            || !picocalc_general
            || storage.is_empty()
            || layout != littledors_storage::flash_layout::CORE_256K
        {
            return Err("SD IME requires canonical PicoCalc RP2350 GENERAL media with Storage".into());
        }
        let bytes = fs::read(path).map_err(debug)?;
        let header = bytes
            .first_chunk::<HEADER>()
            .ok_or("truncated SD IME descriptor")?;
        let (slot, range) =
            xip::descriptor_extent(header, Kind::Service, board.bytes).map_err(debug)?;
        if slot != 5
            || !header.starts_with(xip::MAGIC)
            || (range.end - range.start) as usize != bytes.len()
        {
            return Err("SD IME requires a complete LDX1 service extent for slot 5".into());
        }
        let plan =
            xip::Plan::inspect(&bytes, range.start, board.bytes, Kind::Service).map_err(debug)?;
        if !plan.dynamic() || plan.ram_bytes() > 26 * 1024 {
            return Err("SD IME requires dynamic XIP within the 26 KiB Core service budget".into());
        }
        plan.load(&mut vec![0; plan.ram_bytes()], GENERAL_BASE).map_err(debug)?;
        builder.add_ctz_file("/sys/imejp-sd.xsv", header)?;
    }
    let config =
        format!("{memory}{timer}{services}{storage}{external}{realtime}{export}{usbfile_service}SHELL=/sys/shell.xap\n");
    builder.add_inline_file("/CONFIG.SYS", config.as_bytes())?;
    if matches!(profile.as_str(), "storage-dev" | "kagura-hd-host") {
        for (file, path) in [
            ("SDCARD.XSV", "/sys/sdcard.xsv"),
            ("FATFS.XSV", "/sys/fatfs.xsv"),
        ] {
            let bytes = fs::read(Path::new(modules).join(file)).map_err(debug)?;
            builder.add_ctz_file(path, &bytes)?;
        }
    }
    if profile == "kagura-hd-host" {
        let bytes = fs::read(Path::new(modules).join("KAGURAHD.XSV")).map_err(debug)?;
        let unpacked = module_bytes(&bytes)?;
        let module = littledors_runtime::Module::parse(&unpacked).map_err(debug)?;
        if module.kind != littledors_runtime::Kind::Service {
            return Err("KAGURAHD requires an XSV capsule".into());
        }
        module
            .load(
                &mut vec![0; littledors_runtime::SERVICE_BYTES],
                littledors_runtime::SERVICE_BASE,
            )
            .map_err(debug)?;
        builder.add_ctz_file("/sys/kagurahd.xsv", &bytes)?;
        let client = Path::new(modules).join("GRAPHICS.XAP");
        match fs::read(client) {
            Ok(bytes) => {
                let unpacked = module_bytes(&bytes)?;
                let app = littledors_runtime::Module::parse(&unpacked).map_err(debug)?;
                if app.kind != littledors_runtime::Kind::App {
                    return Err("GRAPHICS requires an XAP capsule".into());
                }
                app.load(
                    &mut vec![0; littledors_runtime::APP_BYTES],
                    littledors_runtime::APP_BASE,
                )
                .map_err(debug)?;
                builder.add_ctz_file("/bin/graphics.xap", &bytes)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(debug(error)),
        }
    }
    if let Some(script) = autoexec {
        builder.add_ctz_file("/AUTOEXEC.BAT", &script)?;
    } else {
        builder.add_inline_file("/AUTOEXEC.BAT", b"VER\n")?;
    }
    let profile_doc = format!("LittleDOʳS development image\nProfile: {profile}\n");
    builder.add_inline_file("/docs/readme.txt", profile_doc.as_bytes())?;
    for (directory, names) in [
        (
            "sys",
            &[
                "SHELL.XAP",
                "TIMER.XSV",
                "COUNTER.XSV",
                "ECHO.XSV",
                "RAMFS.XSV",
                "USBHID.XSV",
                "USBCDC.XSV",
                "USBMSC.XSV",
                "XLINK.XSV",
            ][..],
        ),
        (
            "bin",
            &[
                "HELLO.XAP",
                "SYSINFO.XAP",
                "BENCH.XAP",
                "CAT.XAP",
                "LS.XAP",
                "DIAG.XAP",
                "MEM.XAP",
            ][..],
        ),
    ] {
        for name in names {
            if physical && !matches!(*name, "SHELL.XAP" | "HELLO.XAP" | "MEM.XAP") {
                continue;
            }
            let default = Path::new(modules).join(name);
            let expanded_mem = Path::new(modules).join("MEM-EXPANDED.XAP");
            let expanded_hello = Path::new(modules).join("HELLO-EXPANDED.XAP");
            let source = if *name == "SHELL.XAP" {
                shell.unwrap_or(&default)
            } else if picocalc_general && *name == "HELLO.XAP" && expanded_hello.is_file() {
                &expanded_hello
            } else if expanded && *name == "MEM.XAP" && expanded_mem.is_file() {
                &expanded_mem
            } else {
                &default
            };
            let bytes = fs::read(source).map_err(debug)?;
            let unpacked = module_bytes(&bytes)?;
            let module = littledors_runtime::Module::parse(&unpacked).map_err(debug)?;
            if *name == "SHELL.XAP" {
                if module.kind != littledors_runtime::Kind::App {
                    return Err("SHELL must be a native app".into());
                }
                module
                    .load(
                        &mut vec![0; littledors_runtime::SHELL_BYTES],
                        if expanded {
                            EXPANDED_SHELL_BASE
                        } else {
                            littledors_runtime::SHELL_BASE
                        },
                    )
                    .map_err(|error| format!("incompatible SHELL at {source:?}: {error:?}"))?;
            }
            let destination = format!("/{directory}/{}", name.to_ascii_lowercase());
            if picocalc_general && directory == "bin" {
                validate_picocalc_app(&module, true, &destination)?;
            }
            builder.add_ctz_file(&destination, &bytes)?;
        }
    }
    let mut image = builder.build()?;
    let kind = if app_extent.is_some() || asset_extent.is_some() {
        "integrated"
    } else {
        "littlefs"
    };
    if let Some(extent) = app_extent {
        append_extent(board, &mut image, XAP_START, &extent)?;
    }
    if let Some(extent) = asset_extent {
        append_extent(board, &mut image, ASSET_START, &extent)?;
    }
    flash_media::validate_media(board, layout, kind, &image)?;
    #[cfg(feature = "canonical-image")]
    if canonical {
        return image_builder::canonical::publish(Path::new(output), &image);
    }
    fs::write(output, image).map_err(debug)
}

fn append_extent(
    board: Board,
    image: &mut Vec<u8>,
    address: u32,
    extent: &[u8],
) -> Result<(), String> {
    use littledors_storage::flash_layout::XIP_BASE;

    let start = XIP_BASE + littledors_storage::FLASH_OFFSET;
    let previous = board.range(start, image.len())?;
    let next = board.range(address, extent.len())?;
    if previous.end > next.start {
        return Err(format!(
            "{} ({} B Flash): requested {:#010x}..{:#010x} overlaps earlier media through {:#010x}",
            board.name, board.bytes, next.start, next.end, previous.end
        ));
    }
    image.resize((address - start) as usize, 0xff);
    image.extend_from_slice(extent);
    Ok(())
}

fn add_immutable(builder: &mut ImageBuilder, dir: &Path) -> Result<Vec<u8>, String> {
    use littledors_storage::immutable as asset;

    let mut paths: Vec<_> = fs::read_dir(dir)
        .map_err(debug)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()
        .map_err(debug)?;
    if paths.is_empty() || paths.len() > asset::MAX_ASSETS {
        return Err("immutable asset count must be between 1 and 8".into());
    }
    // Sort by the bytes stored in the manifest so lookup can reject duplicates.
    paths.sort_unstable_by(|left, right| left.file_name().cmp(&right.file_name()));
    let mut extent = vec![0; asset::HEADER + paths.len() * asset::RECORD];
    extent[..4].copy_from_slice(asset::MAGIC);
    extent[4..6].copy_from_slice(&[1, paths.len() as u8]);
    builder.create_dir("/assets")?;
    for (index, path) in paths.iter().enumerate() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| asset::valid_name(name))
            .ok_or("invalid immutable asset filename")?;
        let offset = extent.len().next_multiple_of(asset::ALIGNMENT);
        let meta = fs::metadata(path).map_err(debug)?;
        if !meta.is_file() || meta.len() > asset::EXTENT_BYTES as u64 {
            return Err(format!("invalid immutable asset: {name}"));
        }
        let bytes = fs::read(path).map_err(debug)?;
        if bytes.is_empty() || bytes.len() > asset::EXTENT_BYTES - offset {
            return Err(format!("immutable asset extent overflow: {name}"));
        }
        let record = asset::HEADER + index * asset::RECORD;
        extent[record..record + name.len()].copy_from_slice(name.as_bytes());
        let fields = record + asset::NAME_BYTES;
        extent[fields..fields + 4].copy_from_slice(&(offset as u32).to_le_bytes());
        extent[fields + 4..fields + 8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        extent[fields + 8..fields + 12]
            .copy_from_slice(&littledors_runtime::checksum(&bytes).to_le_bytes());
        extent.resize(offset, 0xff);
        extent.extend_from_slice(&bytes);
        builder.add_ctz_file(&format!("{}{name}", asset::PATH_PREFIX), &bytes)?;
    }
    let used = extent.len() as u32;
    extent[8..12].copy_from_slice(&used.to_le_bytes());
    let sector = littledors_runtime::xip::SECTOR_BYTES as usize;
    extent.resize(extent.len().next_multiple_of(sector), 0xff);
    Ok(extent)
}

fn add_littwren(
    builder: &mut ImageBuilder,
    board: Board,
    app: &Path,
    lwc: &Path,
) -> Result<Option<Vec<u8>>, String> {
    use littledors_runtime::{Kind, Module, xip};

    let bytes = fs::read(app).map_err(debug)?;
    let mut ram = vec![0; GENERAL_BYTES];
    let is_xip = xip::is_descriptor(&bytes);
    let file = if is_xip {
        if littledors_storage::LAYOUT != littledors_storage::flash_layout::CORE_256K {
            return Err("XIP application media requires the old Pico 2 RO layout".into());
        }
        flash_media::inspect_app(board, &bytes)?;
        let header = bytes
            .first_chunk::<HEADER>()
            .ok_or("truncated XIP descriptor")?;
        header.as_slice()
    } else {
        let unpacked = module_bytes(&bytes)?;
        let module = Module::parse(&unpacked).map_err(debug)?;
        if module.kind != Kind::App || !module.relocatable {
            return Err("MEMORY=GENERAL requires a relocatable RAM XAP".into());
        }
        module.load(&mut ram, GENERAL_BASE).map_err(debug)?;
        &bytes
    };
    builder.add_ctz_file("/bin/littwren.xap", file)?;
    builder.create_dir("/app")?;
    let mut paths: Vec<_> = fs::read_dir(lwc)
        .map_err(debug)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()
        .map_err(debug)?;
    paths.sort_unstable();
    for path in paths {
        if path.extension().is_some_and(|extension| extension == "lwc") {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("LWC filename")?;
            let bytes = fs::read(&path).map_err(debug)?;
            if bytes.len() > 4096 {
                return Err(format!("LWC exceeds the L5 image limit: {name}"));
            }
            builder.add_ctz_file(&format!("/app/{name}"), &bytes)?;
        }
    }
    if !lwc.join("main.lwc").is_file() {
        return Err("Littwren L5 requires main.lwc".into());
    }
    Ok(is_xip.then_some(bytes))
}

fn debug(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
