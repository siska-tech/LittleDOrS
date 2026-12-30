use super::{AIR, BLACK, FRAME, GOLD, PAPER, Row, box_row, center, rgb, span, text};
use crate::{Game, HEIGHT, PANEL_HEIGHT, PANEL_TOP, Screen, stage::STAGES};

/// The RP2350 panel has two 60-pixel information bands around the gameplay frame.
pub fn panel_row(game: &Game, y: usize, output: &mut Row) {
    if (PANEL_TOP..PANEL_TOP + HEIGHT).contains(&y) {
        super::row(game, y - PANEL_TOP, output);
        return;
    }
    let y = y as i16;
    output.fill(BLACK);
    if y < PANEL_TOP as i16 {
        top(game, y, output);
    } else {
        bottom(game, y, output);
    }
}

fn top(game: &Game, y: i16, output: &mut Row) {
    if matches!(y, 2 | 52 | 57) {
        span(output, 12, 308, FRAME);
    }
    if matches!(y, 2 | 52) {
        span(output, 12, 42, AIR);
    }
    let title = if game.screen == Screen::Title {
        "FLEET OPERATIONS"
    } else {
        STAGES[game.stage as usize].name
    };
    super::headline(output, y, 12, 13, title, 20, PAPER);
    let active = if game.screen == Screen::Title {
        game.start
    } else {
        game.stage
    };
    for (index, label) in [b"SEA".as_slice(), b"CAVERN", b"CITADEL"]
        .into_iter()
        .enumerate()
    {
        let x = 12 + index as i16 * 102;
        let color = if index as u8 == active {
            AIR
        } else {
            rgb(112, 152, 174)
        };
        box_row(
            output,
            y,
            x,
            39,
            88,
            2,
            if index as u8 == active { AIR } else { FRAME },
        );
        text(output, y, x + 3, 44, label, 1, color);
    }
}

fn bottom(game: &Game, y: i16, output: &mut Row) {
    let begin = (PANEL_TOP + HEIGHT) as i16;
    if y == begin + 2 || y == PANEL_HEIGHT as i16 - 3 {
        span(output, 12, 308, FRAME);
    }
    if game.screen == Screen::Title {
        text(output, y, 12, begin + 12, b"FLIGHT CONTROLS", 1, AIR);
        text(
            output,
            y,
            12,
            begin + 24,
            b"ARROWS MOVE  F5 FIRE  F4 SPECIAL  F3 LINK",
            1,
            PAPER,
        );
        text(
            output,
            y,
            12,
            begin + 38,
            b"F2/SPACE PAUSE  ESC EXIT",
            1,
            rgb(157, 192, 207),
        );
        if game.save.cleared {
            text(output, y, 163, begin + 38, b"F3 SELECT STAGE", 1, GOLD);
        }
        return;
    }
    let listening = game.radio.filter(|(_, until)| game.age < *until);
    let signal = if listening.is_some() {
        AIR
    } else {
        rgb(110, 147, 170)
    };
    box_row(output, y, 14, begin + 14, 3, 4, signal);
    box_row(output, y, 19, begin + 12, 3, 6, signal);
    box_row(output, y, 24, begin + 10, 3, 8, signal);
    text(output, y, 35, begin + 11, b"COMMAND RADIO", 1, signal);
    if let Some((line, _)) = listening {
        text(output, y, 12, begin + 26, line.as_bytes(), 1, PAPER);
    }
    match game.screen {
        Screen::Pause => center(output, y, begin + 43, "F2 / SPACE RESUME", 1, GOLD),
        Screen::Confirm => center(output, y, begin + 43, "F5 CONFIRM   F4/ESC CANCEL", 1, GOLD),
        _ => text(
            output,
            y,
            12,
            begin + 43,
            b"F5 FIRE  F4 SPECIAL  F3 LINK  F2 PAUSE",
            1,
            rgb(157, 192, 207),
        ),
    }
}
