//! Automated calibration of one difficulty level.
//!
//! The level's behaviour is controlled by one scalar, the *knob Elo* (see `difficulty`): the
//! strength curves are evaluated at the knob, while the level keeps its *target*. Calibration
//! measures the level at the current knob, compares the measured Elo with the target, moves the
//! knob (a secant step on the measured response, limited to ±400 per step) and repeats.
//!
//! It stops when the measured Elo is within `tolerance` of the target, when the iteration limit is
//! reached, or when the knob cannot move any further. The outcome states honestly what happened:
//!
//! * **Calibrated**: within tolerance, and the measurement is trustworthy (moderate or high
//!   confidence).
//! * **Provisional**: within tolerance, but the sample is too small or lopsided to be sure.
//! * **NotConverged**: the target was not reached. The closest knob found is still reported.

use crate::bench::stats::Confidence;
use crate::difficulty::{CalibrationEntry, CalibrationStatus, MAX_ELO, MIN_ELO};

/// Highest knob value (the strongest reduced level).
pub const MAX_KNOB: f64 = 2400.0;
/// Largest knob change in one step.
pub const MAX_STEP: f64 = 400.0;

/// One measurement of a level at a given knob.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measurement {
    pub est_elo: f64,
    pub ci_low: f64,
    pub ci_high: f64,
    pub games: u32,
    pub bounded: bool,
    pub confidence: Confidence,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationOutcome {
    pub status: CalibrationStatus,
    /// The knob that came closest to the target.
    pub knob_elo: f64,
    pub measurement: Measurement,
    /// Every (knob, measurement) tried, in order.
    pub iterations: Vec<(f64, Measurement)>,
    pub message: String,
}

/// Calibrates one level. `measure(knob)` must play a match with the level configured at `knob`
/// and return the measured Elo.
pub fn calibrate_level(
    target: u32,
    tolerance: f64,
    max_iterations: u32,
    initial_knob: f64,
    mut measure: impl FnMut(f64) -> Result<Measurement, String>,
) -> Result<CalibrationOutcome, String> {
    if target >= MAX_ELO {
        return Err("the full-strength level cannot be calibrated".to_string());
    }
    let target_f = target as f64;
    let (lo, hi) = (MIN_ELO as f64, MAX_KNOB);
    let mut knob = initial_knob.clamp(lo, hi);
    let mut iterations: Vec<(f64, Measurement)> = Vec::new();
    let mut stop_reason: Option<&str> = None;

    for _ in 0..max_iterations.max(1) {
        let m = measure(knob)?;
        iterations.push((knob, m));
        let err = m.est_elo - target_f;
        if err.abs() <= tolerance {
            stop_reason = Some("within tolerance");
            break;
        }

        // Secant slope of measured Elo against knob, from the last two distinct knobs.
        let slope = match iterations.len() {
            0 | 1 => 1.0,
            n => {
                let (k0, m0) = iterations[n - 2];
                let (k1, m1) = iterations[n - 1];
                if (k1 - k0).abs() > 1e-9 {
                    ((m1.est_elo - m0.est_elo) / (k1 - k0)).clamp(0.3, 3.0)
                } else {
                    1.0
                }
            }
        };
        let step = (-err / slope).clamp(-MAX_STEP, MAX_STEP);
        let next = (knob + step).clamp(lo, hi);
        if (next - knob).abs() < 1.0 {
            stop_reason = Some(if err > 0.0 {
                "already at the weakest setting and still too strong"
            } else {
                "already at the strongest reduced setting and still too weak"
            });
            break;
        }
        knob = next;
    }

    let (best_knob, best) = *iterations
        .iter()
        .min_by(|a, b| (a.1.est_elo - target_f).abs().total_cmp(&(b.1.est_elo - target_f).abs()))
        .expect("at least one iteration ran");
    let best_err = best.est_elo - target_f;
    let within = best_err.abs() <= tolerance;
    let trustworthy = !best.bounded && best.confidence != Confidence::Low;
    let n = iterations.len();

    let (status, message) = if within && trustworthy {
        (
            CalibrationStatus::Calibrated,
            format!("measured {:.0} (95% CI {:.0}-{:.0}) vs target {target}, within ±{tolerance:.0}, after {n} measurement(s)", best.est_elo, best.ci_low, best.ci_high),
        )
    } else if within {
        (
            CalibrationStatus::Provisional,
            format!("measured {:.0} vs target {target} is within ±{tolerance:.0}, but {} games at {} confidence cannot confirm it; rerun with more games", best.est_elo, best.games, best.confidence.label()),
        )
    } else {
        let why = stop_reason.unwrap_or("iteration limit reached");
        (
            CalibrationStatus::NotConverged,
            format!("did not converge ({why}): closest measurement {:.0} vs target {target} (off by {:+.0}) after {n} measurement(s)", best.est_elo, best_err),
        )
    };

    Ok(CalibrationOutcome { status, knob_elo: best_knob, measurement: best, iterations, message })
}

/// The table entry for an outcome.
pub fn entry_from_outcome(target: u32, outcome: &CalibrationOutcome, reference: &str) -> CalibrationEntry {
    CalibrationEntry {
        target_elo: target,
        knob_elo: outcome.knob_elo,
        estimated_elo: Some(outcome.measurement.est_elo),
        ci_low: Some(outcome.measurement.ci_low),
        ci_high: Some(outcome.measurement.ci_high),
        games: outcome.measurement.games,
        status: outcome.status,
        reference: reference.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(est: f64, games: u32, conf: Confidence) -> Measurement {
        Measurement { est_elo: est, ci_low: est - 60.0, ci_high: est + 60.0, games, bounded: false, confidence: conf }
    }

    /// A noiseless monotone response: measured Elo = 0.7 * knob + 200.
    fn response(knob: f64) -> Result<Measurement, String> {
        Ok(m(0.7 * knob + 200.0, 200, Confidence::Moderate))
    }

    #[test]
    fn converges_on_a_monotone_response() {
        let out = calibrate_level(1500, 100.0, 8, 1500.0, response).unwrap();
        assert_eq!(out.status, CalibrationStatus::Calibrated);
        assert!((out.measurement.est_elo - 1500.0).abs() <= 100.0);
        assert!(out.knob_elo > 1500.0, "the knob had to rise to compensate: {}", out.knob_elo);
        assert!(out.iterations.len() <= 4, "{} iterations", out.iterations.len());
        assert!(out.message.contains("within ±100"));
    }

    #[test]
    fn tighter_tolerance_takes_more_iterations_but_still_converges() {
        let loose = calibrate_level(1500, 100.0, 12, 1500.0, response).unwrap();
        let tight = calibrate_level(1500, 5.0, 12, 1500.0, response).unwrap();
        assert_eq!(tight.status, CalibrationStatus::Calibrated);
        assert!((tight.measurement.est_elo - 1500.0).abs() <= 5.0);
        assert!(tight.iterations.len() >= loose.iterations.len());
    }

    #[test]
    fn a_level_already_on_target_stops_after_one_measurement() {
        let out = calibrate_level(1000, 100.0, 8, 1000.0, |_| Ok(m(1030.0, 300, Confidence::High))).unwrap();
        assert_eq!(out.iterations.len(), 1);
        assert_eq!(out.status, CalibrationStatus::Calibrated);
        assert_eq!(out.knob_elo, 1000.0);
    }

    #[test]
    fn within_tolerance_on_a_thin_sample_is_only_provisional() {
        let out = calibrate_level(800, 100.0, 8, 800.0, |_| Ok(m(850.0, 20, Confidence::Low))).unwrap();
        assert_eq!(out.status, CalibrationStatus::Provisional);
        assert!(out.message.contains("cannot confirm"), "{}", out.message);
        let bounded = calibrate_level(800, 100.0, 8, 800.0, |_| {
            Ok(Measurement { bounded: true, ..m(850.0, 200, Confidence::Moderate) })
        })
        .unwrap();
        assert_eq!(bounded.status, CalibrationStatus::Provisional, "a 0%/100% score is not a measurement");
    }

    #[test]
    fn a_flat_response_is_reported_as_not_converged() {
        // Strength does not respond to the knob at all and sits far below the target.
        let out = calibrate_level(1500, 100.0, 6, 1500.0, |_| Ok(m(900.0, 200, Confidence::Moderate))).unwrap();
        assert_eq!(out.status, CalibrationStatus::NotConverged);
        assert!(out.message.starts_with("did not converge"), "{}", out.message);
        assert!(out.iterations.len() >= 2 && out.iterations.len() <= 6);
        assert!(out.knob_elo >= MIN_ELO as f64 && out.knob_elo <= MAX_KNOB);
    }

    #[test]
    fn hitting_the_strongest_setting_without_reaching_the_target_is_not_hidden() {
        // Even the maximum knob only reaches 1800 against a 2300 target.
        let out = calibrate_level(2300, 100.0, 10, 2300.0, |k| Ok(m((k * 0.75).min(1800.0), 200, Confidence::Moderate))).unwrap();
        assert_eq!(out.status, CalibrationStatus::NotConverged);
        assert!(out.message.contains("strongest reduced setting"), "{}", out.message);
        assert_eq!(out.knob_elo, MAX_KNOB);
    }

    #[test]
    fn hitting_the_weakest_setting_without_reaching_the_target_is_not_hidden() {
        let out = calibrate_level(200, 100.0, 10, 200.0, |_| Ok(m(900.0, 200, Confidence::Moderate))).unwrap();
        assert_eq!(out.status, CalibrationStatus::NotConverged);
        assert!(out.message.contains("weakest setting"), "{}", out.message);
        assert!(out.knob_elo <= 200.0, "closest knob is the first one tried: {}", out.knob_elo);
    }

    #[test]
    fn noisy_measurements_still_converge_within_tolerance() {
        // Deterministic pseudo-noise of up to ±40 Elo on top of the monotone response.
        let mut state = 12345u64;
        let out = calibrate_level(1200, 100.0, 10, 1200.0, |k| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let noise = ((state >> 33) % 81) as f64 - 40.0;
            Ok(m(0.7 * k + 200.0 + noise, 200, Confidence::Moderate))
        })
        .unwrap();
        assert_eq!(out.status, CalibrationStatus::Calibrated, "{}", out.message);
    }

    #[test]
    fn the_closest_knob_is_returned_not_the_last_one() {
        // The first knob is closest; later (wrong-way) responses overshoot.
        let mut calls = 0;
        let out = calibrate_level(1000, 10.0, 3, 1000.0, |_| {
            calls += 1;
            Ok(m([960.0, 1400.0, 300.0][calls - 1], 200, Confidence::Moderate))
        })
        .unwrap();
        assert_eq!(out.status, CalibrationStatus::NotConverged);
        assert_eq!(out.knob_elo, 1000.0);
        assert_eq!(out.measurement.est_elo, 960.0);
    }

    #[test]
    fn measurement_errors_propagate() {
        let err = calibrate_level(1000, 100.0, 5, 1000.0, |_| Err("stockfish died".to_string())).unwrap_err();
        assert_eq!(err, "stockfish died");
    }

    #[test]
    fn maximum_cannot_be_calibrated() {
        assert!(calibrate_level(2500, 100.0, 5, 2400.0, response).is_err());
    }

    #[test]
    fn entries_record_what_was_measured() {
        let out = calibrate_level(1500, 100.0, 8, 1500.0, response).unwrap();
        let e = entry_from_outcome(1500, &out, "Stockfish test");
        assert_eq!((e.target_elo, e.status), (1500, CalibrationStatus::Calibrated));
        assert_eq!(e.knob_elo, out.knob_elo);
        assert_eq!(e.estimated_elo, Some(out.measurement.est_elo));
        assert_eq!(e.reference, "Stockfish test");
    }
}
