//! Central difficulty configuration.
//!
//! A [`DifficultyProfile`] describes how a reduced-strength opponent plays. Profiles are *data*:
//! they are built from one table of presets ([`PRESETS`]) and a set of smooth strength curves, and
//! can be adjusted by saved calibration results ([`CalibrationTable`]). Nothing here starts an
//! engine or searches; see `move_picker` for how a profile is used.
//!
//! Three rules are fixed by design:
//!
//! * **The blunder check is always on.** At every reduced level the root search runs at least
//!   [`BLUNDER_CHECK_DEPTH`] plies, and no move that loses more than [`MAX_BLUNDER_LOSS_CP`]
//!   against the best move can ever be chosen (a hanging queen, a walk into mate). No profile value
//!   or calibration result can loosen this: it is enforced by the profile curves, by
//!   [`DifficultyProfile::validate`] and again by the move picker itself.
//!
//! * **Maximum is the default and is never altered.** [`DifficultyProfile::default`] is the
//!   maximum profile, `full_strength` is `true` for it, and [`CalibrationTable::apply`] returns it
//!   unchanged no matter what a calibration file contains. Callers must run the ordinary search for
//!   a full-strength profile.
//! * **Target Elo is a label, not a measurement.** `target_elo` is what a level is aiming for.
//!   `estimated_elo`, `status` and the benchmark confidence interval record what was actually
//!   measured. A freshly built profile is [`CalibrationStatus::Uncalibrated`]: its parameters are
//!   starting guesses.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Lowest selectable target Elo.
pub const MIN_ELO: u32 = 100;
/// Target Elo of the full-strength preset ("Maximum", shown as 2500+).
pub const MAX_ELO: u32 = 2500;
/// Target Elo of the strongest reduced-strength preset.
const TOP_LIMITED_ELO: f64 = 2400.0;
/// The engine checks node budgets in blocks of 2048 nodes, so smaller budgets are meaningless.
/// This floor is also large enough for the blunder-check iteration to finish in normal positions.
pub const MIN_NODE_BUDGET: u64 = 16_384;
/// Blunder check: no reduced level may choose a move the search shows to lose more than this many
/// centipawns relative to the best move. It is below the value of a queen (900).
pub const MAX_BLUNDER_LOSS_CP: i32 = 800;
/// Blunder check: every reduced level searches at least this deep, so it sees a hanging piece
/// (with quiescence) and a mate in one against it.
pub const BLUNDER_CHECK_DEPTH: u8 = 2;

/// One selectable difficulty level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub label: &'static str,
    pub elo: u32,
}

/// The selectable levels, weakest first. Each name is its tier plus its *target* Elo (a label, not a
/// measurement; see [`CalibrationStatus`]). The last entry is the full-strength engine.
pub const PRESETS: [Preset; 25] = [
    Preset { label: "Beginner 100", elo: 100 },
    Preset { label: "Beginner 200", elo: 200 },
    Preset { label: "Beginner 300", elo: 300 },
    Preset { label: "Beginner 400", elo: 400 },
    Preset { label: "Beginner 500", elo: 500 },
    Preset { label: "Beginner 600", elo: 600 },
    Preset { label: "Beginner 700", elo: 700 },
    Preset { label: "Beginner 800", elo: 800 },
    Preset { label: "Beginner 900", elo: 900 },
    Preset { label: "Beginner 1000", elo: 1000 },
    Preset { label: "Intermediate 1100", elo: 1100 },
    Preset { label: "Intermediate 1200", elo: 1200 },
    Preset { label: "Intermediate 1300", elo: 1300 },
    Preset { label: "Intermediate 1400", elo: 1400 },
    Preset { label: "Intermediate 1500", elo: 1500 },
    Preset { label: "Advanced 1600", elo: 1600 },
    Preset { label: "Advanced 1700", elo: 1700 },
    Preset { label: "Advanced 1800", elo: 1800 },
    Preset { label: "Advanced 1900", elo: 1900 },
    Preset { label: "Advanced 2000", elo: 2000 },
    Preset { label: "Expert 2100", elo: 2100 },
    Preset { label: "Expert 2200", elo: 2200 },
    Preset { label: "Expert 2300", elo: 2300 },
    Preset { label: "Expert 2400", elo: 2400 },
    Preset { label: "Maximum", elo: MAX_ELO },
];

/// Index of the default preset (Maximum).
pub const DEFAULT_PRESET: usize = PRESETS.len() - 1;

/// How far a level's strength has been verified against a reference opponent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalibrationStatus {
    /// Starting parameters; no benchmark has been run.
    Uncalibrated,
    /// Measured, but with too few games or too wide a confidence interval to trust.
    Provisional,
    /// Measured strength is within tolerance of the target with an adequate sample.
    Calibrated,
    /// Calibration ran and did not reach the target within tolerance.
    NotConverged,
    /// The full-strength engine; there is nothing to calibrate.
    FullStrength,
}

/// Everything needed to play one difficulty level.
///
/// Fields other than the labels are ignored when `full_strength` is `true`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DifficultyProfile {
    pub label: String,
    /// The Elo this level aims for. A target, not a measurement.
    pub target_elo: u32,
    /// `true`: run the unmodified engine (no candidate scoring, no selection noise).
    pub full_strength: bool,
    /// Elo fed into the strength curves. Calibration moves this value, never `target_elo`.
    pub knob_elo: f64,
    /// Deepest iteration of root-move scoring (at least [`BLUNDER_CHECK_DEPTH`]).
    pub max_depth: u8,
    /// Node budget for root-move scoring (at least [`MIN_NODE_BUDGET`]).
    pub node_budget: u64,
    /// Moves worse than the best by more than this are not considered at all (centipawns). This is
    /// the blunder check; it can never exceed [`MAX_BLUNDER_LOSS_CP`].
    pub window_cp: i32,
    /// At most this many of the best moves take part in the selection.
    pub candidate_count: usize,
    /// Softmax temperature in centipawns; 0 always picks the best-scoring candidate.
    pub temperature_cp: f64,
    /// Probability that a move is replaced by a bounded mistake.
    pub blunder_prob: f64,
    /// A mistake never loses more than this many centipawns relative to the best move.
    pub blunder_cap_cp: i32,
    /// Probability of playing a mate in the search horizon when one exists.
    pub mate_find_prob: f64,
    /// Opening-book moves are allowed for this many plies from the start of the game.
    pub book_plies: u32,
    pub status: CalibrationStatus,
    /// Measured Elo from the last benchmark, if any.
    pub estimated_elo: Option<f64>,
}

impl Default for DifficultyProfile {
    /// The default difficulty is Maximum.
    fn default() -> Self {
        Self::maximum()
    }
}

impl DifficultyProfile {
    /// The full-strength engine. All reduced-strength parameters are neutral and unused.
    pub fn maximum() -> Self {
        DifficultyProfile {
            label: "Maximum".to_string(),
            target_elo: MAX_ELO,
            full_strength: true,
            knob_elo: MAX_ELO as f64,
            max_depth: 64,
            node_budget: 0,
            window_cp: 0,
            candidate_count: 1,
            temperature_cp: 0.0,
            blunder_prob: 0.0,
            blunder_cap_cp: 0,
            mate_find_prob: 1.0,
            book_plies: u32::MAX,
            status: CalibrationStatus::FullStrength,
            estimated_elo: None,
        }
    }

    /// Preset by index into [`PRESETS`]. Out-of-range indices give the default (Maximum).
    pub fn for_preset(index: usize) -> Self {
        match PRESETS.get(index) {
            Some(p) => Self::for_target_elo_labeled(p.label, p.elo),
            None => Self::maximum(),
        }
    }

    /// Profile for any target Elo. `MAX_ELO` and above give the full-strength profile; values
    /// below `MIN_ELO` are raised to it. An Elo that is not a preset is labelled "Custom <elo>".
    pub fn for_target_elo(elo: u32) -> Self {
        match PRESETS.iter().find(|p| p.elo == elo) {
            Some(p) => Self::for_target_elo_labeled(p.label, p.elo),
            None if elo >= MAX_ELO => Self::maximum(),
            None => Self::for_target_elo_labeled(&format!("Custom {}", elo.max(MIN_ELO)), elo),
        }
    }

    fn for_target_elo_labeled(label: &str, elo: u32) -> Self {
        if elo >= MAX_ELO {
            return Self::maximum();
        }
        let elo = elo.max(MIN_ELO);
        Self::from_knob(label, elo, elo as f64)
    }

    /// Builds a reduced-strength profile whose curves are evaluated at `knob_elo`.
    ///
    /// `target_elo` only labels the profile. The result is [`CalibrationStatus::Uncalibrated`].
    pub fn from_knob(label: &str, target_elo: u32, knob_elo: f64) -> Self {
        let k = knob_elo.clamp(MIN_ELO as f64, TOP_LIMITED_ELO);
        let t = (k - MIN_ELO as f64) / (TOP_LIMITED_ELO - MIN_ELO as f64);

        let window = lerp(k, &[(100.0, 700.0), (1000.0, 450.0), (1600.0, 300.0), (2400.0, 150.0)])
            .min(MAX_BLUNDER_LOSS_CP as f64);
        let blunder_prob = if k >= 2000.0 {
            0.0
        } else {
            0.35 * (1.0 - (k - 100.0) / 1900.0).powi(2)
        };
        let book_plies = if k < 1000.0 {
            0
        } else if k < 1800.0 {
            6
        } else {
            12
        };

        DifficultyProfile {
            label: label.to_string(),
            target_elo,
            full_strength: false,
            knob_elo: k,
            max_depth: lerp(
                k,
                &[
                    (100.0, 1.0), (300.0, 2.0), (700.0, 3.0), (1100.0, 4.0),
                    (1500.0, 5.0), (1900.0, 7.0), (2200.0, 9.0), (2400.0, 12.0),
                ],
            )
            .round()
            .max(BLUNDER_CHECK_DEPTH as f64) as u8,
            node_budget: ((MIN_NODE_BUDGET as f64) * 125f64.powf(t)).round() as u64,
            window_cp: window.round() as i32,
            candidate_count: lerp(k, &[(100.0, 40.0), (1000.0, 20.0), (1600.0, 10.0), (2400.0, 4.0)])
                .round() as usize,
            temperature_cp: 250.0 * 0.02f64.powf(t),
            blunder_prob,
            blunder_cap_cp: (window * 0.9).round() as i32,
            mate_find_prob: lerp(k, &[(100.0, 0.35), (400.0, 0.8), (800.0, 0.97), (1000.0, 1.0)]),
            book_plies,
            status: CalibrationStatus::Uncalibrated,
            estimated_elo: None,
        }
    }

    /// Checks that every parameter is in its valid range.
    pub fn validate(&self) -> Result<(), String> {
        if self.full_strength {
            return Ok(());
        }
        let problem = if self.max_depth < BLUNDER_CHECK_DEPTH {
            Some("max_depth is below the blunder-check depth")
        } else if self.node_budget < MIN_NODE_BUDGET {
            Some("node_budget is below the minimum needed for the blunder check")
        } else if self.window_cp < 0 {
            Some("window_cp must not be negative")
        } else if self.window_cp > MAX_BLUNDER_LOSS_CP {
            Some("window_cp exceeds the blunder-check ceiling")
        } else if self.candidate_count == 0 {
            Some("candidate_count must be at least 1")
        } else if !(self.temperature_cp >= 0.0) {
            Some("temperature_cp must be a non-negative number")
        } else if !(0.0..=1.0).contains(&self.blunder_prob) {
            Some("blunder_prob must be within 0..=1")
        } else if !(0.0..=1.0).contains(&self.mate_find_prob) {
            Some("mate_find_prob must be within 0..=1")
        } else if self.blunder_cap_cp < 0 || self.blunder_cap_cp > self.window_cp {
            Some("blunder_cap_cp must be within 0..=window_cp")
        } else {
            None
        };
        match problem {
            Some(msg) => Err(format!("{}: {}", self.label, msg)),
            None => Ok(()),
        }
    }
}

/// Piecewise-linear interpolation through `(x, y)` points sorted by `x`; clamped at both ends.
fn lerp(x: f64, points: &[(f64, f64)]) -> f64 {
    let first = points[0];
    let last = points[points.len() - 1];
    if x <= first.0 {
        return first.1;
    }
    if x >= last.0 {
        return last.1;
    }
    for pair in points.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        if x <= x1 {
            return y0 + (y1 - y0) * (x - x0) / (x1 - x0);
        }
    }
    last.1
}

/// One saved calibration result for one target level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalibrationEntry {
    pub target_elo: u32,
    /// The curve input that produced the measured strength.
    pub knob_elo: f64,
    pub estimated_elo: Option<f64>,
    /// 95% confidence interval of `estimated_elo`, if known.
    pub ci_low: Option<f64>,
    pub ci_high: Option<f64>,
    pub games: u32,
    pub status: CalibrationStatus,
    /// What the measurement was made against (opponent, version, time control).
    pub reference: String,
}

/// Saved calibration results, reusable across runs so levels are not recalibrated at start-up.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CalibrationTable {
    pub version: u32,
    pub entries: Vec<CalibrationEntry>,
}

impl CalibrationTable {
    pub const FORMAT_VERSION: u32 = 1;

    /// Loads a table. A missing file is an empty table; unreadable or invalid JSON is an error.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| format!("invalid calibration file {}: {}", path.display(), e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("cannot read calibration file {}: {}", path.display(), e)),
        }
    }

    /// Writes the table as pretty JSON.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut table = self.clone();
        table.version = Self::FORMAT_VERSION;
        let text = serde_json::to_string_pretty(&table).map_err(|e| e.to_string())?;
        std::fs::write(path, text)
            .map_err(|e| format!("cannot write calibration file {}: {}", path.display(), e))
    }

    pub fn get(&self, target_elo: u32) -> Option<&CalibrationEntry> {
        self.entries.iter().find(|e| e.target_elo == target_elo)
    }

    /// Inserts or replaces the entry for `entry.target_elo`. Entries for the full-strength level
    /// are refused: there is nothing to calibrate there.
    pub fn upsert(&mut self, entry: CalibrationEntry) -> Result<(), String> {
        if entry.target_elo >= MAX_ELO {
            return Err("the full-strength level cannot be calibrated".to_string());
        }
        match self.entries.iter_mut().find(|e| e.target_elo == entry.target_elo) {
            Some(slot) => *slot = entry,
            None => self.entries.push(entry),
        }
        Ok(())
    }

    /// Applies saved calibration to `profile`.
    ///
    /// A full-strength profile is returned unchanged, whatever the table contains.
    pub fn apply(&self, profile: DifficultyProfile) -> DifficultyProfile {
        if profile.full_strength {
            return profile;
        }
        match self.get(profile.target_elo) {
            Some(entry) if entry.knob_elo.is_finite() => {
                let mut tuned = DifficultyProfile::from_knob(
                    &profile.label,
                    profile.target_elo,
                    entry.knob_elo,
                );
                tuned.status = entry.status;
                tuned.estimated_elo = entry.estimated_elo;
                tuned
            }
            _ => profile,
        }
    }
}

/// Tier name for a target Elo ("Maximum" for the full-strength level).
pub fn tier_for(elo: u32) -> &'static str {
    match elo {
        e if e >= MAX_ELO => "Maximum",
        ..=1000 => "Beginner",
        1001..=1500 => "Intermediate",
        1501..=2000 => "Advanced",
        _ => "Expert",
    }
}

/// One selectable level as shown to a front end.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CatalogLevel {
    pub label: String,
    /// Target Elo: a goal, not a measurement.
    pub elo: u32,
    pub tier: &'static str,
    pub full_strength: bool,
    pub status: CalibrationStatus,
    /// Measured Elo from a saved benchmark; `None` until the level has been measured.
    pub estimated_elo: Option<f64>,
    pub ci_low: Option<f64>,
    pub ci_high: Option<f64>,
    /// Games behind the measurement (0 when unmeasured).
    pub games: u32,
    /// Search limits of a reduced level (`None` for full strength).
    pub max_depth: Option<u8>,
    pub node_budget: Option<u64>,
}

/// All levels, for a front end's selector and settings panel.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Catalog {
    /// Index of the level selected by default (Maximum).
    pub default_index: usize,
    pub levels: Vec<CatalogLevel>,
}

/// Builds the level catalog with saved calibration applied. Maximum is always the default and is
/// never altered by the table.
pub fn catalog(table: &CalibrationTable) -> Catalog {
    let levels = (0..PRESETS.len())
        .map(|i| {
            let profile = table.apply(DifficultyProfile::for_preset(i));
            let entry = table.get(profile.target_elo).filter(|_| !profile.full_strength);
            CatalogLevel {
                label: profile.label.clone(),
                elo: profile.target_elo,
                tier: tier_for(profile.target_elo),
                full_strength: profile.full_strength,
                status: profile.status,
                estimated_elo: profile.estimated_elo,
                ci_low: entry.and_then(|e| e.ci_low),
                ci_high: entry.and_then(|e| e.ci_high),
                games: entry.map_or(0, |e| e.games),
                max_depth: (!profile.full_strength).then_some(profile.max_depth),
                node_budget: (!profile.full_strength).then_some(profile.node_budget),
            }
        })
        .collect();
    Catalog { default_index: DEFAULT_PRESET, levels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_cover_the_requested_ladder() {
        assert_eq!(PRESETS.len(), 25);
        assert_eq!(PRESETS[0], Preset { label: "Beginner 100", elo: 100 });
        assert_eq!(PRESETS[9], Preset { label: "Beginner 1000", elo: 1000 });
        assert_eq!(PRESETS[10], Preset { label: "Intermediate 1100", elo: 1100 });
        assert_eq!(PRESETS[15], Preset { label: "Advanced 1600", elo: 1600 });
        assert_eq!(PRESETS[20], Preset { label: "Expert 2100", elo: 2100 });
        assert_eq!(PRESETS[23], Preset { label: "Expert 2400", elo: 2400 });
        assert_eq!(PRESETS[24], Preset { label: "Maximum", elo: MAX_ELO });
        assert!(PRESETS.windows(2).all(|w| w[0].elo < w[1].elo), "presets must strictly increase");
        for (i, p) in PRESETS.iter().enumerate().take(24) {
            assert_eq!(p.elo, 100 * (i as u32 + 1));
        }
    }

    #[test]
    fn every_name_is_its_tier_plus_its_target_elo() {
        for p in PRESETS.iter().take(PRESETS.len() - 1) {
            let tier = match p.elo {
                ..=1000 => "Beginner",
                1001..=1500 => "Intermediate",
                1501..=2000 => "Advanced",
                _ => "Expert",
            };
            assert_eq!(p.label, format!("{tier} {}", p.elo));
        }
        assert_eq!(PRESETS[PRESETS.len() - 1].label, "Maximum");
    }

    #[test]
    fn catalog_lists_every_level_with_maximum_as_the_untouched_default() {
        let c = catalog(&CalibrationTable::default());
        assert_eq!(c.levels.len(), 25);
        assert_eq!(c.default_index, 24);
        let max = &c.levels[c.default_index];
        assert_eq!((max.label.as_str(), max.tier, max.full_strength), ("Maximum", "Maximum", true));
        assert_eq!((max.max_depth, max.node_budget, max.estimated_elo), (None, None, None));
        assert_eq!(max.status, CalibrationStatus::FullStrength);
        for (l, p) in c.levels.iter().zip(PRESETS.iter()) {
            assert_eq!((l.label.as_str(), l.elo), (p.label, p.elo));
            assert!(l.label.starts_with(l.tier), "{} / {}", l.label, l.tier);
        }
        // Nothing is measured without a calibration table.
        for l in c.levels.iter().take(24) {
            assert_eq!((l.status, l.estimated_elo, l.games), (CalibrationStatus::Uncalibrated, None, 0), "{}", l.label);
            assert!(l.max_depth.unwrap() >= BLUNDER_CHECK_DEPTH && l.node_budget.unwrap() >= MIN_NODE_BUDGET);
        }
    }

    #[test]
    fn catalog_shows_measurements_only_where_a_calibration_entry_exists() {
        let mut table = CalibrationTable::default();
        table.upsert(entry(1500, 1600.0)).unwrap();
        table.entries.push(entry(MAX_ELO, 100.0)); // a hand-edited entry must not show up
        let c = catalog(&table);
        let l1500 = c.levels.iter().find(|l| l.elo == 1500).unwrap();
        assert_eq!(l1500.status, CalibrationStatus::Provisional);
        assert_eq!((l1500.estimated_elo, l1500.ci_low, l1500.ci_high, l1500.games), (Some(1460.0), Some(1390.0), Some(1530.0), 100));
        let l1400 = c.levels.iter().find(|l| l.elo == 1400).unwrap();
        assert_eq!((l1400.status, l1400.estimated_elo), (CalibrationStatus::Uncalibrated, None));
        let max = &c.levels[c.default_index];
        assert_eq!((max.status, max.estimated_elo, max.games), (CalibrationStatus::FullStrength, None, 0));
        assert_eq!(c.default_index, DEFAULT_PRESET);
    }

    #[test]
    fn catalog_serializes_to_json_a_front_end_can_read() {
        let v = serde_json::to_value(catalog(&CalibrationTable::default())).unwrap();
        assert_eq!(v["default_index"], 24);
        assert_eq!(v["levels"][0]["label"], "Beginner 100");
        assert_eq!(v["levels"][0]["status"], "Uncalibrated");
        assert!(v["levels"][0]["estimated_elo"].is_null());
        assert_eq!(v["levels"][24]["status"], "FullStrength");
    }

    #[test]
    fn tiers_follow_the_target_elo() {
        assert_eq!(tier_for(100), "Beginner");
        assert_eq!(tier_for(1000), "Beginner");
        assert_eq!(tier_for(1100), "Intermediate");
        assert_eq!(tier_for(1500), "Intermediate");
        assert_eq!(tier_for(1600), "Advanced");
        assert_eq!(tier_for(2000), "Advanced");
        assert_eq!(tier_for(2100), "Expert");
        assert_eq!(tier_for(2400), "Expert");
        assert_eq!(tier_for(2500), "Maximum");
        assert_eq!(tier_for(9999), "Maximum");
    }

    #[test]
    fn default_is_maximum_and_full_strength() {
        let d = DifficultyProfile::default();
        assert!(d.full_strength);
        assert_eq!(d, DifficultyProfile::maximum());
        assert_eq!(d.status, CalibrationStatus::FullStrength);
        assert_eq!(DifficultyProfile::for_preset(DEFAULT_PRESET), d);
        assert_eq!(PRESETS[DEFAULT_PRESET].label, "Maximum");
    }

    #[test]
    fn only_maximum_is_full_strength() {
        for (i, p) in PRESETS.iter().enumerate() {
            let prof = DifficultyProfile::for_preset(i);
            assert_eq!(prof.full_strength, p.elo >= MAX_ELO, "{}", p.label);
            assert_eq!(prof.label, p.label);
            assert_eq!(prof.target_elo, p.elo);
        }
    }

    #[test]
    fn elo_lookup_edges() {
        assert!(DifficultyProfile::for_target_elo(MAX_ELO).full_strength);
        assert!(DifficultyProfile::for_target_elo(3200).full_strength);
        assert!(DifficultyProfile::for_preset(999).full_strength, "unknown index falls back to Maximum");
        let low = DifficultyProfile::for_target_elo(10);
        assert!(!low.full_strength);
        assert_eq!(low.label, "Custom 100");
        assert_eq!(DifficultyProfile::for_target_elo(1237).label, "Custom 1237");
        assert_eq!(DifficultyProfile::for_target_elo(1200).label, "Intermediate 1200");
    }

    #[test]
    fn every_limited_preset_is_valid_and_uncalibrated() {
        for i in 0..PRESETS.len() - 1 {
            let p = DifficultyProfile::for_preset(i);
            p.validate().unwrap();
            assert_eq!(p.status, CalibrationStatus::Uncalibrated, "{}", p.label);
            assert!(p.estimated_elo.is_none(), "an uncalibrated level must not claim a measured Elo");
        }
        DifficultyProfile::maximum().validate().unwrap();
    }

    #[test]
    fn strength_parameters_move_the_right_way() {
        let limited: Vec<_> = (0..PRESETS.len() - 1).map(DifficultyProfile::for_preset).collect();
        for w in limited.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            assert!(b.max_depth >= a.max_depth, "depth {} -> {}", a.label, b.label);
            assert!(b.node_budget >= a.node_budget, "nodes {} -> {}", a.label, b.label);
            assert!(b.window_cp <= a.window_cp, "window {} -> {}", a.label, b.label);
            assert!(b.candidate_count <= a.candidate_count, "candidates {} -> {}", a.label, b.label);
            assert!(b.temperature_cp <= a.temperature_cp, "temperature {} -> {}", a.label, b.label);
            assert!(b.blunder_prob <= a.blunder_prob, "blunders {} -> {}", a.label, b.label);
            assert!(b.mate_find_prob >= a.mate_find_prob, "mate {} -> {}", a.label, b.label);
            assert!(b.book_plies >= a.book_plies, "book {} -> {}", a.label, b.label);
        }
        let first = &limited[0];
        let last = limited.last().unwrap();
        assert_eq!(first.max_depth, BLUNDER_CHECK_DEPTH);
        assert!(last.max_depth >= 12);
        assert!(first.blunder_prob > 0.2 && last.blunder_prob == 0.0);
    }

    #[test]
    fn validate_rejects_bad_parameters() {
        let ok = DifficultyProfile::for_target_elo(800);
        let mut p = ok.clone();
        p.max_depth = BLUNDER_CHECK_DEPTH - 1;
        assert!(p.validate().is_err(), "the blunder-check depth is mandatory");
        let mut p = ok.clone();
        p.window_cp = MAX_BLUNDER_LOSS_CP + 1;
        assert!(p.validate().is_err(), "the blunder-check ceiling is mandatory");
        let mut p = ok.clone();
        p.node_budget = 100;
        assert!(p.validate().is_err());
        let mut p = ok.clone();
        p.blunder_prob = 1.5;
        assert!(p.validate().is_err());
        let mut p = ok.clone();
        p.temperature_cp = f64::NAN;
        assert!(p.validate().is_err());
        let mut p = ok.clone();
        p.blunder_cap_cp = p.window_cp + 1;
        assert!(p.validate().is_err());
        let mut p = ok;
        p.candidate_count = 0;
        assert!(p.validate().is_err());
    }

    #[test]
    fn the_blunder_check_is_active_at_every_reduced_level() {
        for i in 0..PRESETS.len() - 1 {
            let p = DifficultyProfile::for_preset(i);
            assert!(p.max_depth >= BLUNDER_CHECK_DEPTH, "{}: depth {}", p.label, p.max_depth);
            assert!(p.window_cp <= MAX_BLUNDER_LOSS_CP, "{}: window {}", p.label, p.window_cp);
            assert!(p.blunder_cap_cp <= p.window_cp, "{}", p.label);
            assert!(p.node_budget >= MIN_NODE_BUDGET, "{}", p.label);
        }
        // Calibration may push the knob anywhere; the check must survive it.
        for knob in [-1e9, 0.0, 100.0, 777.0, 2400.0, 1e9] {
            let p = DifficultyProfile::from_knob("probe", 1000, knob);
            p.validate().unwrap();
            assert!(p.max_depth >= BLUNDER_CHECK_DEPTH && p.window_cp <= MAX_BLUNDER_LOSS_CP, "knob {knob}");
        }
    }

    #[test]
    fn lerp_interpolates_and_clamps() {
        let pts = [(0.0, 0.0), (10.0, 100.0), (20.0, 100.0)];
        assert_eq!(lerp(-5.0, &pts), 0.0);
        assert_eq!(lerp(5.0, &pts), 50.0);
        assert_eq!(lerp(15.0, &pts), 100.0);
        assert_eq!(lerp(99.0, &pts), 100.0);
    }

    fn entry(target: u32, knob: f64) -> CalibrationEntry {
        CalibrationEntry {
            target_elo: target,
            knob_elo: knob,
            estimated_elo: Some(target as f64 - 40.0),
            ci_low: Some(target as f64 - 110.0),
            ci_high: Some(target as f64 + 30.0),
            games: 100,
            status: CalibrationStatus::Provisional,
            reference: "test reference".to_string(),
        }
    }

    #[test]
    fn calibration_moves_the_knob_not_the_target() {
        let mut table = CalibrationTable::default();
        table.upsert(entry(1200, 1350.0)).unwrap();
        let tuned = table.apply(DifficultyProfile::for_target_elo(1200));
        assert_eq!(tuned.target_elo, 1200);
        assert_eq!(tuned.knob_elo, 1350.0);
        assert_eq!(tuned.status, CalibrationStatus::Provisional);
        assert_eq!(tuned.estimated_elo, Some(1160.0));
        assert_eq!(tuned.label, "Intermediate 1200");
        let untouched = table.apply(DifficultyProfile::for_target_elo(1300));
        assert_eq!(untouched, DifficultyProfile::for_target_elo(1300));
        tuned.validate().unwrap();
    }

    #[test]
    fn calibration_can_never_change_maximum() {
        let mut table = CalibrationTable::default();
        assert!(table.upsert(entry(MAX_ELO, 100.0)).is_err(), "Maximum entries are refused");
        // A hand-edited file that tries anyway must not take effect.
        table.entries.push(entry(MAX_ELO, 100.0));
        assert_eq!(table.apply(DifficultyProfile::maximum()), DifficultyProfile::maximum());
        assert_eq!(table.apply(DifficultyProfile::default()), DifficultyProfile::maximum());
    }

    #[test]
    fn calibration_ignores_non_finite_knobs() {
        let mut table = CalibrationTable::default();
        table.entries.push(entry(900, f64::NAN));
        let p = table.apply(DifficultyProfile::for_target_elo(900));
        assert_eq!(p, DifficultyProfile::for_target_elo(900));
    }

    #[test]
    fn calibration_table_round_trips_through_a_file() {
        let dir = std::env::temp_dir().join(format!("rce_difficulty_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("calibration.json");

        assert_eq!(CalibrationTable::load(&path).unwrap(), CalibrationTable::default(), "missing file = empty");

        let mut table = CalibrationTable::default();
        table.upsert(entry(500, 620.0)).unwrap();
        table.upsert(entry(500, 640.0)).unwrap(); // replaces
        table.upsert(entry(1500, 1500.0)).unwrap();
        table.save(&path).unwrap();

        let loaded = CalibrationTable::load(&path).unwrap();
        assert_eq!(loaded.version, CalibrationTable::FORMAT_VERSION);
        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(loaded.get(500).unwrap().knob_elo, 640.0);

        std::fs::write(&path, "not json").unwrap();
        assert!(CalibrationTable::load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
