//! Volume units. obs-websocket reports a channel as a linear multiplier (`inputVolumeMul`) and
//! in decibels (`inputVolumeDb`); a client may set either.

/// What `inputVolumeDb` reports for silence (a multiplier of 0). OBS and the egui adapter both use
/// -100, not minus infinity (JSON has none).
pub const SILENCE_DB: f64 = -100.0;

/// Linear multiplier to decibels: `20 * log10(mul)`; 0, negative and non-finite input give
/// [`SILENCE_DB`].
pub fn mul_to_db(mul: f64) -> f64 {
    if mul.is_finite() && mul > 0.0 {
        20.0 * mul.log10()
    } else {
        SILENCE_DB
    }
}

/// Decibels to a linear multiplier: `10^(db / 20)`. Note `db_to_mul(-100.0)` is `1e-5`, not 0: the
/// egui adapter does the same, so a client that sets -100 dB gets a nearly silent, not zero, fader.
pub fn db_to_mul(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// The multiplier a reply reports: finite and not negative, else 0.
pub(crate) fn sane_mul(mul: f64) -> f64 {
    if mul.is_finite() && mul > 0.0 {
        mul
    } else {
        0.0
    }
}
