//! elo_bench: benchmark and calibrate the difficulty levels against Stockfish.
//!
//! ```text
//! elo_bench check-stockfish [--stockfish PATH]
//! elo_bench bench     [options]   play each level against Stockfish and report measured Elo
//! elo_bench calibrate [options]   adjust each level until its measured Elo matches its target
//!
//! options:
//!   --stockfish PATH      Stockfish executable (default: stockfish)
//!   --levels LIST         all | 100,500,1200 | 100-1000   (default: all; 2500 = Maximum)
//!   --games N             games per level (default 100; use 500 or 1000 for tighter intervals)
//!   --movetime MS         time per move for both sides (default 100)
//!   --seed N              seed for openings and move selection (default 1)
//!   --workers N           parallel games, each with its own engine processes (default 1)
//!   --hash MB             hash size per engine (default 16)
//!   --judge-depth D       depth of the Stockfish judge for centipawn loss; 0 = off (default 10)
//!   --max-plies N         draw a game after this many plies (default 400)
//!   --sf-depth D / --sf-nodes N   limit Stockfish by depth/nodes instead of time (reproducible)
//!   --sf-skill N          use Stockfish "Skill Level" N instead of UCI_Elo (no Elo anchor)
//!   --max-ref-elo N       Stockfish UCI_Elo used against the Maximum level (default 3000)
//!   --ref-elo N           use this Stockfish UCI_Elo for EVERY level (ordering checks)
//!   --candidate-uci PATH  play our chess_uci binary instead of the in-process engine
//!   --calibration FILE    calibration table to apply (bench) or update (calibrate)
//!   --out DIR             output directory (default: benchmarks)
//!   --tolerance ELO       calibration tolerance (default 100)
//!   --max-iters N         calibration measurements per level (default 5)
//! ```

use chess_engine::bench::calibrate::{calibrate_level, entry_from_outcome, Measurement};
use chess_engine::bench::progress::ProgressFile;
use chess_engine::bench::report::{level_result, terminal_table, write_all, BenchMeta, BenchReport, LevelResult};
use chess_engine::bench::runner::{run_match, CandidateKind, MatchConfig, Progress, ReferenceConfig};
use chess_engine::bench::stats::{absolute, confidence, estimate};
use chess_engine::bench::uci_client::UciProcess;
use chess_engine::bench::{self, runner::GameRecord};
use chess_engine::difficulty::{CalibrationTable, DifficultyProfile, MAX_ELO, PRESETS};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Args {
    command: String,
    opts: HashMap<String, String>,
}

impl Args {
    fn parse() -> Result<Args, String> {
        let mut it = std::env::args().skip(1);
        let command = it.next().ok_or_else(usage)?;
        let mut opts = HashMap::new();
        while let Some(flag) = it.next() {
            let name = flag.strip_prefix("--").ok_or_else(|| format!("unexpected argument '{flag}'\n{}", usage()))?;
            let value = it.next().ok_or_else(|| format!("option --{name} needs a value"))?;
            opts.insert(name.to_string(), value);
        }
        Ok(Args { command, opts })
    }

    fn get<T: std::str::FromStr>(&self, name: &str, default: T) -> Result<T, String> {
        match self.opts.get(name) {
            Some(v) => v.parse().map_err(|_| format!("invalid value '{v}' for --{name}")),
            None => Ok(default),
        }
    }

    fn opt<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>, String> {
        match self.opts.get(name) {
            Some(v) => v.parse().map(Some).map_err(|_| format!("invalid value '{v}' for --{name}")),
            None => Ok(None),
        }
    }

    fn string(&self, name: &str, default: &str) -> String {
        self.opts.get(name).cloned().unwrap_or_else(|| default.to_string())
    }
}

fn usage() -> String {
    "usage: elo_bench <check-stockfish|bench|calibrate> [--stockfish PATH] [--levels LIST] [--games N] \
[--movetime MS] [--seed N] [--workers N] [--hash MB] [--judge-depth D] [--max-plies N] [--sf-depth D] \
[--sf-nodes N] [--sf-skill N] [--max-ref-elo N] [--ref-elo N] [--candidate-uci PATH] [--calibration FILE] [--out DIR] \
[--tolerance ELO] [--max-iters N]   (see the header of src/elo_bench.rs)"
        .to_string()
}

/// `all`, a comma list (`100,500`) or a range (`100-1000`, multiples of 100).
fn parse_levels(spec: &str) -> Result<Vec<u32>, String> {
    let mut levels = Vec::new();
    if spec == "all" {
        levels.extend(PRESETS.iter().map(|p| p.elo));
    } else {
        for part in spec.split(',') {
            if let Some((a, b)) = part.split_once('-') {
                let (a, b): (u32, u32) = (
                    a.parse().map_err(|_| format!("bad level range '{part}'"))?,
                    b.parse().map_err(|_| format!("bad level range '{part}'"))?,
                );
                levels.extend(PRESETS.iter().map(|p| p.elo).filter(|e| *e >= a && *e <= b));
            } else {
                levels.push(part.parse().map_err(|_| format!("bad level '{part}'"))?);
            }
        }
    }
    if levels.is_empty() {
        return Err(format!("no levels selected by '{spec}'"));
    }
    levels.sort_unstable();
    levels.dedup();
    Ok(levels)
}

struct Probe {
    id_name: String,
    uci_elo_range: Option<(i64, i64)>,
}

fn probe_stockfish(path: &str) -> Result<Probe, String> {
    let sf = UciProcess::spawn(path, &[], Duration::from_secs(10))?;
    let uci_elo_range = match (sf.option("UCI_LimitStrength"), sf.option("UCI_Elo")) {
        (Some(_), Some(elo)) => elo.min.zip(elo.max),
        _ => None,
    };
    Ok(Probe { id_name: sf.id_name.clone(), uci_elo_range })
}

fn check_stockfish(args: &Args) -> Result<(), String> {
    let path = args.string("stockfish", "stockfish");
    let sf = UciProcess::spawn(&path, &[], Duration::from_secs(10))?;
    println!("Engine: {}", sf.id_name);
    for name in ["UCI_LimitStrength", "UCI_Elo", "Skill Level", "Threads", "Hash"] {
        match sf.option(name) {
            Some(o) => println!(
                "  {name}: type {} default {} range {}",
                o.kind,
                o.default.as_deref().unwrap_or("-"),
                o.min.zip(o.max).map_or("-".to_string(), |(a, b)| format!("{a}..{b}")),
            ),
            None => println!("  {name}: NOT SUPPORTED by this build"),
        }
    }
    if sf.option("UCI_LimitStrength").is_none() || sf.option("UCI_Elo").is_none() {
        return Err("this Stockfish lacks UCI_LimitStrength/UCI_Elo; use --sf-skill or a newer build".to_string());
    }
    Ok(())
}

struct Settings {
    stockfish: String,
    probe: Probe,
    games: u32,
    movetime_ms: u64,
    seed: u64,
    workers: usize,
    hash_mb: usize,
    judge_depth: Option<u32>,
    max_plies: u32,
    sf_depth: Option<u32>,
    sf_nodes: Option<u64>,
    sf_skill: Option<u32>,
    max_ref_elo: u32,
    fixed_ref_elo: Option<u32>,
    candidate_uci: Option<String>,
    calibration_path: Option<PathBuf>,
}

impl Settings {
    fn from_args(args: &Args) -> Result<Settings, String> {
        let stockfish = args.string("stockfish", "stockfish");
        let probe = probe_stockfish(&stockfish)?;
        let judge_depth: u32 = args.get("judge-depth", 10)?;
        Ok(Settings {
            probe,
            stockfish,
            games: args.get("games", 100)?,
            movetime_ms: args.get("movetime", 100)?,
            seed: args.get("seed", 1)?,
            workers: args.get("workers", 1)?,
            hash_mb: args.get("hash", 16)?,
            judge_depth: (judge_depth > 0).then_some(judge_depth),
            max_plies: args.get("max-plies", 400)?,
            sf_depth: args.opt("sf-depth")?,
            sf_nodes: args.opt("sf-nodes")?,
            sf_skill: args.opt("sf-skill")?,
            max_ref_elo: args.get("max-ref-elo", 3000)?,
            fixed_ref_elo: args.opt("ref-elo")?,
            candidate_uci: args.opt("candidate-uci")?,
            calibration_path: args.opt::<String>("calibration")?.map(PathBuf::from),
        })
    }

    fn match_config(&self) -> MatchConfig {
        MatchConfig {
            games: self.games,
            seed: self.seed,
            workers: self.workers,
            movetime_ms: self.movetime_ms,
            max_plies: self.max_plies,
            judge_depth: self.judge_depth,
            hash_mb: self.hash_mb,
        }
    }

    /// Reference configuration and its anchor for a level.
    fn reference_for(&self, profile: &DifficultyProfile) -> (ReferenceConfig, Option<f64>, String) {
        let (elo, note) = if self.sf_skill.is_some() {
            (None, "Stockfish Skill Level has no Elo anchor: results are relative only".to_string())
        } else {
            match self.fixed_ref_elo {
                Some(fixed) => {
                    // Same opponent for every level: for comparing levels with each other.
                    let (e, n) = bench::reference_elo(fixed, false, self.probe.uci_elo_range, self.max_ref_elo);
                    (Some(e), n)
                }
                None => {
                    let (e, n) = bench::reference_elo(profile.target_elo, profile.full_strength, self.probe.uci_elo_range, self.max_ref_elo);
                    (Some(e), n)
                }
            }
        };
        let cfg = ReferenceConfig {
            path: self.stockfish.clone(),
            hash_mb: self.hash_mb,
            elo,
            skill_level: self.sf_skill,
            depth: self.sf_depth,
            nodes: self.sf_nodes,
        };
        (cfg, elo.map(|e| e as f64), note)
    }

    fn candidate_for(&self, profile: &DifficultyProfile) -> CandidateKind {
        match &self.candidate_uci {
            None => CandidateKind::InProcess(profile.clone()),
            Some(path) => {
                let mut options = Vec::new();
                if !profile.full_strength {
                    options.push(("UCI_LimitStrength".to_string(), "true".to_string()));
                    options.push(("UCI_Elo".to_string(), profile.target_elo.to_string()));
                }
                CandidateKind::Uci { path: path.clone(), options, label: format!("chess_uci {}", profile.label) }
            }
        }
    }
}

/// Prints progress to the terminal and records it in the run's `progress.json`.
fn print_progress<'a>(label: &'a str, file: &'a ProgressFile) -> impl Fn(&Progress) + Sync + 'a {
    move |p: &Progress| {
        eprint!(
            "\r  {label}: {}/{} games  +{} ={} -{}   ",
            p.done, p.total, p.record.wins, p.record.draws, p.record.losses
        );
        file.games(p.done, p.total, p.record.wins, p.record.draws, p.record.losses);
    }
}

fn summary(r: &LevelResult) -> serde_json::Value {
    serde_json::json!({
        "label": r.label, "target_elo": r.target_elo,
        "wins": r.wins, "draws": r.draws, "losses": r.losses,
        "score_pct": r.score_pct, "estimated_elo": r.estimated_elo, "verdict": r.verdict,
    })
}

fn load_calibration(settings: &Settings) -> Result<CalibrationTable, String> {
    match &settings.calibration_path {
        Some(p) => CalibrationTable::load(p),
        None => Ok(CalibrationTable::default()),
    }
}

fn unix_time() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn meta(settings: &Settings, command: &str) -> BenchMeta {
    let mut notes = Vec::new();
    notes.push(format!(
        "Reduced levels are limited by node budget and depth, not by the clock; both sides were given {} ms per move where a clock applies (full strength, Stockfish).",
        settings.movetime_ms
    ));
    if let Some(fixed) = settings.fixed_ref_elo {
        notes.push(format!("Every level was played against the same Stockfish UCI_Elo {fixed} (ordering check): estimates are relative to that one opponent."));
    }
    if settings.sf_depth.is_some() || settings.sf_nodes.is_some() {
        notes.push("Stockfish was limited by depth/nodes instead of time.".to_string());
    }
    BenchMeta {
        tool: format!("elo_bench {command} (chess_engine {})", env!("CARGO_PKG_VERSION")),
        unix_time: unix_time(),
        stockfish: settings.probe.id_name.clone(),
        stockfish_uci_elo_range: settings.probe.uci_elo_range,
        candidate: settings.candidate_uci.clone().map_or("in-process engine".to_string(), |p| format!("UCI binary {p}")),
        movetime_ms: settings.movetime_ms,
        games_per_level: settings.games,
        seed: settings.seed,
        workers: settings.workers,
        hash_mb: settings.hash_mb,
        judge_depth: settings.judge_depth,
        max_plies: settings.max_plies,
        notes,
    }
}

fn out_dir(args: &Args, command: &str) -> PathBuf {
    let base = PathBuf::from(args.string("out", "benchmarks"));
    base.join(format!("{command}-{}", unix_time()))
}

fn bench_cmd(args: &Args) -> Result<(), String> {
    let levels = parse_levels(&args.string("levels", "all"))?;
    let dir = out_dir(args, "bench");
    let progress = ProgressFile::create(&dir, "bench", levels.len())?;
    match bench_run(args, &levels, &dir, &progress) {
        Ok(()) => {
            progress.finish();
            Ok(())
        }
        Err(e) => {
            progress.fail(&e);
            Err(e)
        }
    }
}

fn bench_run(args: &Args, levels: &[u32], dir: &Path, progress_file: &ProgressFile) -> Result<(), String> {
    let settings = Settings::from_args(args)?;
    let table = load_calibration(&settings)?;
    let mut results: Vec<LevelResult> = Vec::new();
    let mut all_games: Vec<(u32, Vec<GameRecord>)> = Vec::new();

    for &target in levels {
        let profile = table.apply(DifficultyProfile::for_target_elo(target));
        let (reference, ref_elo, note) = settings.reference_for(&profile);
        let label = profile.label.clone();
        eprintln!("{label} (target {target}) vs {}", ref_elo.map_or("Stockfish".to_string(), |e| format!("UCI_Elo {e:.0}")));
        progress_file.level_start(&label, target, settings.games);
        let progress = print_progress(&label, progress_file);
        let games = run_match(&settings.match_config(), &settings.candidate_for(&profile), &reference, Some(&settings.stockfish), &progress)?;
        eprintln!();
        if let Some(r) = level_result(&profile, &settings.probe.id_name, ref_elo, &note, &games) {
            println!("  {}: {}-{}-{} score {:.1}% -> {}", r.label, r.wins, r.draws, r.losses, r.score_pct, r.verdict);
            progress_file.level_done(summary(&r));
            results.push(r);
        } else {
            progress_file.level_done(serde_json::json!({"label": label, "target_elo": target, "verdict": "no games played"}));
        }
        all_games.push((target, games));
    }

    let report = BenchReport { meta: meta(&settings, "bench"), levels: results };
    println!("\n{}", terminal_table(&report));
    for f in write_all(dir, &report, &all_games)? {
        println!("wrote {}", f.display());
    }
    Ok(())
}

fn calibrate_cmd(args: &Args) -> Result<(), String> {
    let levels: Vec<u32> = parse_levels(&args.string("levels", "all"))?.into_iter().filter(|&l| l < MAX_ELO).collect();
    if levels.is_empty() {
        return Err("Maximum cannot be calibrated; choose levels below 2500".to_string());
    }
    let dir = out_dir(args, "calibrate");
    let progress = ProgressFile::create(&dir, "calibrate", levels.len())?;
    match calibrate_run(args, &levels, &dir, &progress) {
        Ok(()) => {
            progress.finish();
            Ok(())
        }
        Err(e) => {
            progress.fail(&e);
            Err(e)
        }
    }
}

fn calibrate_run(args: &Args, levels: &[u32], dir: &Path, progress_file: &ProgressFile) -> Result<(), String> {
    let settings = Settings::from_args(args)?;
    let tolerance: f64 = args.get("tolerance", 100.0)?;
    let max_iters: u32 = args.get("max-iters", 5)?;
    let path = settings
        .calibration_path
        .clone()
        .unwrap_or_else(|| PathBuf::from(args.string("out", "benchmarks")).join("calibration.json"));
    let mut table = CalibrationTable::load(&path)?;
    let mut results: Vec<LevelResult> = Vec::new();
    let mut all_games: Vec<(u32, Vec<GameRecord>)> = Vec::new();

    for &target in levels {
        let base = DifficultyProfile::for_target_elo(target);
        let initial_knob = table.apply(base.clone()).knob_elo;
        let (reference, ref_elo, note) = settings.reference_for(&base);
        let ref_elo = ref_elo.ok_or("calibration needs an Elo anchor: do not use --sf-skill")?;
        eprintln!("Calibrating {} (target {target}), reference UCI_Elo {ref_elo:.0}", base.label);
        let mut last: Option<(DifficultyProfile, Vec<GameRecord>)> = None;
        let mut iteration = 0u32;
        progress_file.level_start(&base.label, target, settings.games);
        let outcome = calibrate_level(target, tolerance, max_iters, initial_knob, |knob| {
            let profile = DifficultyProfile::from_knob(&base.label, target, knob);
            let label = format!("{} knob {knob:.0}", base.label);
            iteration += 1;
            progress_file.calibration_step(knob, iteration, max_iters);
            let progress = print_progress(&label, progress_file);
            let games = run_match(&settings.match_config(), &settings.candidate_for(&profile), &reference, Some(&settings.stockfish), &progress)?;
            eprintln!();
            let rec = games.iter().fold(chess_engine::bench::stats::Record::default(), |mut r, g| {
                match g.outcome {
                    chess_engine::bench::runner::Outcome::CandidateWin => r.wins += 1,
                    chess_engine::bench::runner::Outcome::Draw => r.draws += 1,
                    chess_engine::bench::runner::Outcome::CandidateLoss => r.losses += 1,
                }
                r
            });
            let est = estimate(rec).ok_or("no games were played")?;
            let abs = absolute(ref_elo, &est);
            println!("  knob {knob:.0}: measured {:.0} [{:.0}, {:.0}] ({} games)", abs.elo, abs.ci_low, abs.ci_high, est.games);
            last = Some((profile, games));
            Ok(Measurement {
                est_elo: abs.elo,
                ci_low: abs.ci_low,
                ci_high: abs.ci_high,
                games: est.games,
                bounded: est.bounded,
                confidence: confidence(&est),
            })
        })?;

        println!("  => {:?}: {}", outcome.status, outcome.message);
        if !note.is_empty() {
            println!("  note: {note}");
        }
        table.upsert(entry_from_outcome(target, &outcome, &format!("{} (movetime {} ms, {} games)", settings.probe.id_name, settings.movetime_ms, settings.games)))?;
        table.save(&path)?;
        progress_file.level_done(serde_json::json!({
            "label": base.label, "target_elo": target,
            "status": format!("{:?}", outcome.status),
            "estimated_elo": outcome.measurement.est_elo,
            "knob_elo": outcome.knob_elo,
            "verdict": outcome.message,
        }));
        if let Some((mut profile, games)) = last {
            profile.status = outcome.status;
            if let Some(r) = level_result(&profile, &settings.probe.id_name, Some(ref_elo), &note, &games) {
                results.push(r);
            }
            all_games.push((target, games));
        }
    }

    println!("\nCalibration table saved to {}", Path::new(&path).display());
    let report = BenchReport { meta: meta(&settings, "calibrate"), levels: results };
    println!("\n(Rows below show the LAST measurement taken for each level.)\n{}", terminal_table(&report));
    for f in write_all(dir, &report, &all_games)? {
        println!("wrote {}", f.display());
    }
    Ok(())
}

fn main() {
    let result = Args::parse().and_then(|args| match args.command.as_str() {
        "check-stockfish" => check_stockfish(&args),
        "bench" => bench_cmd(&args),
        "calibrate" => calibrate_cmd(&args),
        other => Err(format!("unknown command '{other}'\n{}", usage())),
    });
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
