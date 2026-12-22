//! A link as a QR code in a terminal. One size only (version 5, level L, mask
//! 0), which holds 106 bytes in one block of error correction: enough for the
//! links here, and so small that it needs no library.

const SIZE: usize = 37;
const DATA: usize = 108;
const CHECK: usize = 26;
/// Level L and mask 0, with their own error correction, as the standard lists them.
const FORMAT: u32 = 0b111_0111_1100_0100;

/// The code in half blocks, black on white whatever the terminal's colours,
/// or None when the text is too long for it.
pub(crate) fn draw(text: &str) -> Option<String> {
    let dark = modules(text.as_bytes())?;
    let at = |x: usize, y: usize| {
        // The light border, four modules wide, is part of the code.
        (4..SIZE + 4).contains(&x) && (4..SIZE + 4).contains(&y) && dark[y - 4][x - 4]
    };
    let mut out = String::new();
    for y in (0..SIZE + 8).step_by(2) {
        out.push_str("   \x1b[30;107m");
        for x in 0..SIZE + 8 {
            out.push(match (at(x, y), at(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push_str("\x1b[0m\n");
    }
    Some(out)
}

fn modules(text: &[u8]) -> Option<[[bool; SIZE]; SIZE]> {
    let words = words(text)?;
    let mut dark = [[false; SIZE]; SIZE];
    // What is part of the pattern, where no data goes.
    let mut fixed = [[false; SIZE]; SIZE];
    let mut set = |x: usize, y: usize, is: bool| {
        dark[y][x] = is;
        fixed[y][x] = true;
    };
    for i in 0..SIZE {
        set(6, i, i % 2 == 0);
        set(i, 6, i % 2 == 0);
    }
    for (cx, cy) in [(3, 3), (SIZE - 4, 3), (3, SIZE - 4)] {
        for y in 0..SIZE {
            for x in 0..SIZE {
                let far = x.abs_diff(cx).max(y.abs_diff(cy));
                if far <= 4 {
                    set(x, y, far != 2 && far != 4);
                }
            }
        }
    }
    for y in 28..=32 {
        for x in 28..=32 {
            set(x, y, x.abs_diff(30).max(y.abs_diff(30)) != 1);
        }
    }
    for i in 0..15 {
        let is = FORMAT >> i & 1 == 1;
        let (x, y) = match i {
            0..=5 => (8, i),
            6 => (8, 7),
            7 => (8, 8),
            8 => (7, 8),
            _ => (14 - i, 8),
        };
        set(x, y, is);
        let (x, y) = if i < 8 {
            (SIZE - 1 - i, 8)
        } else {
            (8, SIZE - 15 + i)
        };
        set(x, y, is);
    }
    set(8, SIZE - 8, true);

    // The data goes up and down in columns two wide, from the right.
    let mut bits = words
        .iter()
        .flat_map(|word| (0..8).rev().map(move |i| word >> i & 1 == 1));
    let mut up = true;
    let mut right = SIZE - 1;
    loop {
        for step in 0..SIZE {
            let y = if up { SIZE - 1 - step } else { step };
            for x in [right, right - 1] {
                if !fixed[y][x] {
                    dark[y][x] = bits.next().unwrap_or(false) != ((x + y) % 2 == 0);
                }
            }
        }
        up = !up;
        match right {
            1 => return Some(dark),
            // Past the column of the timing pattern.
            8 => right = 5,
            _ => right -= 2,
        }
    }
}

/// The text as code words, and after them those that correct errors.
fn words(text: &[u8]) -> Option<Vec<u8>> {
    // Four bits say "bytes" and eight how many, so everything stands half a
    // byte further on.
    if text.len() > DATA - 2 {
        return None;
    }
    let mut words = vec![0x40 | (text.len() >> 4) as u8];
    let mut rest = (text.len() as u8) << 4;
    for byte in text {
        words.push(rest | byte >> 4);
        rest = byte << 4;
    }
    words.push(rest);
    words.extend([0xec, 0x11].iter().cycle().take(DATA - words.len()));

    let mut divisor = [0u8; CHECK];
    divisor[CHECK - 1] = 1;
    let mut root = 1;
    for _ in 0..CHECK {
        for i in 0..CHECK {
            divisor[i] = times(divisor[i], root) ^ divisor.get(i + 1).copied().unwrap_or(0);
        }
        root = times(root, 2);
    }
    let mut check = [0u8; CHECK];
    for word in &words {
        let factor = word ^ check[0];
        check.rotate_left(1);
        check[CHECK - 1] = 0;
        for (check, divisor) in check.iter_mut().zip(divisor) {
            *check ^= times(divisor, factor);
        }
    }
    words.extend(check);
    Some(words)
}

/// A product in the field the standard counts in.
fn times(a: u8, b: u8) -> u8 {
    let mut product = 0u8;
    for i in (0..8).rev() {
        product = (product << 1) ^ ((product >> 7) * 0x1d);
        product ^= (b >> i & 1) * a;
    }
    product
}
