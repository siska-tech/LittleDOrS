// SPDX-License-Identifier: Apache-2.0
//! `memmove` for a Core of 256 KiB. The one in `compiler_builtins` holds two
//! unrolled copies, 1.4 KiB; the Core moves overlapping bytes seldom and in
//! small amounts. Upwards it is `memcpy`, which stays as fast as it was.

/// # Safety
/// As C `memmove`.
#[inline(always)]
pub unsafe fn move_bytes(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    // SAFETY: the caller's; every access stays inside the two ranges.
    unsafe {
        let ahead = (dst as usize).wrapping_sub(src as usize);
        if ahead >= n && (src as usize).wrapping_sub(dst as usize) >= n {
            core::ptr::copy_nonoverlapping(src, dst, n);
            return dst;
        }
        // Volatile reads: the compiler must not make a call of this function
        // out of its own loops.
        if ahead >= n {
            let mut i = 0;
            if ahead & 3 == 0 {
                while i < n && dst.add(i) as usize & 3 != 0 {
                    dst.add(i).write(src.add(i).read_volatile());
                    i += 1;
                }
                while n - i >= 4 {
                    dst.add(i).cast::<u32>().write(src.add(i).cast::<u32>().read_volatile());
                    i += 4;
                }
            }
            while i < n {
                dst.add(i).write(src.add(i).read_volatile());
                i += 1;
            }
        } else {
            let mut i = n;
            if ahead & 3 == 0 {
                while i != 0 && dst.add(i) as usize & 3 != 0 {
                    i -= 1;
                    dst.add(i).write(src.add(i).read_volatile());
                }
                while i >= 4 {
                    i -= 4;
                    dst.add(i).cast::<u32>().write(src.add(i).cast::<u32>().read_volatile());
                }
            }
            while i != 0 {
                i -= 1;
                dst.add(i).write(src.add(i).read_volatile());
            }
        }
        dst
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every length to 70, every distance to 40 both ways, every alignment.
    #[test]
    fn moves_as_copy_within_does() {
        #[repr(align(8))]
        struct Bytes([u8; 160]);
        let fresh: [u8; 160] = core::array::from_fn(|i| i as u8);
        for from in 40..48 {
            for to in from - 40..=from + 40 {
                for n in 0..=70 {
                    let (mut mine, mut want) = (Bytes(fresh), fresh);
                    let base = mine.0.as_mut_ptr();
                    // SAFETY: both ranges end below 48 + 40 + 70 <= 160.
                    let end = unsafe { move_bytes(base.add(to), base.add(from), n) };
                    assert_eq!(end, mine.0[to..].as_mut_ptr());
                    want.copy_within(from..from + n, to);
                    assert_eq!(mine.0, want, "{from} {to} {n}");
                }
            }
        }
    }
}
