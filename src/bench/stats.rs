//! Match statistics: score, Elo difference, confidence intervals.
//!
//! Everything here is pure arithmetic on win/draw/loss counts, so it can be tested exactly.
//!
//! * Score = (wins + 0.5 × draws) / games.
//! * Elo difference = 400 × log10(score / (1 − score)).
//! * A 0% or 100% score has no finite Elo difference. The point estimate is then computed from a
//!   score smoothed by half a game (`(points + 0.5) / (games + 1)`), and the result is flagged
//!   `bounded`: it is a limit that the sample cannot resolve, not a measurement.
//! * The 95% interval uses the trinomial variance of the per-game results (draws count), falling
//!   back to a Wilson interval when that variance is zero or the score is at an extreme.
//!   Interval ends are clamped to the same half-game bounds so they stay finite.

use serde::{Deserialize, Serialize};

/// Two-sided 95% normal quantile.
pub const Z95: f64 = 1.959964;

/// Win/draw/loss counts from the candidate's point of view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub wins: u32,
    pub draws: u32,
    pub losses: u32,
}

impl Record {
    pub fn games(&self) -> u32 {
        self.wins + self.draws + self.losses
    }

    pub fn points(&self) -> f64 {
        self.wins as f64 + 0.5 * self.draws as f64
    }

    /// `(wins + 0.5 × draws) / games`, or `None` with no games.
    pub fn score(&self) -> Option<f64> {
        match self.games() {
            0 => None,
            n => Some(self.points() / n as f64),
        }
    }
}

/// Elo difference for a score strictly between 0 and 1 (±infinity at the ends).
pub fn elo_from_score(score: f64) -> f64 {
    400.0 * (score / (1.0 - score)).log10()
}

/// Expected score for an Elo difference.
pub fn score_from_elo(elo_diff: f64) -> f64 {
    1.0 / (1.0 + 10f64.powf(-elo_diff / 400.0))
}

/// Elo difference of the candidate over its opponent, with a 95% interval.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EloEstimate {
    pub games: u32,
    pub score: f64,
    pub elo_diff: f64,
    pub ci_low: f64,
    pub ci_high: f64,
    /// The score was 0% or 100%: `elo_diff` is a bound, not a measurement.
    pub bounded: bool,
}

impl EloEstimate {
    /// Half the width of the 95% interval, in Elo.
    pub fn half_width(&self) -> f64 {
        (self.ci_high - self.ci_low) / 2.0
    }
}

/// How far an estimate can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Confidence {
    /// Too few games, too wide an interval, or a score near 0% / 100%: label results provisional.
    Low,
    /// At least 100 games, interval within ±150 Elo, score between 15% and 85%.
    Moderate,
    /// At least 500 games, interval within ±50 Elo, score between 15% and 85%.
    High,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::Low => "low (provisional)",
            Confidence::Moderate => "moderate",
            Confidence::High => "high",
        }
    }
}

pub fn confidence(e: &EloEstimate) -> Confidence {
    let informative = e.score > 0.15 && e.score < 0.85 && !e.bounded;
    let hw = e.half_width();
    if !informative || e.games < 100 || hw > 150.0 {
        Confidence::Low
    } else if e.games >= 500 && hw <= 50.0 {
        Confidence::High
    } else {
        Confidence::Moderate
    }
}

fn wilson(points: f64, n: f64) -> (f64, f64) {
    let p = points / n;
    let z2 = Z95 * Z95;
    let denom = 1.0 + z2 / n;
    let centre = (p + z2 / (2.0 * n)) / denom;
    let half = Z95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / denom;
    (centre - half, centre + half)
}

/// Estimates the Elo difference from a record. `None` when there are no games.
pub fn estimate(rec: Record) -> Option<EloEstimate> {
    let games = rec.games();
    if games == 0 {
        return None;
    }
    let n = games as f64;
    let points = rec.points();
    let score = points / n;
    let eps = 0.5 / (n + 1.0);
    let bounded = score <= 0.0 || score >= 1.0;
    let used = if bounded { (points + 0.5) / (n + 1.0) } else { score };

    let variance = (rec.wins as f64 * (1.0 - score).powi(2)
        + rec.draws as f64 * (0.5 - score).powi(2)
        + rec.losses as f64 * score.powi(2))
        / n;
    let (lo, hi) = if !bounded && variance > 0.0 {
        let se = (variance / n).sqrt();
        (score - Z95 * se, score + Z95 * se)
    } else {
        wilson(points, n)
    };
    let lo = lo.clamp(eps, 1.0 - eps);
    let hi = hi.clamp(eps, 1.0 - eps);

    Some(EloEstimate {
        games,
        score,
        elo_diff: elo_from_score(used),
        ci_low: elo_from_score(lo),
        ci_high: elo_from_score(hi),
        bounded,
    })
}

/// An estimate of the candidate's own Elo: the reference opponent's Elo plus the measured
/// difference. Only as meaningful as the reference's rating scale and the sample size.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AbsoluteElo {
    pub elo: f64,
    pub ci_low: f64,
    pub ci_high: f64,
}

pub fn absolute(reference_elo: f64, e: &EloEstimate) -> AbsoluteElo {
    AbsoluteElo {
        elo: reference_elo + e.elo_diff,
        ci_low: reference_elo + e.ci_low,
        ci_high: reference_elo + e.ci_high,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(w: u32, d: u32, l: u32) -> Record {
        Record { wins: w, draws: d, losses: l }
    }

    #[test]
    fn score_counts_draws_as_half() {
        assert_eq!(rec(3, 2, 5).score(), Some(0.4));
        assert_eq!(rec(0, 0, 0).score(), None);
        assert_eq!(rec(10, 0, 0).score(), Some(1.0));
        assert_eq!(rec(0, 10, 0).score(), Some(0.5));
    }

    #[test]
    fn elo_formula_matches_known_values() {
        assert!(elo_from_score(0.5).abs() < 1e-12);
        assert!((elo_from_score(0.75) - 190.848_501_887_864_5).abs() < 1e-9); // 400·log10(3)
        assert!((elo_from_score(0.25) + 190.848_501_887_864_5).abs() < 1e-9);
        assert!((elo_from_score(0.64) - 100.0).abs() < 0.2, "64% is about +100 Elo");
        assert_eq!(elo_from_score(1.0), f64::INFINITY);
        assert_eq!(elo_from_score(0.0), f64::NEG_INFINITY);
    }

    #[test]
    fn score_and_elo_are_inverse() {
        for elo in [-800.0, -250.0, -1.0, 0.0, 37.0, 400.0, 900.0] {
            assert!((elo_from_score(score_from_elo(elo)) - elo).abs() < 1e-9);
        }
        assert!((score_from_elo(0.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn even_match_is_zero_with_the_expected_interval() {
        let e = estimate(rec(40, 20, 40)).unwrap();
        assert_eq!(e.games, 100);
        assert!(e.elo_diff.abs() < 1e-9 && !e.bounded);
        // SE of the score is sqrt(0.2 / 100) = 0.0447, so +-0.0876 in score, about +-61 Elo.
        assert!((55.0..67.0).contains(&e.half_width()), "half width {}", e.half_width());
        assert!(e.ci_low < 0.0 && e.ci_high > 0.0);
        assert!((e.ci_low + e.ci_high).abs() < 3.0, "interval is roughly symmetric around 0");
    }

    #[test]
    fn more_games_give_a_tighter_interval() {
        let w100 = estimate(rec(40, 20, 40)).unwrap().half_width();
        let w500 = estimate(rec(200, 100, 200)).unwrap().half_width();
        let w1000 = estimate(rec(400, 200, 400)).unwrap().half_width();
        assert!(w100 > w500 && w500 > w1000);
        assert!((w100 / w500 - 5f64.sqrt()).abs() < 0.1, "width shrinks like 1/sqrt(n)");
    }

    #[test]
    fn draws_narrow_the_interval() {
        let decisive = estimate(rec(50, 0, 50)).unwrap().half_width();
        let drawish = estimate(rec(25, 50, 25)).unwrap().half_width();
        assert!(drawish < decisive);
    }

    #[test]
    fn a_clean_sweep_is_bounded_and_finite() {
        let all_wins = estimate(rec(20, 0, 0)).unwrap();
        assert!(all_wins.bounded);
        assert!(all_wins.elo_diff.is_finite() && all_wins.elo_diff > 300.0);
        assert!(all_wins.ci_low.is_finite() && all_wins.ci_high.is_finite());
        assert!(all_wins.ci_low < all_wins.elo_diff, "the lower end must show the uncertainty");

        let all_losses = estimate(rec(0, 0, 20)).unwrap();
        assert!(all_losses.bounded && all_losses.elo_diff < -300.0 && all_losses.elo_diff.is_finite());
        assert!((all_wins.elo_diff + all_losses.elo_diff).abs() < 1e-9, "symmetric");
        assert!(estimate(rec(0, 0, 0)).is_none());
    }

    #[test]
    fn a_bigger_sweep_gives_a_bigger_bound() {
        let small = estimate(rec(10, 0, 0)).unwrap().elo_diff;
        let large = estimate(rec(100, 0, 0)).unwrap().elo_diff;
        assert!(large > small);
    }

    #[test]
    fn estimates_increase_with_wins() {
        let mut last = f64::NEG_INFINITY;
        for wins in 0..=20u32 {
            let e = estimate(rec(wins, 0, 20 - wins)).unwrap().elo_diff;
            assert!(e > last, "{wins} wins");
            last = e;
        }
    }

    #[test]
    fn all_draws_is_an_even_match_with_a_conservative_wilson_interval() {
        // Zero per-game variance would give a zero-width interval, so the Wilson fallback treats
        // the games as binary: wide on purpose (about +-105 Elo at 40 games).
        let e = estimate(rec(0, 40, 0)).unwrap();
        assert!(e.elo_diff.abs() < 1e-9);
        assert!((60.0..150.0).contains(&e.half_width()), "{}", e.half_width());
        assert!(estimate(rec(0, 400, 0)).unwrap().half_width() < e.half_width());
    }

    #[test]
    fn confidence_labels_follow_the_documented_rules() {
        assert_eq!(confidence(&estimate(rec(10, 5, 10)).unwrap()), Confidence::Low, "25 games");
        assert_eq!(confidence(&estimate(rec(40, 20, 40)).unwrap()), Confidence::Moderate);
        assert_eq!(confidence(&estimate(rec(200, 100, 200)).unwrap()), Confidence::High);
        assert_eq!(confidence(&estimate(rec(100, 0, 0)).unwrap()), Confidence::Low, "bounded");
        assert_eq!(confidence(&estimate(rec(3, 2, 95)).unwrap()), Confidence::Low, "score near 0%");
        assert_eq!(confidence(&estimate(rec(45, 0, 55)).unwrap()), Confidence::Moderate);
    }

    #[test]
    fn absolute_elo_adds_the_reference_rating() {
        let e = estimate(rec(60, 0, 40)).unwrap();
        let a = absolute(1500.0, &e);
        assert!((a.elo - (1500.0 + e.elo_diff)).abs() < 1e-9);
        assert!(a.ci_low < a.elo && a.elo < a.ci_high);
    }
}
