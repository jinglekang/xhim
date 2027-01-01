//! Experimental activation quantization for the dense projections. Embeddings,
//! final logits, attention probabilities, residuals and norms remain in f32.
use super::Matrix;
use std::arch::x86_64::*;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kernel {
    #[default]
    Float,
    Avx2,
    Vnni,
}

#[cfg(test)]
fn quantize(input: &[f32], d: usize) -> (Vec<i8>, Vec<f32>) {
    let mut q = vec![0; input.len()];
    let mut scales = Vec::with_capacity(input.len() / d);
    for (x, row) in input.chunks_exact(d).zip(q.chunks_exact_mut(d)) {
        let maximum = x.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
        let step = maximum.max(1e-7) / 127.;
        scales.push(step);
        let factor = step.recip();
        for (a, b) in x.iter().zip(row) {
            *b = (*a * factor).round_ties_even().clamp(-127., 127.) as i8;
        }
    }
    (q, scales)
}

#[target_feature(enable = "avx2")]
unsafe fn quantize_avx2(input: &[f32], d: usize, offset_u8: bool) -> (Vec<u8>, Vec<f32>) {
    let mut q = vec![0u8; input.len()];
    let mut scales = Vec::with_capacity(input.len() / d);
    let abs_mask = _mm256_castsi256_ps(_mm256_set1_epi32(0x7fff_ffff));
    let lo = _mm256_set1_ps(-127.);
    let hi = _mm256_set1_ps(127.);
    let xor_mask = _mm256_set1_epi8(if offset_u8 { -128i8 } else { 0i8 });
    let order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
    const ROUND: i32 = _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC;
    for (x, row) in input.chunks_exact(d).zip(q.chunks_exact_mut(d)) {
        let mut vmax = _mm256_setzero_ps();
        for j in (0..d).step_by(8) {
            let v = unsafe { _mm256_loadu_ps(x.as_ptr().add(j)) };
            vmax = _mm256_max_ps(vmax, _mm256_and_ps(v, abs_mask));
        }
        let m128 = _mm_max_ps(_mm256_castps256_ps128(vmax), _mm256_extractf128_ps(vmax, 1));
        let m64 = _mm_max_ps(m128, _mm_movehl_ps(m128, m128));
        let m32 = _mm_max_ss(m64, _mm_shuffle_ps(m64, m64, 1));
        let maximum = _mm_cvtss_f32(m32);
        let step = maximum.max(1e-7) / 127.;
        scales.push(step);
        let factor = _mm256_set1_ps(step.recip());
        for j in (0..d).step_by(32) {
            unsafe {
                let p = x.as_ptr().add(j);
                let q0 = _mm256_cvtps_epi32(_mm256_min_ps(
                    _mm256_max_ps(
                        _mm256_round_ps::<ROUND>(_mm256_mul_ps(_mm256_loadu_ps(p), factor)),
                        lo,
                    ),
                    hi,
                ));
                let q1 = _mm256_cvtps_epi32(_mm256_min_ps(
                    _mm256_max_ps(
                        _mm256_round_ps::<ROUND>(_mm256_mul_ps(_mm256_loadu_ps(p.add(8)), factor)),
                        lo,
                    ),
                    hi,
                ));
                let q2 = _mm256_cvtps_epi32(_mm256_min_ps(
                    _mm256_max_ps(
                        _mm256_round_ps::<ROUND>(_mm256_mul_ps(_mm256_loadu_ps(p.add(16)), factor)),
                        lo,
                    ),
                    hi,
                ));
                let q3 = _mm256_cvtps_epi32(_mm256_min_ps(
                    _mm256_max_ps(
                        _mm256_round_ps::<ROUND>(_mm256_mul_ps(_mm256_loadu_ps(p.add(24)), factor)),
                        lo,
                    ),
                    hi,
                ));
                let p01 = _mm256_packs_epi32(q0, q1);
                let p23 = _mm256_packs_epi32(q2, q3);
                let packed = _mm256_packs_epi16(p01, p23);
                let ordered = _mm256_permutevar8x32_epi32(packed, order);
                _mm256_storeu_si256(
                    row.as_mut_ptr().add(j).cast(),
                    _mm256_xor_si256(ordered, xor_mask),
                );
            }
        }
    }
    (q, scales)
}

impl Kernel {
    pub(super) fn detect() -> Self {
        Self::select(
            is_x86_feature_detected!("avx2"),
            is_x86_feature_detected!("avxvnni"),
        )
    }

    fn select(avx2: bool, vnni: bool) -> Self {
        match (avx2, vnni) {
            (false, _) => Self::Float,
            (true, true) => Self::Vnni,
            (true, false) => Self::Avx2,
        }
    }

    pub(super) fn run(self, m: &Matrix, input: &[f32], out: &mut [f32]) {
        if self == Self::Float {
            return m.run(input, out);
        }
        assert!(is_x86_feature_detected!("avx2"));
        assert!(self != Self::Vnni || is_x86_feature_detected!("avxvnni"));
        let rows = m.scales.len();
        let d = m.width;
        assert!((32..=4096).contains(&d) && d.is_multiple_of(32));
        assert!(input.len().is_multiple_of(d));
        assert_eq!(input.len() / d * rows, out.len());
        assert_eq!(m.weights.len(), d * rows);
        assert_eq!(m.row_sums.len(), rows);
        // SAFETY: runtime checks verify the required CPU features; each row is a
        // whole number of 32-byte vectors. Quantization never produces -128.
        unsafe {
            match self {
                Self::Avx2 => {
                    let (q, scales) = quantize_avx2(input, d, false);
                    let qi8 = std::slice::from_raw_parts(q.as_ptr().cast::<i8>(), q.len());
                    avx2(m, qi8, &scales, out);
                }
                Self::Vnni => {
                    let (q, scales) = quantize_avx2(input, d, true);
                    vnni(m, &q, &scales, out);
                }
                Self::Float => unreachable!(),
            }
        }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn reduce(x: __m256i) -> i32 {
    let a = _mm_add_epi32(_mm256_castsi256_si128(x), _mm256_extracti128_si256(x, 1));
    let b = _mm_add_epi32(a, _mm_shuffle_epi32(a, 0b0100_1110));
    _mm_cvtsi128_si32(_mm_add_epi32(b, _mm_shuffle_epi32(b, 0b1011_0001)))
}

const ROW_BLOCK: usize = 64;

// Keep unsigned |w| (up to 128) paired with signed(x, w) in [-127, 127] so
// adjacent products fit i16 without saturation (2*128*127 = 32512).
macro_rules! tile_avx2 {
    ($m:ident, $r0:ident, $r1:ident, $inputs:ident, $scales:ident, $output:ident, $out_base:ident, $n:literal) => {{
        let d = $m.width;
        let rows = $m.scales.len();
        let ones = _mm256_set1_epi16(1);
        let mut r = $r0;
        while r + 1 < $r1 {
            let w0_row = &$m.weights[r * d..(r + 1) * d];
            let w1_row = &$m.weights[(r + 1) * d..(r + 2) * d];
            let mut sums0 = [_mm256_setzero_si256(); $n];
            let mut sums1 = [_mm256_setzero_si256(); $n];
            for j in (0..d).step_by(32) {
                unsafe {
                    let w0 = _mm256_loadu_si256(w0_row.as_ptr().add(j).cast());
                    let a0 = _mm256_abs_epi8(w0);
                    let w1 = _mm256_loadu_si256(w1_row.as_ptr().add(j).cast());
                    let a1 = _mm256_abs_epi8(w1);
                    for k in 0..$n {
                        let x = _mm256_loadu_si256($inputs.as_ptr().add(d * k + j).cast());
                        let s0 = _mm256_sign_epi8(x, w0);
                        let p0 = _mm256_maddubs_epi16(a0, s0);
                        sums0[k] = _mm256_add_epi32(sums0[k], _mm256_madd_epi16(p0, ones));
                        let s1 = _mm256_sign_epi8(x, w1);
                        let p1 = _mm256_maddubs_epi16(a1, s1);
                        sums1[k] = _mm256_add_epi32(sums1[k], _mm256_madd_epi16(p1, ones));
                    }
                }
            }
            for k in 0..$n {
                let s = $scales[k];
                let idx = $out_base + k * rows + r;
                $output[idx] = reduce(sums0[k]) as f32 * s * $m.scales[r] + $m.bias[r];
                $output[idx + 1] = reduce(sums1[k]) as f32 * s * $m.scales[r + 1] + $m.bias[r + 1];
            }
            r += 2;
        }
        if r < $r1 {
            let weights = &$m.weights[r * d..(r + 1) * d];
            let mut sums = [_mm256_setzero_si256(); $n];
            for j in (0..d).step_by(32) {
                unsafe {
                    let w = _mm256_loadu_si256(weights.as_ptr().add(j).cast());
                    let abs = _mm256_abs_epi8(w);
                    for (k, accum) in sums.iter_mut().enumerate() {
                        let x = _mm256_loadu_si256($inputs.as_ptr().add(d * k + j).cast());
                        let signed = _mm256_sign_epi8(x, w);
                        let p = _mm256_maddubs_epi16(abs, signed);
                        *accum = _mm256_add_epi32(*accum, _mm256_madd_epi16(p, ones));
                    }
                }
            }
            for (k, s) in sums.into_iter().enumerate() {
                $output[$out_base + k * rows + r] =
                    reduce(s) as f32 * $scales[k] * $m.scales[r] + $m.bias[r];
            }
        }
    }};
}

// Offset activations by +128 into u8 so VNNI dpbusd directly multiplies
// u8 * i8 -> i32 without sign-flipping, then subtract 128 * row_sum[r].
macro_rules! tile_vnni {
    ($m:ident, $r0:ident, $r1:ident, $inputs:ident, $scales:ident, $output:ident, $out_base:ident, $n:literal) => {{
        let d = $m.width;
        let rows = $m.scales.len();
        let mut r = $r0;
        while r + 1 < $r1 {
            let w0_row = &$m.weights[r * d..(r + 1) * d];
            let w1_row = &$m.weights[(r + 1) * d..(r + 2) * d];
            let mut sums0 = [_mm256_setzero_si256(); $n];
            let mut sums1 = [_mm256_setzero_si256(); $n];
            for j in (0..d).step_by(32) {
                unsafe {
                    let w0 = _mm256_loadu_si256(w0_row.as_ptr().add(j).cast());
                    let w1 = _mm256_loadu_si256(w1_row.as_ptr().add(j).cast());
                    for k in 0..$n {
                        let x = _mm256_loadu_si256($inputs.as_ptr().add(d * k + j).cast());
                        sums0[k] = _mm256_dpbusd_avx_epi32(sums0[k], x, w0);
                        sums1[k] = _mm256_dpbusd_avx_epi32(sums1[k], x, w1);
                    }
                }
            }
            let bias0 = 128 * $m.row_sums[r];
            let bias1 = 128 * $m.row_sums[r + 1];
            let sc0 = $m.scales[r];
            let sc1 = $m.scales[r + 1];
            let b0 = $m.bias[r];
            let b1 = $m.bias[r + 1];
            for k in 0..$n {
                let s = $scales[k];
                let idx = $out_base + k * rows + r;
                $output[idx] = (reduce(sums0[k]) - bias0) as f32 * s * sc0 + b0;
                $output[idx + 1] = (reduce(sums1[k]) - bias1) as f32 * s * sc1 + b1;
            }
            r += 2;
        }
        if r < $r1 {
            let weights = &$m.weights[r * d..(r + 1) * d];
            let mut sums = [_mm256_setzero_si256(); $n];
            for j in (0..d).step_by(32) {
                unsafe {
                    let w = _mm256_loadu_si256(weights.as_ptr().add(j).cast());
                    for (k, accum) in sums.iter_mut().enumerate() {
                        let x = _mm256_loadu_si256($inputs.as_ptr().add(d * k + j).cast());
                        *accum = _mm256_dpbusd_avx_epi32(*accum, x, w);
                    }
                }
            }
            let bias = 128 * $m.row_sums[r];
            let sc = $m.scales[r];
            let b = $m.bias[r];
            for (k, s) in sums.into_iter().enumerate() {
                $output[$out_base + k * rows + r] = (reduce(s) - bias) as f32 * $scales[k] * sc + b;
            }
        }
    }};
}

#[target_feature(enable = "avx2")]
unsafe fn avx2(m: &Matrix, inputs: &[i8], scales: &[f32], output: &mut [f32]) {
    let rows = m.scales.len();
    for r0 in (0..rows).step_by(ROW_BLOCK) {
        let r1 = (r0 + ROW_BLOCK).min(rows);
        let mut inp = inputs;
        let mut sc = scales;
        let mut out_base = 0;
        while !sc.is_empty() {
            let n = match sc.len() {
                1 => {
                    tile_avx2!(m, r0, r1, inp, sc, output, out_base, 1);
                    1
                }
                2 | 3 => {
                    tile_avx2!(m, r0, r1, inp, sc, output, out_base, 2);
                    2
                }
                _ => {
                    tile_avx2!(m, r0, r1, inp, sc, output, out_base, 4);
                    4
                }
            };
            sc = &sc[n..];
            inp = &inp[n * m.width..];
            out_base += n * rows;
        }
    }
}

#[target_feature(enable = "avx2,avxvnni")]
unsafe fn vnni(m: &Matrix, inputs: &[u8], scales: &[f32], output: &mut [f32]) {
    let rows = m.scales.len();
    for r0 in (0..rows).step_by(ROW_BLOCK) {
        let r1 = (r0 + ROW_BLOCK).min(rows);
        let mut inp = inputs;
        let mut sc = scales;
        let mut out_base = 0;
        while !sc.is_empty() {
            let n = match sc.len() {
                1 => {
                    tile_vnni!(m, r0, r1, inp, sc, output, out_base, 1);
                    1
                }
                2 | 3 => {
                    tile_vnni!(m, r0, r1, inp, sc, output, out_base, 2);
                    2
                }
                4 | 5 => {
                    tile_vnni!(m, r0, r1, inp, sc, output, out_base, 4);
                    4
                }
                _ => {
                    tile_vnni!(m, r0, r1, inp, sc, output, out_base, 6);
                    6
                }
            };
            sc = &sc[n..];
            inp = &inp[n * m.width..];
            out_base += n * rows;
        }
    }
}

#[test]
fn dispatch_requires_avx2_and_prefers_vnni() {
    assert_eq!(Kernel::select(false, false), Kernel::Float);
    assert_eq!(Kernel::select(false, true), Kernel::Float);
    assert_eq!(Kernel::select(true, false), Kernel::Avx2);
    assert_eq!(Kernel::select(true, true), Kernel::Vnni);
    let model = super::tests::sample_model(3);
    let detected = model.quantized_session().cache.kernel;
    if is_x86_feature_detected!("avx2") {
        assert_eq!(model.avx2_session().unwrap().cache.kernel, Kernel::Avx2);
        let expected = if is_x86_feature_detected!("avxvnni") {
            Kernel::Vnni
        } else {
            Kernel::Avx2
        };
        assert_eq!(detected, expected);
    } else {
        assert!(model.avx2_session().is_none());
        assert_eq!(detected, Kernel::Float);
    }
}

#[test]
fn signed_extremes_match_exact_quantized_scalar_on_partial_tiles() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    for width in [64, 384, 4096] {
        let mut m = super::tests::matrix(13, width);
        m.weights[..width].fill(-128);
        m.weights[width..2 * width].fill(127);
        m.row_sums = Matrix::compute_row_sums(&m.weights, width);
        let rows = m.scales.len();
        let input: Vec<_> = (0..16 * width)
            .map(|i| match i / width {
                0 => 1.,
                1 => -1.,
                2 => 0.,
                _ => (i as f32).sin(),
            })
            .collect();
        let (q, scales) = quantize(&input, width);
        for kernel in [Kernel::Avx2, Kernel::detect()] {
            for n in 1..=16 {
                let mut out = vec![0.; n * rows];
                kernel.run(&m, &input[..width * n], &mut out);
                for (i, row) in out.chunks_exact(rows).enumerate() {
                    for (r, &actual) in row.iter().enumerate() {
                        let dot: i32 = q[i * width..][..width]
                            .iter()
                            .zip(m.row(r))
                            .map(|(&x, &w)| i32::from(x) * i32::from(w))
                            .sum();
                        assert_eq!(actual, dot as f32 * scales[i] * m.scales[r] + m.bias[r]);
                    }
                }
            }
        }
    }
}
