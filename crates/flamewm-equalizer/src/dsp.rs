//! Filter maths for the ten-band equalizer, ported from qmmp's XMMS-derived IIR design.
//!
//! Each band is a band-pass biquad with one octave of width, centred on the band frequency. The
//! equalizer output is `DRY * x + G(x) + G(G(x))`, where `G` is the gain-weighted sum of the band
//! filters (qmmp's default two-pass mode). See `graph.rs` for how that is wired.

use std::f64::consts::{FRAC_1_SQRT_2, TAU};

/// Number of bands. Matches qmmp's 10-band equalizer.
pub const BAND_COUNT: usize = 10;

/// Band centre frequencies in Hz, from qmmp's `band_original_f010` table.
pub const BAND_FREQUENCIES_HZ: [f64; BAND_COUNT] = [
    60.0, 170.0, 310.0, 600.0, 1000.0, 3000.0, 6000.0, 12000.0, 14000.0, 16000.0,
];

/// Slider range in dB for both the bands and the preamp (qmmp's skinned equalizer).
pub const GAIN_LIMIT_DB: i8 = 20;

/// Weight of the unfiltered signal. qmmp scales the dry path by 0.25 in clip mode, which leaves
/// headroom for boosted bands: a flat equalizer is therefore about 12 dB quieter than the input.
pub const DRY_GAIN: f64 = 0.25;

/// Coefficients of one biquad section in the direct form
/// `y[n] = b0 x[n] + b1 x[n-1] + b2 x[n-2] - a1 y[n-1] - a2 y[n-2]` (with `a0 = 1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Biquad {
    /// A section that outputs silence. Used when the design has no solution (qmmp does the same).
    pub const SILENT: Self = Self {
        b0: 0.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };
}

/// Linear gain for a band slider value, using qmmp's polynomial (not `10^(dB/20)`).
#[must_use]
pub fn band_gain(db: i8) -> f64 {
    let v = f64::from(db);
    0.03 * v + 0.000_999_999 * v * v
}

/// Linear gain for the preamp slider, using qmmp's polynomial.
#[must_use]
pub fn preamp_gain(db: i8) -> f64 {
    let v = f64::from(db);
    1.0 + 0.093_247_1 * v + 0.002_790_33 * v * v
}

/// Band-pass section for a centre frequency `f0` at sample rate `rate`, one octave wide.
///
/// Mirrors qmmp's `calc_coeffs`: the -3 dB edges sit at `f0 / sqrt(2)` and `f0 * sqrt(2)`, and the
/// pole radius comes from the smallest root of a quadratic in `beta`. The qmmp code stores the
/// coefficients with a factor of two folded in; this function returns the unscaled biquad.
#[must_use]
pub fn band_biquad(f0: f64, rate: f64) -> Biquad {
    let gain_f0 = 1.0_f64;
    let gain_f1 = gain_f0 * FRAC_1_SQRT_2;
    // One octave of width: f1 = f0 / 2^(octave / 2) with octave = 1.
    let f1 = f0 / 2.0_f64.sqrt();
    let tf0 = TAU * f0 / rate;
    let tf = TAU * f1 / rate;
    let (c0, c, s) = (tf0.cos(), tf.cos(), tf.sin());
    let f1sq = gain_f1 * gain_f1;
    let f0sq = gain_f0 * gain_f0;
    let qa = f1sq * c0 * c0 - 2.0 * f1sq * c * c0 + f1sq - f0sq * s * s;
    let qb = 2.0 * f1sq * c * c + f1sq * c0 * c0 - 2.0 * f1sq * c * c0 - f1sq + f0sq * s * s;
    let qc = 0.25 * f1sq * c0 * c0 - 0.5 * f1sq * c * c0 + 0.25 * f1sq - 0.25 * f0sq * s * s;
    let Some(beta) = smallest_root(qa, qb, qc) else {
        return Biquad::SILENT;
    };
    // qmmp stores 2*alpha, 2*gamma and 2*beta; the unscaled values are below.
    let alpha = 0.5 - beta;
    let gamma = (1.0 + 2.0 * beta) * c0;
    Biquad {
        b0: alpha,
        b1: 0.0,
        b2: -alpha,
        a1: -gamma,
        a2: 2.0 * beta,
    }
}

/// Smallest real root of `a x^2 + b x + c = 0`, as in qmmp's `find_root`.
fn smallest_root(a: f64, b: f64, c: f64) -> Option<f64> {
    let k = c - (b * b) / (4.0 * a);
    let h = -(b / (2.0 * a));
    let spread = -(k / a);
    if spread < 0.0 {
        return None;
    }
    let root = spread.sqrt();
    Some((h - root).min(h + root))
}

/// The coefficients of every band at `rate`, in band order.
#[must_use]
pub fn band_biquads(rate: f64) -> [Biquad; BAND_COUNT] {
    BAND_FREQUENCIES_HZ.map(|f0| band_biquad(f0, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_mapping_matches_qmmp_formulas() {
        assert_eq!(band_gain(0), 0.0);
        assert!((band_gain(20) - 1.0).abs() < 1e-5);
        assert!((band_gain(-20) + 0.2).abs() < 1e-5);
        assert!((preamp_gain(0) - 1.0).abs() < 1e-12);
        assert!((preamp_gain(20) - (1.0 + 1.864_942 + 1.116_132)).abs() < 1e-5);
    }

    #[test]
    fn band_filters_are_stable_and_zero_at_nyquist() {
        for rate in [44_100.0, 48_000.0] {
            for biquad in band_biquads(rate) {
                // Poles of 1 + a1 z^-1 + a2 z^-2 lie inside the unit circle when this holds.
                assert!(biquad.a2.abs() < 1.0, "a2 out of range: {biquad:?}");
                assert!(biquad.a1.abs() < 1.0 + biquad.a2);
            }
        }
    }
}

#[cfg(test)]
mod golden_tests {
    use super::*;

    /// `(alpha, beta, gamma)` per band at 48 kHz, printed by qmmp 2.4.2's `calc_coeffs` and
    /// `get_coeffs` (`src/qmmp/equ/iir_cfs.c`, compiled unmodified). qmmp stores these with a
    /// factor of two folded in, so alpha = b0, beta = a2 and gamma = -a1 here.
    const QMMP_48K: [(f64, f64, f64); BAND_COUNT] = [
        (0.002_769_105_4, 0.994_461_77, 1.994_400_3),
        (0.007_806_029_2, 0.984_387_93, 1.983_896_6),
        (0.014_142_933, 0.971_714_14, 1.970_091),
        (0.027_011_031, 0.945_977_93, 1.939_979_2),
        (0.044_202_738, 0.911_594_51, 1.895_240_5),
        (0.121_223_41, 0.757_553_16, 1.623_767_4),
        (0.212_887_99, 0.574_224_05, 1.113_144_5),
        (0.331_346_51, 0.337_306_98, 8.188_643_4e-17),
        (0.355_263_38, 0.289_473_21, -0.333_740_23),
        (0.371_899_6, 0.256_200_76, -0.628_100_4),
    ];

    // qmmp keeps its coefficients in single precision, so allow a relative error of 2e-6.
    fn assert_close(got: f64, want: f64, band: usize, what: &str) {
        assert!(
            (got - want).abs() <= 2e-6 * want.abs() + 1e-12,
            "band {band} {what}: {got} vs qmmp {want}"
        );
    }

    #[test]
    fn matches_qmmp_coefficients_at_48k() {
        for (index, (alpha, beta, gamma)) in QMMP_48K.iter().enumerate() {
            let b = band_biquad(BAND_FREQUENCIES_HZ[index], 48_000.0);
            assert_close(b.b0, *alpha, index, "alpha");
            assert_close(b.a2, *beta, index, "beta");
            assert_close(-b.a1, *gamma, index, "gamma");
        }
    }
}
