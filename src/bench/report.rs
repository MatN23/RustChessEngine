//! Benchmark results: per-level summaries and the terminal / JSON / CSV reports.

use crate::bench::runner::{aggregate, GameRecord};
use crate::bench::stats::{absolute, confidence, estimate, Confidence};
use crate::difficulty::{CalibrationStatus, DifficultyProfile};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The measured result for one difficulty level.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LevelResult {
    pub label: String,
    /// What the level aims for. Not a measurement.
    pub target_elo: u32,
    pub full_strength: bool,
    pub knob_elo: f64,
    pub calibration_status: CalibrationStatus,
    pub reference: String,
    pub reference_elo: Option<f64>,
    pub reference_note: String,
    pub games: u32,
    pub wins: u32,
    pub draws: u32,
    pub losses: u32,
    pub win_pct: f64,
    /// (wins + 0.5 × draws) / games, in percent.
    pub score_pct: f64,
    pub elo_diff: f64,
    pub elo_diff_ci_low: f64,
    pub elo_diff_ci_high: f64,
    /// Reference Elo plus the measured difference (None when the reference has no Elo).
    pub estimated_elo: Option<f64>,
    pub estimated_elo_ci_low: Option<f64>,
    pub estimated_elo_ci_high: Option<f64>,
    /// 0% or 100% score: the Elo figures are bounds, not measurements.
    pub bounded: bool,
    pub confidence: Confidence,
    pub verdict: String,
    pub judged_moves: u32,
    pub avg_cpl: Option<f64>,
    pub blunder_rate: Option<f64>,
    pub mistake_rate: Option<f64>,
    pub avg_move_ms: f64,
    pub avg_depth: Option<f64>,
    pub avg_nodes: Option<f64>,
    pub terminations: BTreeMap<String, u32>,
}

/// Builds a level result from finished games. `None` when there are no games.
pub fn level_result(
    profile: &DifficultyProfile,
    reference: &str,
    reference_elo: Option<f64>,
    reference_note: &str,
    games: &[GameRecord],
) -> Option<LevelResult> {
    let agg = aggregate(games);
    let est = estimate(agg.record)?;
    let conf = confidence(&est);
    let abs = reference_elo.map(|r| absolute(r, &est));

    let verdict = if profile.full_strength {
        "full strength (not calibrated)".to_string()
    } else if abs.is_none() {
        "relative to reference only".to_string()
    } else if conf == Confidence::Low {
        "provisional: sample too small or score too lopsided to judge".to_string()
    } else {
        let a = abs.unwrap();
        let t = profile.target_elo as f64;
        if t >= a.ci_low && t <= a.ci_high {
            "target within the 95% interval".to_string()
        } else if a.elo < t {
            "below target".to_string()
        } else {
            "above target".to_string()
        }
    };

    let n = est.games as f64;
    Some(LevelResult {
        label: profile.label.clone(),
        target_elo: profile.target_elo,
        full_strength: profile.full_strength,
        knob_elo: profile.knob_elo,
        calibration_status: profile.status,
        reference: reference.to_string(),
        reference_elo,
        reference_note: reference_note.to_string(),
        games: est.games,
        wins: agg.record.wins,
        draws: agg.record.draws,
        losses: agg.record.losses,
        win_pct: 100.0 * agg.record.wins as f64 / n,
        score_pct: 100.0 * est.score,
        elo_diff: est.elo_diff,
        elo_diff_ci_low: est.ci_low,
        elo_diff_ci_high: est.ci_high,
        estimated_elo: abs.map(|a| a.elo),
        estimated_elo_ci_low: abs.map(|a| a.ci_low),
        estimated_elo_ci_high: abs.map(|a| a.ci_high),
        bounded: est.bounded,
        confidence: conf,
        verdict,
        judged_moves: agg.judged_moves,
        avg_cpl: agg.avg_cpl,
        blunder_rate: agg.blunder_rate,
        mistake_rate: agg.mistake_rate,
        avg_move_ms: agg.avg_move_ms,
        avg_depth: agg.avg_depth,
        avg_nodes: agg.avg_nodes,
        terminations: agg.terminations,
    })
}

/// How and with what the benchmark was run.
#[derive(Clone, Debug, Serialize)]
pub struct BenchMeta {
    pub tool: String,
    pub unix_time: u64,
    pub stockfish: String,
    pub stockfish_uci_elo_range: Option<(i64, i64)>,
    pub candidate: String,
    pub movetime_ms: u64,
    pub games_per_level: u32,
    pub seed: u64,
    pub workers: usize,
    pub hash_mb: usize,
    pub judge_depth: Option<u32>,
    pub max_plies: u32,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BenchReport {
    pub meta: BenchMeta,
    pub levels: Vec<LevelResult>,
}

pub fn to_json(report: &BenchReport) -> Result<String, String> {
    serde_json::to_string_pretty(report).map_err(|e| e.to_string())
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn opt(v: Option<f64>, decimals: usize) -> String {
    v.map_or(String::new(), |x| format!("{x:.decimals$}"))
}

pub fn to_csv(report: &BenchReport) -> String {
    let mut out = String::from(
        "level,target_elo,reference_elo,games,wins,draws,losses,win_pct,score_pct,elo_diff,elo_diff_ci_low,elo_diff_ci_high,\
estimated_elo,estimated_elo_ci_low,estimated_elo_ci_high,bounded,confidence,calibration_status,verdict,\
avg_cpl,blunder_rate,mistake_rate,avg_move_ms,avg_depth,avg_nodes,terminations\n",
    );
    for l in &report.levels {
        let terminations: Vec<String> = l.terminations.iter().map(|(k, v)| format!("{k}:{v}")).collect();
        let row = [
            csv_field(&l.label),
            l.target_elo.to_string(),
            opt(l.reference_elo, 0),
            l.games.to_string(),
            l.wins.to_string(),
            l.draws.to_string(),
            l.losses.to_string(),
            format!("{:.1}", l.win_pct),
            format!("{:.1}", l.score_pct),
            format!("{:.0}", l.elo_diff),
            format!("{:.0}", l.elo_diff_ci_low),
            format!("{:.0}", l.elo_diff_ci_high),
            opt(l.estimated_elo, 0),
            opt(l.estimated_elo_ci_low, 0),
            opt(l.estimated_elo_ci_high, 0),
            l.bounded.to_string(),
            csv_field(l.confidence.label()),
            format!("{:?}", l.calibration_status),
            csv_field(&l.verdict),
            opt(l.avg_cpl, 1),
            opt(l.blunder_rate.map(|r| r * 100.0), 2),
            opt(l.mistake_rate.map(|r| r * 100.0), 2),
            format!("{:.1}", l.avg_move_ms),
            opt(l.avg_depth, 1),
            opt(l.avg_nodes, 0),
            csv_field(&terminations.join(" ")),
        ];
        out.push_str(&row.join(","));
        out.push('\n');
    }
    out
}

/// A readable comparison table plus the caveats that must travel with the numbers.
pub fn terminal_table(report: &BenchReport) -> String {
    let m = &report.meta;
    let mut out = String::new();
    out.push_str(&format!("Reference: {}\n", m.stockfish));
    if let Some((lo, hi)) = m.stockfish_uci_elo_range {
        out.push_str(&format!("Stockfish UCI_Elo range: {lo}-{hi}\n"));
    }
    out.push_str(&format!(
        "Candidate: {} | {} games/level | movetime {} ms | seed {} | judge depth {}\n\n",
        m.candidate,
        m.games_per_level,
        m.movetime_ms,
        m.seed,
        m.judge_depth.map_or("off".to_string(), |d| d.to_string()),
    ));
    out.push_str(&format!(
        "{:<15} {:>6} {:>5} {:>9} {:>6} {:>7}  {:<19} {:<18} {:>6} {:>6}  {}\n",
        "Level", "Target", "Ref", "W-D-L", "Score", "dElo", "Est. Elo (95% CI)", "Confidence", "CPL", "Blund", "Verdict"
    ));
    for l in &report.levels {
        let est = match (l.estimated_elo, l.estimated_elo_ci_low, l.estimated_elo_ci_high) {
            (Some(e), Some(lo), Some(hi)) => format!("{}{:.0} [{:.0}, {:.0}]", if l.bounded { "~" } else { "" }, e, lo, hi),
            _ => "n/a".to_string(),
        };
        out.push_str(&format!(
            "{:<15} {:>6} {:>5} {:>9} {:>5.1}% {:>+7.0}  {:<19} {:<18} {:>6} {:>5}%  {}\n",
            l.label,
            if l.full_strength { "2500+".to_string() } else { l.target_elo.to_string() },
            l.reference_elo.map_or("-".to_string(), |r| format!("{r:.0}")),
            format!("{}-{}-{}", l.wins, l.draws, l.losses),
            l.score_pct,
            l.elo_diff,
            est,
            l.confidence.label(),
            l.avg_cpl.map_or("-".to_string(), |c| format!("{c:.0}")),
            l.blunder_rate.map_or("-".to_string(), |b| format!("{:.1}", b * 100.0)),
            l.verdict,
        ));
    }
    out.push_str("\nNotes:\n");
    out.push_str("- Estimated Elo = Stockfish's UCI_Elo plus the measured difference. It is on Stockfish's UCI_Elo scale at this\n  time control, not a chess.com or Lichess rating, and is only as precise as the interval shows.\n");
    out.push_str("- Low-confidence rows are provisional. '~' marks a 0% or 100% score: the figure is a bound, not a measurement.\n");
    for l in report.levels.iter().filter(|l| !l.reference_note.is_empty()) {
        out.push_str(&format!("- {}: {}\n", l.label, l.reference_note));
    }
    for n in &m.notes {
        out.push_str(&format!("- {n}\n"));
    }
    out
}

/// Writes `report.json`, `report.csv`, `report.txt` and `games.json` into `dir` (created if
/// needed). Benchmark output stays in this directory, separate from application data.
pub fn write_all(dir: &Path, report: &BenchReport, games: &[(u32, Vec<GameRecord>)]) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let files = [
        ("report.json", to_json(report)?),
        ("report.csv", to_csv(report)),
        ("report.txt", terminal_table(report)),
        (
            "games.json",
            serde_json::to_string(&games.iter().map(|(t, g)| serde_json::json!({"target_elo": t, "games": g})).collect::<Vec<_>>())
                .map_err(|e| e.to_string())?,
        ),
    ];
    let mut written = Vec::new();
    for (name, content) in files {
        let path = dir.join(name);
        std::fs::write(&path, content).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::runner::{GameRecord, MoveStat, Outcome};

    fn games(wins: u32, draws: u32, losses: u32) -> Vec<GameRecord> {
        let mk = |i: u32, o: Outcome| GameRecord {
            index: i,
            opening: "e2e4".into(),
            candidate_white: i % 2 == 0,
            outcome: o,
            termination: "checkmate".into(),
            plies: 40,
            moves: vec![],
            candidate_moves: vec![MoveStat { ply: 1, mv: "e2e4".into(), elapsed_ms: 12.0, depth: Some(3), nodes: Some(500), cpl: Some(40) }],
        };
        let mut v = Vec::new();
        for _ in 0..wins {
            v.push(mk(v.len() as u32, Outcome::CandidateWin));
        }
        for _ in 0..draws {
            v.push(mk(v.len() as u32, Outcome::Draw));
        }
        for _ in 0..losses {
            v.push(mk(v.len() as u32, Outcome::CandidateLoss));
        }
        v
    }

    fn result(target: u32, w: u32, d: u32, l: u32, ref_elo: Option<f64>) -> LevelResult {
        level_result(&DifficultyProfile::for_target_elo(target), "Stockfish test", ref_elo, "", &games(w, d, l)).unwrap()
    }

    #[test]
    fn score_and_elo_come_from_the_record() {
        let r = result(1500, 60, 20, 20, Some(1500.0));
        assert_eq!((r.games, r.wins, r.draws, r.losses), (100, 60, 20, 20));
        assert!((r.score_pct - 70.0).abs() < 1e-9 && (r.win_pct - 60.0).abs() < 1e-9);
        assert!((r.elo_diff - 147.19).abs() < 0.1, "{}", r.elo_diff); // 400 log10(0.7/0.3)
        assert!((r.estimated_elo.unwrap() - (1500.0 + r.elo_diff)).abs() < 1e-9);
        assert!(r.estimated_elo_ci_low.unwrap() < r.estimated_elo.unwrap());
        assert_eq!(r.avg_cpl, Some(40.0));
        assert_eq!(r.terminations["checkmate"], 100);
    }

    #[test]
    fn verdicts_distinguish_provisional_from_measured() {
        let few = result(1500, 6, 2, 2, Some(1500.0));
        assert!(few.verdict.starts_with("provisional"), "{}", few.verdict);
        assert_eq!(few.confidence, Confidence::Low);

        let on_target = result(1500, 40, 20, 40, Some(1500.0));
        assert_eq!(on_target.verdict, "target within the 95% interval");

        let strong = result(1000, 70, 10, 20, Some(1000.0));
        assert_eq!(strong.verdict, "above target");
        let weak = result(1000, 20, 10, 70, Some(1000.0));
        assert_eq!(weak.verdict, "below target");

        let sweep = result(1000, 100, 0, 0, Some(1000.0));
        assert!(sweep.bounded && sweep.verdict.starts_with("provisional"));
    }

    #[test]
    fn maximum_and_unanchored_results_never_claim_calibration() {
        let max = level_result(&DifficultyProfile::maximum(), "SF", Some(3000.0), "", &games(10, 5, 5)).unwrap();
        assert_eq!(max.verdict, "full strength (not calibrated)");
        let relative = result(1500, 40, 20, 40, None);
        assert_eq!(relative.verdict, "relative to reference only");
        assert!(relative.estimated_elo.is_none());
    }

    #[test]
    fn no_games_gives_no_result() {
        assert!(level_result(&DifficultyProfile::for_target_elo(900), "SF", Some(1320.0), "", &[]).is_none());
    }

    fn report(levels: Vec<LevelResult>) -> BenchReport {
        BenchReport {
            meta: BenchMeta {
                tool: "elo_bench test".into(),
                unix_time: 0,
                stockfish: "Stockfish 16".into(),
                stockfish_uci_elo_range: Some((1320, 3190)),
                candidate: "in-process".into(),
                movetime_ms: 100,
                games_per_level: 100,
                seed: 1,
                workers: 1,
                hash_mb: 16,
                judge_depth: Some(10),
                max_plies: 400,
                notes: vec!["a note".into()],
            },
            levels,
        }
    }

    #[test]
    fn csv_has_one_row_per_level_and_matching_columns() {
        let rep = report(vec![result(1500, 60, 20, 20, Some(1500.0)), result(500, 5, 5, 90, Some(1320.0))]);
        let csv = to_csv(&rep);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 3);
        let header_cols = lines[0].split(',').count();
        for row in &lines[1..] {
            // Quoted fields in these fixtures contain no commas except in the verdict/confidence
            // text, so compare against a quote-aware count.
            let mut cols = 1;
            let mut in_quotes = false;
            for c in row.chars() {
                match c {
                    '"' => in_quotes = !in_quotes,
                    ',' if !in_quotes => cols += 1,
                    _ => {}
                }
            }
            assert_eq!(cols, header_cols, "{row}");
        }
        assert!(lines[1].starts_with("Intermediate 1500,1500,1500,100,60,20,20,"));
    }

    #[test]
    fn json_round_trips_the_key_numbers() {
        let rep = report(vec![result(1500, 60, 20, 20, Some(1500.0))]);
        let v: serde_json::Value = serde_json::from_str(&to_json(&rep).unwrap()).unwrap();
        assert_eq!(v["levels"][0]["wins"], 60);
        assert_eq!(v["levels"][0]["target_elo"], 1500);
        assert_eq!(v["meta"]["stockfish"], "Stockfish 16");
        assert!(v["levels"][0]["estimated_elo"].as_f64().unwrap() > 1600.0);
    }

    #[test]
    fn terminal_table_carries_the_caveats() {
        let mut low = result(500, 5, 5, 90, Some(1320.0));
        low.reference_note = "target 500 is below Stockfish's lowest UCI_Elo (1320)".into();
        let text = terminal_table(&report(vec![result(1500, 60, 20, 20, Some(1500.0)), low]));
        assert!(text.contains("Intermediate 1500") && text.contains("Beginner 500"));
        assert!(text.contains("not a chess.com or Lichess rating"));
        assert!(text.contains("provisional"));
        assert!(text.contains("Beginner 500: target 500 is below"));
        assert!(text.contains("a note"));
    }

    #[test]
    fn write_all_creates_the_four_files() {
        let dir = std::env::temp_dir().join(format!("rce_report_test_{}", std::process::id()));
        let rep = report(vec![result(1500, 60, 20, 20, Some(1500.0))]);
        let files = write_all(&dir, &rep, &[(1500, games(1, 0, 0))]).unwrap();
        assert_eq!(files.len(), 4);
        for f in &files {
            assert!(f.exists() && std::fs::metadata(f).unwrap().len() > 0, "{}", f.display());
        }
        let g: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("games.json")).unwrap()).unwrap();
        assert_eq!(g[0]["target_elo"], 1500);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
