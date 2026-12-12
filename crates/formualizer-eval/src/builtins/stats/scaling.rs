//! Power-of-two rescaling for moment sums (STDEV.S/.P, VAR.S/.P).
//!
//! Squared deviations overflow (or underflow) long before the moment they feed
//! does: `VAR(1e200, -1e200)` is `2e400 / 1` (a true `#NUM!`), but
//! `STDEV(1e308, -1e308, 1e308)` is about `1.15e308` and `CORREL` is
//! scale-invariant. Dividing every value by `2^e` is exact, so the sums are
//! computed on scaled values and the scale is restored on the final result.
//! Ordinary magnitudes take `e = 0`, which leaves every operation bit-identical.

/// Magnitudes outside `[2^-480, 2^480]` would square or cube past the `f64` range.
const SAFE_EXPONENT: i32 = 480;

/// The power-of-two exponent `e` to divide `values` by, or `0` when the
/// largest finite magnitude is already safe to square.
pub(super) fn magnitude_exponent(values: &[f64]) -> i32 {
    let max = values
        .iter()
        .map(|v| v.abs())
        .filter(|v| v.is_finite())
        .fold(0.0f64, f64::max);
    if max == 0.0 {
        return 0;
    }
    let e = max.log2().floor() as i32;
    if e.abs() > SAFE_EXPONENT { e } else { 0 }
}

/// `x * 2^e`, split in two so neither factor overflows or underflows.
#[inline]
pub(super) fn mul_pow2(x: f64, e: i32) -> f64 {
    if e == 0 {
        return x;
    }
    let half = e / 2;
    x * 2f64.powi(half) * 2f64.powi(e - half)
}

/// Sum of squared deviations from the mean, in units of `4^e`:
/// the true value is `mul_pow2(mul_pow2(ss, e), e)`.
///
/// The mean is refined by its own residual (`mean + sum(v - mean) / n`) and
/// the corrected two-pass formula `sum(d^2) - sum(d)^2 / n` drops what is
/// left of its rounding error: identical values (`0.1, 0.1, 0.1`, whose
/// naive mean is `0.10000000000000002`) give exactly `+0.0`, not ~1e-33.
pub(super) fn scaled_sum_sq_dev(nums: &[f64]) -> (f64, i32) {
    let e = magnitude_exponent(nums);
    let n = nums.len() as f64;
    let scaled = || nums.iter().map(|&v| mul_pow2(v, -e));
    let mean = scaled().sum::<f64>() / n;
    let residual = scaled().map(|v| v - mean).sum::<f64>() / n;
    let mean = if residual.is_finite() {
        mean + residual
    } else {
        mean
    };
    let (mut ss, mut sd) = (0.0, 0.0);
    for v in scaled() {
        let d = v - mean;
        ss += d * d;
        sd += d;
    }
    if ss.is_finite() && sd.is_finite() {
        ss -= sd * sd / n;
    }
    // Never negative (or `-0.0`) from the correction.
    (if ss > 0.0 || ss.is_nan() { ss } else { 0.0 }, e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_magnitudes_are_not_rescaled() {
        for v in [[1.0, 2.0, 3.0], [1e100, 2.0, 3.0], [1e-100, 0.0, -1e-100]] {
            assert_eq!(magnitude_exponent(&v), 0, "{v:?}");
        }
        assert_eq!(magnitude_exponent(&[f64::INFINITY, f64::NAN, 1.0]), 0);
        assert_ne!(magnitude_exponent(&[1e308]), 0);
        assert_ne!(magnitude_exponent(&[-1e-310]), 0);
    }

    #[test]
    fn rescaling_is_exact_for_normal_values() {
        for e in [-1000, -481, 481, 1000] {
            for v in [1.5, -3.25, 1e-5] {
                let x = mul_pow2(v, e);
                assert_eq!(mul_pow2(x, -e), v, "{v} {e}");
            }
        }
        assert!(mul_pow2(1.0, 1024).is_infinite());
    }

    #[test]
    fn identical_values_have_zero_sum_sq_dev() {
        for v in [0.1, 0.7, 1.1, 1e-3, 123.456, -0.3, 1e9 + 0.1] {
            for n in [2, 3, 7, 10] {
                let nums = vec![v; n];
                let (ss, e) = scaled_sum_sq_dev(&nums);
                assert_eq!((ss.to_bits(), e), (0f64.to_bits(), 0), "{v} x{n}");
            }
        }
        let (ss, _) = scaled_sum_sq_dev(&[0.1, 0.2, 0.3]);
        assert!((ss - 0.02).abs() < 1e-17, "{ss}");
        for base in [1e9, 1e15, -1e15] {
            let (ss, _) = scaled_sum_sq_dev(&[base + 1.0, base + 2.0, base + 3.0]);
            assert_eq!(ss, 2.0, "{base}");
        }
    }
}
