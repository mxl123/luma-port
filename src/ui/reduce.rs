//! Fused 2x2 box filter and RGB24 → opaque RGBA for small on-screen previews.
//! Input and output do not alias. Every vector stays within its own row.

/// Width and height are even. The source remains at full resolution for
/// pointer detection, MCP observation and the clipboard.
pub(super) fn half(src: &[u8], dst: &mut [u8], width: usize) {
    assert!((2..=8192).contains(&width) && width.is_multiple_of(2));
    assert_eq!(src.len(), dst.len() * 3);
    assert!(src.len().is_multiple_of(width * 6));
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("ssse3") {
        // SAFETY: runtime detection above and the full-row checks above.
        unsafe { x86::filter(src, dst, width) }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is part of the platform ABI on supported Arm64 targets.
        unsafe { arm::filter(src, dst, width) }
    }
    #[cfg(not(target_arch = "aarch64"))]
    for (rows, out) in src
        .chunks_exact(width * 6)
        .zip(dst.chunks_exact_mut(width * 2))
    {
        let (a, b) = rows.split_at(width * 3);
        remainder(a, b, out);
    }
}

#[inline]
fn remainder(a: &[u8], b: &[u8], out: &mut [u8]) {
    for ((u, v), d) in a
        .as_chunks::<6>()
        .0
        .iter()
        .zip(b.as_chunks::<6>().0.iter())
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        for c in 0..3 {
            d[c] = ((u16::from(u[c])
                + u16::from(u[c + 3])
                + u16::from(v[c])
                + u16::from(v[c + 3])
                + 2)
                >> 2) as u8;
        }
        d[3] = 255;
    }
}

#[cfg(target_arch = "aarch64")]
mod arm {
    use std::arch::aarch64::*;

    #[target_feature(enable = "neon")]
    pub(super) unsafe fn filter(src: &[u8], dst: &mut [u8], width: usize) {
        for (rows, out) in src
            .chunks_exact(width * 6)
            .zip(dst.chunks_exact_mut(width * 2))
        {
            let (a, b) = rows.split_at(width * 3);
            let mut x = 0;
            while x + 16 <= width {
                // SAFETY: each load reads 16 RGB pixels, the store writes 8 RGBA.
                unsafe {
                    let u = vld3q_u8(a.as_ptr().add(x * 3));
                    let v = vld3q_u8(b.as_ptr().add(x * 3));
                    let mean = |p, q| vrshrn_n_u16::<2>(vpadalq_u8(vpaddlq_u8(p), q));
                    let result = uint8x8x4_t(
                        mean(u.0, v.0),
                        mean(u.1, v.1),
                        mean(u.2, v.2),
                        vdup_n_u8(255),
                    );
                    vst4_u8(out.as_mut_ptr().add(x * 2), result);
                }
                x += 16;
            }
            super::remainder(&a[x * 3..], &b[x * 3..], &mut out[x * 2..]);
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::*;

    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn filter(src: &[u8], dst: &mut [u8], width: usize) {
        // Pair adjacent samples of the same channel and leave zeroes for alpha.
        let first = _mm_setr_epi8(0, 3, 1, 4, 2, 5, -1, -1, 6, 9, 7, 10, 8, 11, -1, -1);
        let last = _mm_setr_epi8(4, 7, 5, 8, 6, 9, -1, -1, 10, 13, 11, 14, 12, 15, -1, -1);
        let pair = |row, mask| _mm_maddubs_epi16(_mm_shuffle_epi8(row, mask), _mm_set1_epi8(1));
        let mean = |p, q, mask| {
            _mm_srli_epi16::<2>(_mm_add_epi16(
                _mm_set1_epi16(2),
                _mm_add_epi16(pair(p, mask), pair(q, mask)),
            ))
        };
        let alpha = _mm_set1_epi32(i32::from_le_bytes([0, 0, 0, 255]));
        for (rows, out) in src
            .chunks_exact(width * 6)
            .zip(dst.chunks_exact_mut(width * 2))
        {
            let (a, b) = rows.split_at(width * 3);
            let mut x = 0;
            while x + 8 <= width {
                // SAFETY: two overlapping 16-byte loads cover exactly 24 bytes
                // (8 RGB pixels) in each row. The store writes 4 RGBA pixels.
                unsafe {
                    let u = a.as_ptr().add(x * 3);
                    let v = b.as_ptr().add(x * 3);
                    let low = mean(_mm_loadu_si128(u.cast()), _mm_loadu_si128(v.cast()), first);
                    let high = mean(
                        _mm_loadu_si128(u.add(8).cast()),
                        _mm_loadu_si128(v.add(8).cast()),
                        last,
                    );
                    let result = _mm_or_si128(_mm_packus_epi16(low, high), alpha);
                    _mm_storeu_si128(out.as_mut_ptr().add(x * 2).cast(), result);
                }
                x += 8;
            }
            super::remainder(&a[x * 3..], &b[x * 3..], &mut out[x * 2..]);
        }
    }
}
