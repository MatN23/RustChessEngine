//! A small, strict UCI client for driving external engines (Stockfish) and our own `chess_uci`.
//!
//! Every wait has a timeout, unsupported options are reported instead of silently ignored, and the
//! child process is always shut down (politely, then killed) when the client is dropped.

use serde::Serialize;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

/// One option advertised in answer to `uci`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OptionSpec {
    pub name: String,
    pub kind: String,
    pub default: Option<String>,
    pub min: Option<i64>,
    pub max: Option<i64>,
}

/// Parses `option name <name> type <kind> [default <d>] [min <a>] [max <b>] [var <v> ...]`.
pub fn parse_option_line(line: &str) -> Option<OptionSpec> {
    let rest = line.strip_prefix("option name ")?;
    let (name, after) = rest.split_once(" type ")?;
    let mut tokens = after.split_whitespace();
    let kind = tokens.next()?.to_string();
    let (mut default, mut min, mut max) = (None, None, None);
    let rest_tokens: Vec<&str> = tokens.collect();
    let mut i = 0;
    while i < rest_tokens.len() {
        match rest_tokens[i] {
            "default" => {
                // A string default may span several tokens until the next keyword.
                let mut value = Vec::new();
                i += 1;
                while i < rest_tokens.len() && !matches!(rest_tokens[i], "min" | "max" | "var") {
                    value.push(rest_tokens[i]);
                    i += 1;
                }
                default = Some(value.join(" "));
                continue;
            }
            "min" => min = rest_tokens.get(i + 1).and_then(|v| v.parse().ok()),
            "max" => max = rest_tokens.get(i + 1).and_then(|v| v.parse().ok()),
            _ => {}
        }
        i += 1;
    }
    Some(OptionSpec { name: name.trim().to_string(), kind, default, min, max })
}

/// A search score as reported by an engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Score {
    Cp(i32),
    Mate(i32),
}

impl Score {
    /// Centipawns, with mate scores clamped to ±`mate_cp`.
    pub fn to_cp(self, mate_cp: i32) -> i32 {
        match self {
            Score::Cp(v) => v.clamp(-mate_cp, mate_cp),
            Score::Mate(m) if m > 0 => mate_cp,
            Score::Mate(m) if m < 0 => -mate_cp,
            Score::Mate(_) => 0,
        }
    }
}

/// What the last `info` line of a search said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InfoSummary {
    pub depth: Option<u32>,
    pub nodes: Option<u64>,
    pub score: Option<Score>,
}

/// Folds one `info ...` line into `summary` (lines without a field leave it unchanged).
pub fn update_info(summary: &mut InfoSummary, line: &str) {
    let t: Vec<&str> = line.split_whitespace().collect();
    if t.first() != Some(&"info") || t.contains(&"string") {
        return;
    }
    let mut i = 1;
    while i < t.len() {
        match t[i] {
            "depth" => summary.depth = t.get(i + 1).and_then(|v| v.parse().ok()).or(summary.depth),
            "nodes" => summary.nodes = t.get(i + 1).and_then(|v| v.parse().ok()).or(summary.nodes),
            "score" => {
                let value = t.get(i + 2).and_then(|v| v.parse::<i32>().ok());
                match (t.get(i + 1), value) {
                    (Some(&"cp"), Some(v)) => summary.score = Some(Score::Cp(v)),
                    (Some(&"mate"), Some(v)) => summary.score = Some(Score::Mate(v)),
                    _ => {}
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Search limits sent with `go`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GoLimits {
    pub movetime_ms: Option<u64>,
    pub depth: Option<u32>,
    pub nodes: Option<u64>,
}

impl GoLimits {
    fn command(&self) -> String {
        let mut cmd = String::from("go");
        if let Some(ms) = self.movetime_ms {
            cmd.push_str(&format!(" movetime {ms}"));
        }
        if let Some(d) = self.depth {
            cmd.push_str(&format!(" depth {d}"));
        }
        if let Some(n) = self.nodes {
            cmd.push_str(&format!(" nodes {n}"));
        }
        if self.movetime_ms.is_none() && self.depth.is_none() && self.nodes.is_none() {
            cmd.push_str(" movetime 100");
        }
        cmd
    }

    /// How long to wait for `bestmove` before giving up.
    fn timeout(&self) -> Duration {
        match self.movetime_ms {
            Some(ms) => Duration::from_millis(ms) + Duration::from_secs(10),
            None => Duration::from_secs(120),
        }
    }
}

/// The result of one `go`.
#[derive(Clone, Debug, PartialEq)]
pub struct GoResult {
    pub best_move: String,
    pub info: InfoSummary,
    pub elapsed: Duration,
}

/// A running UCI engine.
pub struct UciProcess {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
    /// The engine's `id name` (for Stockfish: its version string).
    pub id_name: String,
    pub options: Vec<OptionSpec>,
}

impl UciProcess {
    /// Starts `path` and completes the `uci` / `uciok` handshake within `timeout`.
    pub fn spawn(path: &str, args: &[&str], timeout: Duration) -> Result<Self, String> {
        let mut child = Command::new(path)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start '{path}': {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut proc = UciProcess { child, stdin, rx, id_name: String::new(), options: Vec::new() };
        proc.send("uci")?;
        let deadline = Instant::now() + timeout;
        loop {
            let line = proc.recv_until(deadline, "uciok")?;
            if line == "uciok" {
                break;
            }
            if let Some(name) = line.strip_prefix("id name ") {
                proc.id_name = name.trim().to_string();
            } else if let Some(opt) = parse_option_line(&line) {
                proc.options.push(opt);
            }
        }
        Ok(proc)
    }

    fn recv_until(&self, deadline: Instant, waiting_for: &str) -> Result<String, String> {
        let left = deadline.saturating_duration_since(Instant::now());
        self.rx.recv_timeout(left).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => format!("timed out waiting for '{waiting_for}'"),
            mpsc::RecvTimeoutError::Disconnected => {
                format!("engine exited while waiting for '{waiting_for}'")
            }
        })
    }

    pub fn send(&mut self, cmd: &str) -> Result<(), String> {
        writeln!(self.stdin, "{cmd}")
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("write to engine failed ({cmd}): {e}"))
    }

    pub fn option(&self, name: &str) -> Option<&OptionSpec> {
        self.options.iter().find(|o| o.name.eq_ignore_ascii_case(name))
    }

    /// Sets an option the engine advertised. Unknown options are an error that lists what exists.
    pub fn set_option(&mut self, name: &str, value: &str) -> Result<(), String> {
        let spec = self.option(name).ok_or_else(|| {
            let known: Vec<&str> = self.options.iter().map(|o| o.name.as_str()).collect();
            format!("'{}' does not support option '{name}' (supported: {})", self.id_name, known.join(", "))
        })?;
        if let (Ok(v), Some(min), Some(max)) = (value.parse::<i64>(), spec.min, spec.max) {
            if v < min || v > max {
                return Err(format!("option '{name}' value {v} is outside the supported range {min}..{max}"));
            }
        }
        let name = spec.name.clone();
        self.send(&format!("setoption name {name} value {value}"))?;
        self.is_ready()
    }

    pub fn is_ready(&mut self) -> Result<(), String> {
        self.send("isready")?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if self.recv_until(deadline, "readyok")? == "readyok" {
                return Ok(());
            }
        }
    }

    pub fn new_game(&mut self) -> Result<(), String> {
        self.send("ucinewgame")?;
        self.is_ready()
    }

    /// Sets the position (`start_fen` plus `moves`) and searches with `limits`.
    pub fn go(&mut self, start_fen: &str, moves: &[String], limits: &GoLimits) -> Result<GoResult, String> {
        let mut position = format!("position fen {start_fen}");
        if !moves.is_empty() {
            position.push_str(" moves ");
            position.push_str(&moves.join(" "));
        }
        self.send(&position)?;
        let started = Instant::now();
        self.send(&limits.command())?;
        let deadline = started + limits.timeout();
        let mut info = InfoSummary::default();
        loop {
            let line = self.recv_until(deadline, "bestmove")?;
            if let Some(rest) = line.strip_prefix("bestmove ") {
                let best_move = rest.split_whitespace().next().unwrap_or("").to_string();
                return Ok(GoResult { best_move, info, elapsed: started.elapsed() });
            }
            update_info(&mut info, &line);
        }
    }
}

impl Drop for UciProcess {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let _ = self.stdin.flush();
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stockfish_style_option_lines() {
        let o = parse_option_line("option name UCI_Elo type spin default 1320 min 1320 max 3190").unwrap();
        assert_eq!(o.name, "UCI_Elo");
        assert_eq!((o.kind.as_str(), o.default.as_deref(), o.min, o.max), ("spin", Some("1320"), Some(1320), Some(3190)));

        let o = parse_option_line("option name Skill Level type spin default 20 min 0 max 20").unwrap();
        assert_eq!(o.name, "Skill Level");
        assert_eq!((o.min, o.max), (Some(0), Some(20)));

        let o = parse_option_line("option name UCI_LimitStrength type check default false").unwrap();
        assert_eq!((o.kind.as_str(), o.default.as_deref(), o.min), ("check", Some("false"), None));

        let o = parse_option_line("option name EvalFile type string default nn-5af11540bbfe.nnue").unwrap();
        assert_eq!(o.default.as_deref(), Some("nn-5af11540bbfe.nnue"));

        let o = parse_option_line("option name CalibrationFile type string default <empty>").unwrap();
        assert_eq!(o.default.as_deref(), Some("<empty>"));

        let o = parse_option_line("option name ClearHash type button").unwrap();
        assert_eq!((o.kind.as_str(), o.default), ("button", None));

        assert!(parse_option_line("id name Stockfish 16").is_none());
        assert!(parse_option_line("option garbage").is_none());
    }

    #[test]
    fn info_lines_update_the_summary() {
        let mut s = InfoSummary::default();
        update_info(&mut s, "info depth 5 seldepth 7 multipv 1 score cp 31 nodes 1234 nps 99 pv e2e4");
        assert_eq!((s.depth, s.nodes, s.score), (Some(5), Some(1234), Some(Score::Cp(31))));
        update_info(&mut s, "info depth 6 score mate -3 nodes 5000 pv a1a2");
        assert_eq!((s.depth, s.nodes, s.score), (Some(6), Some(5000), Some(Score::Mate(-3))));
        update_info(&mut s, "info string difficulty Beginner_800 target 800");
        update_info(&mut s, "bestmove e2e4");
        update_info(&mut s, "info currmove e2e4 currmovenumber 1");
        assert_eq!((s.depth, s.nodes), (Some(6), Some(5000)), "unrelated lines change nothing");
        update_info(&mut s, "info depth 7 score cp lowerbound");
        assert_eq!(s.score, Some(Score::Mate(-3)), "malformed score is ignored");
    }

    #[test]
    fn mate_scores_clamp_to_centipawns() {
        assert_eq!(Score::Cp(250).to_cp(1000), 250);
        assert_eq!(Score::Cp(5000).to_cp(1000), 1000);
        assert_eq!(Score::Cp(-5000).to_cp(1000), -1000);
        assert_eq!(Score::Mate(3).to_cp(1000), 1000);
        assert_eq!(Score::Mate(-1).to_cp(1000), -1000);
        assert_eq!(Score::Mate(0).to_cp(1000), 0);
    }

    #[test]
    fn go_commands_are_built_from_limits() {
        assert_eq!(GoLimits { movetime_ms: Some(50), ..Default::default() }.command(), "go movetime 50");
        assert_eq!(GoLimits { depth: Some(10), ..Default::default() }.command(), "go depth 10");
        assert_eq!(
            GoLimits { movetime_ms: Some(100), depth: Some(12), nodes: Some(5000) }.command(),
            "go movetime 100 depth 12 nodes 5000"
        );
        assert_eq!(GoLimits::default().command(), "go movetime 100", "never an unbounded search");
    }

    #[test]
    fn a_missing_binary_is_a_clear_error() {
        let err = UciProcess::spawn("/definitely/not/a/real/engine", &[], Duration::from_secs(1)).err().unwrap();
        assert!(err.contains("cannot start"), "{err}");
    }
}
