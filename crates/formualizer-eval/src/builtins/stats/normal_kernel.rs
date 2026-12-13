//! Standard normal distribution helpers (CDF, PDF, inverse CDF).
//!
//! The single implementation behind `NORM.DIST`, `NORM.S.DIST`, `NORMSDIST`,
//! `CONFIDENCE.NORM` and every other normal-based builtin. Plain `f64`
//! arithmetic only (no `mul_add`, no reordering). The kernels call `exp`,
//! `ln` and `sqrt`; `exp` and `ln` come from the platform math library, so
//! results may differ by a few ULPs between platforms.

/// Helper: Standard normal CDF, Φ(z)
///
/// Cody's rational Chebyshev approximations (Math. Comp. 23, 1969; the
/// `pnorm` of R), accurate to about 1e-16 relative in both tails down to
/// the underflow limit. The Hart/West approximation used before lost
/// precision in the tails: `NORM.S.DIST(-6,TRUE)` was off by 5e-10
/// relative and `NORM.S.DIST(-9,TRUE)` by 6e-9.
#[allow(clippy::excessive_precision)]
pub(super) fn std_norm_cdf(z: f64) -> f64 {
    const A: [f64; 5] = [
        2.2352520354606839287,
        161.02823106855587881,
        1067.6894854603709582,
        18154.981253343561249,
        0.065682337918207449113,
    ];
    const B: [f64; 4] = [
        47.20258190468824187,
        976.09855173777669322,
        10260.932208618978205,
        45507.789335026729956,
    ];
    const C: [f64; 9] = [
        0.39894151208813466764,
        8.8831497943883759412,
        93.506656132177855979,
        597.27027639480026226,
        2494.5375852903726711,
        6848.1904505362823326,
        11602.651437647350124,
        9842.7148383839780218,
        1.0765576773720192317e-8,
    ];
    const D: [f64; 8] = [
        22.266688044328115691,
        235.38790178262499861,
        1519.377599407554805,
        6485.558298266760755,
        18615.571640885098091,
        34900.952721145977266,
        38912.003286093271411,
        19685.429676859990727,
    ];
    const P: [f64; 6] = [
        0.21589853405795699,
        0.1274011611602473639,
        0.022235277870649807,
        0.001421619193227893466,
        2.9112874951168792e-5,
        0.02307344176494017303,
    ];
    const Q: [f64; 5] = [
        1.28426009614491121,
        0.468238212480865118,
        0.0659881378689285515,
        0.00378239633202758244,
        7.29751555083966205e-5,
    ];

    if z.is_nan() {
        return f64::NAN;
    }
    let y = z.abs();
    if y <= 0.67448975 {
        let zsq = z * z;
        let mut num = A[4] * zsq;
        let mut den = zsq;
        for i in 0..3 {
            num = (num + A[i]) * zsq;
            den = (den + B[i]) * zsq;
        }
        return 0.5 + z * (num + A[3]) / (den + B[3]);
    }
    // Beyond R's cutoff the lower tail underflows (Φ(-37.5193) ≈ 1e-307).
    if y > 37.5193 {
        return if z > 0.0 { 1.0 } else { 0.0 };
    }
    // `ratio` is the tail mass divided by exp(-y²/2).
    let ratio = if y <= 32f64.sqrt() {
        let mut num = C[8] * y;
        let mut den = y;
        for i in 0..7 {
            num = (num + C[i]) * y;
            den = (den + D[i]) * y;
        }
        (num + C[7]) / (den + D[7])
    } else {
        let ysq = 1.0 / (y * y);
        let mut num = P[5] * ysq;
        let mut den = ysq;
        for i in 0..4 {
            num = (num + P[i]) * ysq;
            den = (den + Q[i]) * ysq;
        }
        let r = ysq * (num + P[4]) / (den + Q[4]);
        (1.0 / (2.0 * std::f64::consts::PI).sqrt() - r) / y
    };
    // exp(-y²/2) with y² split exactly as head² + (y-head)(y+head), so the
    // rounding of y² is not amplified by the exponential.
    let head = (y * 16.0).trunc() / 16.0;
    let del = (y - head) * (y + head);
    let tail = (-head * head * 0.5).exp() * (-del * 0.5).exp() * ratio;
    if z > 0.0 { 1.0 - tail } else { tail }
}

/// Helper: Standard normal PDF
pub(super) fn std_norm_pdf(z: f64) -> f64 {
    let inv_sqrt_2pi = 1.0 / (2.0 * std::f64::consts::PI).sqrt();
    inv_sqrt_2pi * (-0.5 * z * z).exp()
}

/// Helper: Inverse standard normal CDF (probit function).
///
/// Wichura's algorithm AS 241 (`PPND16`, Applied Statistics 37, 1988),
/// accurate to about 1e-16 relative. Acklam's unrefined approximation used
/// before was good to only ~1e-9: `NORM.S.INV(0.975)` was 1.959963986120195,
/// where Excel shows 1.95996398454005.
#[allow(clippy::excessive_precision)]
pub(super) fn std_norm_inv(p: f64) -> Option<f64> {
    if !(p > 0.0 && p < 1.0) {
        return None;
    }
    const A: [f64; 8] = [
        3.387_132_872_796_366_608,
        1.331_416_678_917_843_774_5e2,
        1.971_590_950_306_551_442_7e3,
        1.373_169_376_550_946_112_5e4,
        4.592_195_393_154_987_145_7e4,
        6.726_577_092_700_870_085_3e4,
        3.343_057_558_358_812_810_5e4,
        2.509_080_928_730_122_672_7e3,
    ];
    const B: [f64; 8] = [
        1.0,
        4.231_333_070_160_091_125_2e1,
        6.871_870_074_920_579_083e2,
        5.394_196_021_424_751_107_7e3,
        2.121_379_430_158_659_586_7e4,
        3.930_789_580_009_271_061e4,
        2.872_908_573_572_194_267_4e4,
        5.226_495_278_852_545_925e3,
    ];
    const C: [f64; 8] = [
        1.423_437_110_749_683_577_34,
        4.630_337_846_156_545_295_9,
        5.769_497_221_460_691_405_5,
        3.647_848_324_763_204_605_04,
        1.270_458_252_452_368_382_58,
        2.417_807_251_774_506_117_7e-1,
        2.272_384_498_926_918_458_33e-2,
        7.745_450_142_783_414_076_4e-4,
    ];
    const D: [f64; 8] = [
        1.0,
        2.053_191_626_637_758_821_87,
        1.676_384_830_183_803_849_4,
        6.897_673_349_851_000_045_5e-1,
        1.481_039_764_274_800_745_9e-1,
        1.519_866_656_361_645_719_66e-2,
        5.475_938_084_995_344_946e-4,
        1.050_750_071_644_416_843_24e-9,
    ];
    const E: [f64; 8] = [
        6.657_904_643_501_103_777_2,
        5.463_784_911_164_114_369_9,
        1.784_826_539_917_291_335_8,
        2.965_605_718_285_048_912_3e-1,
        2.653_218_952_657_612_309_3e-2,
        1.242_660_947_388_078_438_6e-3,
        2.711_555_568_743_487_578_15e-5,
        2.010_334_399_292_288_132_65e-7,
    ];
    const F: [f64; 8] = [
        1.0,
        5.998_322_065_558_879_376_9e-1,
        1.369_298_809_227_358_053_1e-1,
        1.487_536_129_085_061_485_25e-2,
        7.868_691_311_456_132_591e-4,
        1.846_318_317_510_054_681_8e-5,
        1.421_511_758_316_445_888_7e-7,
        2.044_263_103_389_939_785_64e-15,
    ];
    // Horner on coefficients stored lowest degree first.
    fn poly(c: &[f64; 8], r: f64) -> f64 {
        c.iter().rev().fold(0.0, |acc, &k| acc * r + k)
    }

    let q = p - 0.5;
    if q.abs() <= 0.425 {
        let r = 0.180625 - q * q;
        return Some(q * poly(&A, r) / poly(&B, r));
    }
    // The smaller tail, exact for either half (`1 - p` is exact for p >= 0.5).
    let tail = if q < 0.0 { p } else { 1.0 - p };
    let r = (-tail.ln()).sqrt();
    let magnitude = if r <= 5.0 {
        let r = r - 1.6;
        poly(&C, r) / poly(&D, r)
    } else {
        let r = r - 5.0;
        poly(&E, r) / poly(&F, r)
    };
    Some(if q < 0.0 { -magnitude } else { magnitude })
}
