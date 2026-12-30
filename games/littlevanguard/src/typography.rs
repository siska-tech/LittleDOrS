//! Original display lettering, supersampled at build time into 2-bit coverage.
//! The compact instrument font remains separate in render.rs.
const WIDTH: usize = 14;
const HEIGHT: usize = 20;
type Glyph = [u32; HEIGHT];

// Outlined monoline capitals in a 24×36 design grid.
const OUTLINES: [&[(i32, i32)]; 28] = [
    &[(2, 34), (12, 1), (22, 34), (-1, -1), (6, 22), (18, 22)],
    &[
        (3, 34),
        (3, 2),
        (14, 2),
        (20, 5),
        (21, 12),
        (17, 17),
        (3, 17),
        (-1, -1),
        (17, 17),
        (22, 22),
        (22, 28),
        (17, 34),
        (3, 34),
    ],
    &[
        (22, 6),
        (17, 2),
        (8, 2),
        (3, 7),
        (3, 29),
        (8, 34),
        (17, 34),
        (22, 30),
    ],
    &[
        (3, 34),
        (3, 2),
        (14, 2),
        (21, 8),
        (21, 28),
        (14, 34),
        (3, 34),
    ],
    &[
        (22, 2),
        (3, 2),
        (3, 34),
        (22, 34),
        (-1, -1),
        (3, 17),
        (19, 17),
    ],
    &[(3, 34), (3, 2), (22, 2), (-1, -1), (3, 17), (19, 17)],
    &[
        (22, 6),
        (17, 2),
        (8, 2),
        (3, 7),
        (3, 29),
        (8, 34),
        (17, 34),
        (22, 30),
        (22, 19),
        (13, 19),
    ],
    &[
        (3, 2),
        (3, 34),
        (-1, -1),
        (21, 2),
        (21, 34),
        (-1, -1),
        (3, 17),
        (21, 17),
    ],
    &[
        (12, 2),
        (12, 34),
        (-1, -1),
        (6, 2),
        (18, 2),
        (-1, -1),
        (6, 34),
        (18, 34),
    ],
    &[(22, 2), (22, 29), (17, 34), (9, 34), (3, 29), (3, 24)],
    &[
        (3, 2),
        (3, 34),
        (-1, -1),
        (21, 2),
        (3, 20),
        (-1, -1),
        (10, 14),
        (22, 34),
    ],
    &[(3, 2), (3, 34), (22, 34)],
    &[(2, 34), (2, 2), (12, 19), (22, 2), (22, 34)],
    &[(3, 34), (3, 2), (21, 34), (21, 2)],
    &[
        (8, 2),
        (17, 2),
        (22, 8),
        (22, 28),
        (17, 34),
        (8, 34),
        (3, 28),
        (3, 8),
        (8, 2),
    ],
    &[
        (3, 34),
        (3, 2),
        (16, 2),
        (22, 7),
        (22, 14),
        (16, 19),
        (3, 19),
    ],
    &[
        (8, 2),
        (17, 2),
        (22, 8),
        (22, 28),
        (17, 34),
        (8, 34),
        (3, 28),
        (3, 8),
        (8, 2),
        (-1, -1),
        (14, 25),
        (23, 35),
    ],
    &[
        (3, 34),
        (3, 2),
        (16, 2),
        (22, 7),
        (22, 13),
        (16, 18),
        (3, 18),
        (-1, -1),
        (13, 18),
        (23, 34),
    ],
    &[
        (22, 6),
        (17, 2),
        (8, 2),
        (3, 7),
        (3, 13),
        (8, 17),
        (17, 19),
        (22, 24),
        (22, 29),
        (17, 34),
        (8, 34),
        (3, 30),
    ],
    &[(2, 2), (22, 2), (-1, -1), (12, 2), (12, 34)],
    &[(3, 2), (3, 29), (8, 34), (16, 34), (21, 29), (21, 2)],
    &[(2, 2), (12, 34), (22, 2)],
    &[(2, 2), (5, 34), (12, 19), (19, 34), (22, 2)],
    &[(3, 2), (21, 34), (-1, -1), (21, 2), (3, 34)],
    &[(2, 2), (12, 18), (22, 2), (-1, -1), (12, 18), (12, 34)],
    &[(3, 2), (22, 2), (3, 34), (22, 34)],
    &[
        (3, 7),
        (8, 2),
        (17, 2),
        (22, 6),
        (22, 12),
        (12, 19),
        (12, 23),
        (-1, -1),
        (12, 33),
        (13, 34),
    ],
    // The one digit that a large text needs: "F5".
    &[(21, 2), (4, 2), (3, 16), (15, 15), (21, 19), (22, 27), (17, 34), (7, 34), (2, 30)],
];

const fn on_stroke(points: &[(i32, i32)], x: i32, y: i32) -> bool {
    let mut i = 1;
    while i < points.len() {
        let (ax, ay) = points[i - 1];
        let (bx, by) = points[i];
        if ax >= 0 && bx >= 0 {
            let (vx, vy) = (bx - ax, by - ay);
            let (px, py) = (x - ax, y - ay);
            let length = vx * vx + vy * vy;
            let dot = px * vx + py * vy;
            let cross = vx * py - vy * px;
            let (ex, ey) = (x - bx, y - by);
            if (dot < 0 && px * px + py * py <= 5)
                || (dot > length && ex * ex + ey * ey <= 5)
                || (dot >= 0 && dot <= length && cross * cross <= 5 * length)
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

const fn coverage() -> [Glyph; 28] {
    let mut output = [[0; HEIGHT]; 28];
    let mut letter = 0;
    while letter < 28 {
        let mut y = 0;
        while y < HEIGHT {
            let mut x = 0;
            while x < WIDTH {
                let (sx, sy) = (x as i32 * 2 - 1, y as i32 * 2 - 1);
                let shape = OUTLINES[letter];
                let count = on_stroke(shape, sx, sy) as u32
                    + on_stroke(shape, sx + 1, sy) as u32
                    + on_stroke(shape, sx, sy + 1) as u32
                    + on_stroke(shape, sx + 1, sy + 1) as u32;
                let value = if count > 2 { 3 } else { count };
                output[letter][y] |= value << (x * 2);
                x += 1;
            }
            y += 1;
        }
        letter += 1;
    }
    output
}
static CAPITALS: [Glyph; 28] = coverage();

pub fn advance(height: i16) -> i16 {
    (height * WIDTH as i16 / HEIGHT as i16) + 2
}

fn blend(background: u16, ink: u16, alpha: u16) -> u16 {
    let inverse = 3 - alpha;
    let red = ((background >> 11) * inverse + (ink >> 11) * alpha + 1) / 3;
    let green = (((background >> 5) & 63) * inverse + ((ink >> 5) & 63) * alpha + 1) / 3;
    let blue = ((background & 31) * inverse + (ink & 31) * alpha + 1) / 3;
    (red << 11) | (green << 5) | blue
}

pub fn row(
    output: &mut [u16; crate::WIDTH],
    baseline: (i16, i16),
    y: i16,
    height: i16,
    label: &str,
    ink: u16,
) {
    let (left, top) = baseline;
    let local_y = y - top;
    if !(0..height).contains(&local_y) {
        return;
    }
    let source_y = (local_y * HEIGHT as i16 / height) as usize;
    let step = advance(height);
    let width = step - 2;
    let slant = if height >= 24 {
        (height - local_y - 1) / 7
    } else {
        0
    };
    for (index, byte) in label.bytes().enumerate() {
        let start = left + step * index as i16 + slant;
        let mask = match byte {
            b'A'..=b'Z' => CAPITALS[(byte - b'A') as usize][source_y],
            b'?' => CAPITALS[26][source_y],
            b'5' => CAPITALS[27][source_y],
            _ => 0,
        };
        if mask == 0 {
            continue;
        }
        for col in 0..width {
            let x = start + col;
            let source_x = col * WIDTH as i16 / width;
            let alpha = ((mask >> (source_x * 2)) & 3) as u16;
            if alpha != 0 && (0..crate::WIDTH as i16).contains(&x) {
                let pixel = &mut output[x as usize];
                *pixel = if alpha == 3 {
                    ink
                } else {
                    blend(*pixel, ink, alpha)
                };
            }
        }
    }
}
