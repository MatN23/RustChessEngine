//! End-to-end UCI protocol tests against the real `chess_uci` binary.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

struct Engine {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
}

impl Engine {
    fn start() -> Engine {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chess_uci"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn chess_uci");
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut e = Engine { child, stdin, rx };
        e.send("setoption name Hash value 16");
        e
    }

    fn send(&mut self, cmd: &str) {
        writeln!(self.stdin, "{cmd}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Read lines until one starts with `prefix`; panic after `timeout`.
    fn wait_for(&self, prefix: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(line) if line.starts_with(prefix) => return line,
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for '{prefix}'"),
            }
        }
    }

    fn quit(mut self) {
        self.send("quit");
        let _ = self.child.wait();
    }
}

#[test]
fn handshake_and_readyok() {
    let mut e = Engine::start();
    e.send("uci");
    e.wait_for("uciok", Duration::from_secs(5));
    e.send("isready");
    e.wait_for("readyok", Duration::from_secs(5));
    e.quit();
}

#[test]
fn go_depth_returns_legal_bestmove() {
    let mut e = Engine::start();
    e.send("position startpos moves e2e4 e7e5");
    e.send("go depth 6");
    let line = e.wait_for("bestmove", Duration::from_secs(30));
    assert!(line.split_whitespace().nth(1).map_or(false, |m| m.len() >= 4), "{line}");
    e.quit();
}

#[test]
fn go_infinite_waits_for_stop() {
    let mut e = Engine::start();
    e.send("position fen r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP2BPPP/R1BQ1RK1 w - - 0 9");
    e.send("go infinite");
    // isready must be answered while the search is running.
    e.send("isready");
    e.wait_for("readyok", Duration::from_secs(5));
    thread::sleep(Duration::from_millis(400));
    e.send("stop");
    let line = e.wait_for("bestmove", Duration::from_secs(5));
    assert!(!line.contains("0000"), "{line}");
    e.quit();
}

#[test]
fn go_nodes_limit_terminates() {
    let mut e = Engine::start();
    e.send("position startpos moves d2d4 d7d5 c2c4 e7e6");
    e.send("go nodes 30000");
    e.wait_for("bestmove", Duration::from_secs(20));
    e.quit();
}

#[test]
fn go_movetime_respects_budget() {
    let mut e = Engine::start();
    e.send("position fen r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP2BPPP/R1BQ1RK1 w - - 0 9");
    let t = Instant::now();
    e.send("go movetime 300");
    e.wait_for("bestmove", Duration::from_secs(5));
    assert!(t.elapsed() < Duration::from_millis(1500), "overran: {:?}", t.elapsed());
    e.quit();
}

#[test]
fn ponderhit_ends_with_bestmove() {
    let mut e = Engine::start();
    e.send("position startpos moves e2e4 c7c5");
    e.send("go ponder wtime 2000 btime 2000 winc 0 binc 0");
    thread::sleep(Duration::from_millis(200));
    e.send("ponderhit");
    e.wait_for("bestmove", Duration::from_secs(10));
    e.quit();
}

#[test]
fn bench_is_deterministic() {
    let run = || {
        let mut e = Engine::start();
        e.send("bench 5");
        let line = e.wait_for("Nodes searched", Duration::from_secs(120));
        e.quit();
        line
    };
    assert_eq!(run(), run(), "bench node signature must be reproducible");
}

#[test]
fn checkmate_position_reports_null_move() {
    let mut e = Engine::start();
    // Fool's mate: white is checkmated, no legal move exists.
    e.send("position startpos moves f2f3 e7e5 g2g4 d8h4");
    e.send("go depth 3");
    let line = e.wait_for("bestmove", Duration::from_secs(5));
    assert_eq!(line.trim(), "bestmove 0000");
    e.quit();
}
