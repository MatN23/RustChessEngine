//! A progress file for long benchmark / calibration runs.
//!
//! `elo_bench` writes `progress.json` into its output directory after every game, so a front end
//! (the GUI's engine settings panel) can show how far a run has got. Writes go to a temporary file
//! that is then renamed, so a reader never sees half a file. Progress is auxiliary: if the file
//! cannot be written, the run carries on.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub struct ProgressFile {
    path: PathBuf,
    state: Mutex<Value>,
}

impl ProgressFile {
    /// Creates `dir` and the initial `progress.json` for a run over `total_levels` levels.
    pub fn create(dir: &Path, command: &str, total_levels: usize) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let state = json!({
            "command": command,
            "started": now(),
            "updated": now(),
            "finished": false,
            "error": null,
            "levels_total": total_levels,
            "levels_done": 0,
            "current": null,
            "results": [],
        });
        let file = ProgressFile { path: dir.join("progress.json"), state: Mutex::new(state) };
        file.update(|_| {});
        Ok(file)
    }

    fn update(&self, change: impl FnOnce(&mut Value)) {
        let mut state = self.state.lock().unwrap();
        change(&mut state);
        state["updated"] = json!(now());
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, state.to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }

    pub fn level_start(&self, label: &str, target_elo: u32, games_total: u32) {
        self.update(|s| {
            s["current"] = json!({
                "label": label, "target_elo": target_elo,
                "games_done": 0, "games_total": games_total,
                "wins": 0, "draws": 0, "losses": 0,
                "knob_elo": null, "iteration": null, "max_iterations": null,
            });
        });
    }

    pub fn games(&self, done: u32, total: u32, wins: u32, draws: u32, losses: u32) {
        self.update(|s| {
            if let Some(cur) = s["current"].as_object_mut() {
                cur.insert("games_done".into(), json!(done));
                cur.insert("games_total".into(), json!(total));
                cur.insert("wins".into(), json!(wins));
                cur.insert("draws".into(), json!(draws));
                cur.insert("losses".into(), json!(losses));
            }
        });
    }

    /// Calibration only: which knob value is being measured, and which measurement this is.
    pub fn calibration_step(&self, knob_elo: f64, iteration: u32, max_iterations: u32) {
        self.update(|s| {
            if let Some(cur) = s["current"].as_object_mut() {
                cur.insert("knob_elo".into(), json!(knob_elo));
                cur.insert("iteration".into(), json!(iteration));
                cur.insert("max_iterations".into(), json!(max_iterations));
                for key in ["games_done", "wins", "draws", "losses"] {
                    cur.insert(key.into(), json!(0));
                }
            }
        });
    }

    /// Records a finished level (`summary` is shown in the results list) and clears `current`.
    pub fn level_done(&self, summary: Value) {
        self.update(|s| {
            if let Some(results) = s["results"].as_array_mut() {
                results.push(summary);
            }
            let done = s["levels_done"].as_u64().unwrap_or(0) + 1;
            s["levels_done"] = json!(done);
            s["current"] = Value::Null;
        });
    }

    pub fn finish(&self) {
        self.update(|s| {
            s["finished"] = json!(true);
            s["current"] = Value::Null;
        });
    }

    pub fn fail(&self, error: &str) {
        self.update(|s| {
            s["finished"] = json!(true);
            s["error"] = json!(error);
            s["current"] = Value::Null;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(dir: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join("progress.json")).unwrap()).unwrap()
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rce_progress_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_new_run_starts_unfinished_and_empty() {
        let dir = temp("new");
        ProgressFile::create(&dir, "bench", 3).unwrap();
        let v = read(&dir);
        assert_eq!((v["command"].as_str(), v["finished"].as_bool(), v["levels_total"].as_u64()), (Some("bench"), Some(false), Some(3)));
        assert!(v["current"].is_null() && v["error"].is_null());
        assert_eq!(v["results"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn games_and_levels_are_tracked_through_a_run() {
        let dir = temp("run");
        let p = ProgressFile::create(&dir, "calibrate", 2).unwrap();
        p.level_start("Beginner 800", 800, 100);
        p.calibration_step(900.0, 1, 5);
        p.games(40, 100, 20, 5, 15);
        let v = read(&dir);
        assert_eq!(v["current"]["label"], "Beginner 800");
        assert_eq!((v["current"]["games_done"].as_u64(), v["current"]["wins"].as_u64(), v["current"]["losses"].as_u64()), (Some(40), Some(20), Some(15)));
        assert_eq!((v["current"]["knob_elo"].as_f64(), v["current"]["iteration"].as_u64()), (Some(900.0), Some(1)));

        p.calibration_step(950.0, 2, 5);
        assert_eq!(read(&dir)["current"]["games_done"], 0, "a new measurement starts from zero games");

        p.level_done(json!({"label": "Beginner 800", "verdict": "x"}));
        let v = read(&dir);
        assert_eq!(v["levels_done"], 1);
        assert!(v["current"].is_null());
        assert_eq!(v["results"][0]["label"], "Beginner 800");
        assert_eq!(v["finished"], false);

        p.finish();
        assert_eq!(read(&dir)["finished"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_run_records_the_error_and_counts_as_finished() {
        let dir = temp("fail");
        let p = ProgressFile::create(&dir, "bench", 1).unwrap();
        p.level_start("Expert 2400", 2400, 10);
        p.fail("stockfish died");
        let v = read(&dir);
        assert_eq!((v["finished"].as_bool(), v["error"].as_str()), (Some(true), Some("stockfish died")));
        assert!(v["current"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn updates_leave_no_temporary_file_behind() {
        let dir = temp("tmp");
        let p = ProgressFile::create(&dir, "bench", 1).unwrap();
        for i in 0..20 {
            p.games(i, 20, i, 0, 0);
        }
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["progress.json"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
