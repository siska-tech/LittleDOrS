#![no_std]
#![no_main]

#[cfg(text_producer)]
use littledors_sdk::text::Kind;
use littledors_sdk::text::{self, Session};
#[cfg(not(text_producer))]
use littledors_sdk::text::{Editor, Receive, Receiver, Utf8Stream};

#[cfg(not(text_producer))]
#[repr(C)]
struct State {
    line: [u8; text::LINE_BYTES],
    wire: [u8; text::FRAME_BYTES],
    receiver: Receiver,
    decoder: Utf8Stream,
}

#[cfg(not(text_producer))]
const SESSION: Session = Session {
    focus: 1,
    generation: 1,
    id: 1,
};

#[used]
#[unsafe(no_mangle)]
#[cfg(not(text_producer))]
static mut TEXT_STATE: State = State {
    line: [0; text::LINE_BYTES],
    wire: [0; text::FRAME_BYTES],
    receiver: Receiver::new(SESSION),
    decoder: Utf8Stream::new(),
};

#[used]
#[unsafe(no_mangle)]
#[cfg(text_producer)]
static mut TEXT_STATE: [u8; text::FRAME_BYTES] = [0; text::FRAME_BYTES];

// Link-only fixture. The caller supplies live text, state and wire bytes;
// the operand keeps each foreground operation reachable in the final ELF.
#[cfg(not(text_producer))]
#[unsafe(no_mangle)]
fn text_probe(
    op: u8,
    value: u8,
    editor: &mut Editor<'_>,
    receiver: &mut Receiver,
    decoder: &mut Utf8Stream,
    wire: &[u8],
    replacement: &str,
) -> usize {
    match op {
        0 => {
            decoder.push(value, |c| {
                let _ = editor.insert(c.encode_utf8(&mut [0; 4]));
            });
            0
        }
        1 => {
            decoder.finish(|c| {
                let _ = editor.insert(c.encode_utf8(&mut [0; 4]));
            });
            0
        }
        2 => editor.set_cursor(usize::from(value)).is_ok() as usize,
        3 => {
            editor.left();
            0
        }
        4 => {
            editor.right();
            0
        }
        5 => {
            editor.backspace();
            0
        }
        6 => {
            editor.delete();
            0
        }
        7 => editor.replace(0, usize::from(value), replacement).is_ok() as usize,
        8 => text::position(
            editor.text(),
            editor.cursor(),
            u16::from(value),
            value & 1 != 0,
        )
        .map_or(0, |pos| pos.row ^ pos.column ^ pos.unit),
        9 => text::Units::new(editor.text())
            .next()
            .and_then(text::composed_scalar)
            .map_or(0, |c| c as usize),
        10 => match receiver.push(SESSION, wire, editor) {
            Ok(Receive::Ack(sequence)) => sequence as usize,
            Ok(Receive::More) => 1,
            Err(_) => 0,
        },
        11 => {
            let (preedit, caret) = receiver.preedit();
            preedit.len() ^ caret
        }
        12 => {
            receiver.cancel_through(u32::from(value));
            0
        }
        _ => {
            receiver.bind(Session {
                id: u32::from(value),
                ..SESSION
            });
            0
        }
    }
}

// The second link qualifies the producer-side codec used by engines.
#[cfg(text_producer)]
#[unsafe(no_mangle)]
fn text_probe(
    kind: Kind,
    session: Session,
    sequence: u32,
    value: &str,
    caret: u16,
    offset: u16,
    wire: &mut [u8; text::FRAME_BYTES],
) -> usize {
    text::encode(kind, session.focus, sequence, value, caret, offset, wire).unwrap_or(0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
