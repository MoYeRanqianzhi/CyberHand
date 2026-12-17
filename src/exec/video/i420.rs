//! Convert two rows at a time so the luma and the shared 2×2 chroma samples
//! come from one pass over the captured pixels. The only retained allocation
//! is the encoder's planar image, including on displays with odd dimensions.
use anyhow::{Result, ensure};
use openh264::formats::YUVSlices;

pub(super) struct I420 {
    source: (usize, usize),
    planes: Vec<u8>,
}

impl I420 {
    pub(super) fn new(w: usize, h: usize) -> Self {
        let area = w.next_multiple_of(2) * h.next_multiple_of(2);
        Self {
            source: (w, h),
            planes: vec![0; area + area / 2],
        }
    }

    pub(super) fn convert(&mut self, pixels: &[u8]) -> Result<YUVSlices<'_>> {
        let (w, h) = self.source;
        ensure!(pixels.len() == w * h * 4, "unexpected screen buffer size");
        let (width, height) = (w.next_multiple_of(2), h.next_multiple_of(2));
        let (y, uv) = self.planes.split_at_mut(width * height);
        let (u, v) = uv.split_at_mut(width * height / 4);
        let mut input = pixels.chunks_exact(w * 4);
        #[cfg(target_arch = "x86_64")]
        let vectorize = std::is_x86_feature_detected!("avx2");
        for ((luma, cb), cr) in y
            .chunks_exact_mut(2 * width)
            .zip(u.chunks_exact_mut(width / 2))
            .zip(v.chunks_exact_mut(width / 2))
        {
            let first = input.next().unwrap();
            // A missing row is a second borrow of the last real row. No read
            // from the following scan line or extra capture stride is needed.
            let second = input.next().unwrap_or(first);
            let (top, bottom) = luma.split_at_mut(width);
            #[cfg(not(target_arch = "x86_64"))]
            let x = 0;
            #[cfg(target_arch = "x86_64")]
            let x = if vectorize {
                // SAFETY: the CPU and OS support AVX2. The kernel uses only
                // complete fixed-size blocks of the supplied row slices.
                unsafe { avx2(first, second, top, bottom, cb, cr) }
            } else {
                0
            };
            if x < w {
                scalar(
                    &first[4 * x..],
                    &second[4 * x..],
                    &mut top[x..],
                    &mut bottom[x..],
                    &mut cb[x / 2..],
                    &mut cr[x / 2..],
                );
            }
        }
        Ok(YUVSlices::new(
            (y, u, v),
            (width, height),
            (width, width / 2, width / 2),
        ))
    }
}

// Limited-range BT.601 with the codec's integer rounding. Average the four
// source samples once, before applying either chroma matrix. Two successive
// rounded averages can change a thin colored stroke by one code value.
fn scalar(a: &[u8], b: &[u8], top: &mut [u8], bottom: &mut [u8], cb: &mut [u8], cr: &mut [u8]) {
    let a = a.as_chunks::<4>().0;
    let b = b.as_chunks::<4>().0;
    let luma = |[blue, green, red, _]: [u8; 4]| {
        let sum = 25 * u16::from(blue) + 129 * u16::from(green) + 66 * u16::from(red);
        (sum >> 8) as u8 + 16
    };
    for (i, (u, v)) in cb.iter_mut().zip(cr).enumerate() {
        let x = i * 2;
        let next = (x + 1).min(a.len() - 1);
        let block = [a[x], a[next], b[x], b[next]];
        [top[x], top[x + 1], bottom[x], bottom[x + 1]] = block.map(luma);
        let [blue, green, red] = [0, 1, 2].map(|channel| {
            let sum = block
                .into_iter()
                .map(|p| i32::from(p[channel]))
                .sum::<i32>();
            (sum + 2) >> 2
        });
        *u = (128 + ((112 * blue - 74 * green - 38 * red) >> 8)) as u8;
        *v = (128 + ((112 * red - 94 * green - 18 * blue) >> 8)) as u8;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn avx2(
    a: &[u8],
    b: &[u8],
    top: &mut [u8],
    bottom: &mut [u8],
    cb: &mut [u8],
    cr: &mut [u8],
) -> usize {
    use std::{arch::x86_64::*, mem::transmute};
    // Bound every plane by the number of complete input blocks up front.
    // This keeps the length checks outside the inner pixel loop.
    let a = a.as_chunks::<64>().0;
    let b = &b.as_chunks::<64>().0[..a.len()];
    let top = &mut top.as_chunks_mut::<16>().0[..a.len()];
    let bottom = &mut bottom.as_chunks_mut::<16>().0[..a.len()];
    let cb = &mut cb.as_chunks_mut::<8>().0[..a.len()];
    let cr = &mut cr.as_chunks_mut::<8>().0[..a.len()];
    // PMADDUBSW accepts one signed operand. Center the BGRA bytes at zero
    // so all three luma coefficients (including 129) can be unsigned. Both
    // partial sums and their total fit in i16, even at black and white.
    let y_coefs = _mm256_set1_epi32(i32::from_le_bytes([25, 129, 66, 0]));
    let u_coefs = _mm256_set1_epi32(i32::from_le_bytes([112, -74i8 as u8, -38i8 as u8, 0]));
    let v_coefs = _mm256_set1_epi32(i32::from_le_bytes([-18i8 as u8, -94i8 as u8, 112, 0]));
    let sign = _mm256_set1_epi8(i8::MIN);
    let pairs = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        0, 4, 1, 5, 2, 6, 3, 7, 8, 12, 9, 13, 10, 14, 11, 15,
    ));
    let high = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        1, 3, 5, 7, 9, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1,
    ));
    for i in 0..a.len() {
        // SAFETY: each source array contains exactly two complete vectors.
        // By-value bit casts impose no alignment on the captured image. All
        // byte patterns are valid for both the integer vectors and u8 arrays.
        let [a0, a1] = unsafe { transmute::<[u8; 64], [__m256i; 2]>(a[i]) };
        let [b0, b1] = unsafe { transmute::<[u8; 64], [__m256i; 2]>(b[i]) };
        let y = |left, right| {
            let dot = |p| _mm256_maddubs_epi16(y_coefs, _mm256_xor_si256(p, sign));
            let sum = _mm256_hadd_epi16(dot(left), dot(right));
            // Undo centering and add the limited-range black level in one
            // wrapping operation. The result is unsigned before the shift.
            _mm256_srli_epi16::<8>(_mm256_add_epi16(sum, _mm256_set1_epi16((110 + 16) << 8)))
        };
        let packed = _mm256_packus_epi16(y(a0, a1), y(b0, b1));
        let rows = _mm256_permutevar8x32_epi32(packed, _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7));
        // SAFETY: one packed 256-bit vector contains two 16-byte rows.
        [top[i], bottom[i]] = unsafe { transmute::<__m256i, [[u8; 16]; 2]>(rows) };

        let average = |upper, lower| {
            let sum = |p| _mm256_maddubs_epi16(_mm256_shuffle_epi8(p, pairs), _mm256_set1_epi8(1));
            let four = _mm256_add_epi16(sum(upper), sum(lower));
            _mm256_srli_epi16::<2>(_mm256_add_epi16(four, _mm256_set1_epi16(2)))
        };
        let colors = _mm256_packus_epi16(average(a0, b0), average(a1, b1));
        let uv = _mm256_hadd_epi16(
            _mm256_maddubs_epi16(colors, u_coefs),
            _mm256_maddubs_epi16(colors, v_coefs),
        );
        // The high byte is the signed dot product shifted right by eight.
        // Bring adjacent pairs back together across AVX2's 128-bit lanes,
        // then offset signed chroma by 128 by flipping the sign bit.
        let bytes = _mm256_shuffle_epi8(uv, high);
        let split = _mm_unpacklo_epi16(
            _mm256_castsi256_si128(bytes),
            _mm256_extracti128_si256::<1>(bytes),
        );
        let chroma = _mm_xor_si128(split, _mm_set1_epi8(i8::MIN));
        // SAFETY: the first eight bytes are U and the remaining eight are V.
        [cb[i], cr[i]] = unsafe { transmute::<__m128i, [[u8; 8]; 2]>(chroma) };
    }
    a.len() * 16
}

#[test]
fn full_width_scalar_rows_match_the_codec() {
    use openh264::formats::{BgraSliceU8, YUVBuffer, YUVSource};
    // Exercise the portable full-row loop even on machines that select AVX2.
    let width = 3840;
    let pixels: Vec<_> = (0..8 * width)
        .map(|i| ((i * 17) ^ (i / 23)) as u8)
        .collect();
    let expected = YUVBuffer::from_bgra8_source(BgraSliceU8::new(&pixels, (width, 2)));
    let (a, b) = pixels.split_at(width * 4);
    let mut y = vec![0; 2 * width];
    let mut u = vec![0; width / 2];
    let mut v = vec![0; width / 2];
    let (top, bottom) = y.split_at_mut(width);
    scalar(a, b, top, bottom, &mut u, &mut v);
    assert_eq!(y, expected.y());
    assert_eq!(u, expected.u());
    assert_eq!(v, expected.v());
}
