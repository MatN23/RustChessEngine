//! Minimal blocking Lichess Bot API client (ureq + rustls).

use serde_json::Value;
use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

#[derive(Debug)]
pub enum ApiError {
    /// The server answered with a non-2xx status.
    Status(u16, String),
    /// Connection / TLS / timeout problem.
    Transport(String),
    /// We refused to build the request (malformed id / move).
    BadInput(String),
}

impl ApiError {
    /// Seconds Lichess asks us to wait (`{"ratelimit":{"seconds":N}}`), if the error says so. Lichess
    /// answers a per-opponent limit ("X played 100 games against other bots today") with HTTP 400
    /// and this field, not with 429.
    pub fn rate_limit_seconds(&self) -> Option<u64> {
        let ApiError::Status(_, body) = self else { return None };
        if let Ok(v) = serde_json::from_str::<Value>(body) {
            if let Some(s) = v["ratelimit"]["seconds"].as_u64() {
                return Some(s);
            }
        }
        // The body is truncated to 300 bytes, which can cut the JSON: scan for the number.
        let i = body.find("\"seconds\":")? + "\"seconds\":".len();
        let digits: String = body[i..]
            .chars()
            .skip_while(|c| c.is_whitespace())
            .take_while(|c| c.is_ascii_digit())
            .collect();
        digits.parse().ok()
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Status(code, body) => write!(f, "HTTP {code}: {body}"),
            ApiError::Transport(e) => write!(f, "network error: {e}"),
            ApiError::BadInput(e) => write!(f, "bad input: {e}"),
        }
    }
}

impl std::error::Error for ApiError {}

fn map_err(e: ureq::Error) -> ApiError {
    match e {
        ureq::Error::Status(code, resp) => {
            let mut body = resp.into_string().unwrap_or_default();
            body.truncate(300);
            ApiError::Status(code, body)
        }
        ureq::Error::Transport(t) => ApiError::Transport(t.to_string()),
    }
}

/// Ids come from the network and end up inside URL paths; only allow what
/// Lichess actually uses.
fn valid_id(s: &str) -> bool {
    (8..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Lichess usernames: letters, digits, `_` and `-`, 2 to 30 characters.
pub fn valid_username(s: &str) -> bool {
    (2..=30).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_uci(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 4 || b.len() == 5)
        && (b'a'..=b'h').contains(&b[0])
        && (b'1'..=b'8').contains(&b[1])
        && (b'a'..=b'h').contains(&b[2])
        && (b'1'..=b'8').contains(&b[3])
        && (b.len() == 4 || matches!(b[4], b'q' | b'r' | b'b' | b'n'))
}

#[derive(Debug, Clone)]
pub struct Account {
    pub id: String,
    pub username: String,
}

pub struct LichessClient {
    base: String,
    auth: String,
    /// Short request/response calls: hard overall timeout.
    api: ureq::Agent,
    /// Long-lived NDJSON streams: only a per-read timeout. Lichess sends a
    /// keep-alive newline every few seconds, so silence means a dead socket.
    stream: ureq::Agent,
}

impl LichessClient {
    pub fn new(base_url: &str, token: &str) -> Self {
        let api = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .user_agent("RustChessEngine-lichess-bot")
            .build();
        let stream = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(90))
            .user_agent("RustChessEngine-lichess-bot")
            .build();
        LichessClient {
            base: base_url.trim_end_matches('/').to_string(),
            auth: format!("Bearer {token}"),
            api,
            stream,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    pub fn account(&self) -> Result<Account, ApiError> {
        let body = self
            .api
            .get(&self.url("/api/account"))
            .set("Authorization", &self.auth)
            .call()
            .map_err(map_err)?
            .into_string()
            .map_err(|e| ApiError::Transport(e.to_string()))?;
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| ApiError::Status(200, format!("account response is not JSON: {e}")))?;
        let id = v["id"].as_str().unwrap_or("").to_lowercase();
        if id.is_empty() {
            return Err(ApiError::Status(200, "account response had no id".into()));
        }
        Ok(Account {
            id,
            username: v["username"].as_str().unwrap_or("?").to_string(),
        })
    }

    fn open_stream(&self, path: &str) -> Result<NdjsonStream, ApiError> {
        let resp = self
            .stream
            .get(&self.url(path))
            .set("Authorization", &self.auth)
            .set("Accept", "application/x-ndjson")
            .call()
            .map_err(map_err)?;
        Ok(NdjsonStream::from_reader(resp.into_reader()))
    }

    pub fn open_event_stream(&self) -> Result<NdjsonStream, ApiError> {
        self.open_stream("/api/stream/event")
    }

    pub fn open_game_stream(&self, game_id: &str) -> Result<NdjsonStream, ApiError> {
        if !valid_id(game_id) {
            return Err(ApiError::BadInput(format!("game id {game_id:?}")));
        }
        self.open_stream(&format!("/api/bot/game/stream/{game_id}"))
    }

    fn post(&self, path: &str, form: &[(&str, &str)]) -> Result<(), ApiError> {
        let req = self
            .api
            .post(&self.url(path))
            .set("Authorization", &self.auth);
        let res = if form.is_empty() {
            req.send_bytes(&[])
        } else {
            req.send_form(form)
        };
        res.map(|_| ()).map_err(map_err)
    }

    pub fn accept_challenge(&self, id: &str) -> Result<(), ApiError> {
        if !valid_id(id) {
            return Err(ApiError::BadInput(format!("challenge id {id:?}")));
        }
        self.post(&format!("/api/challenge/{id}/accept"), &[])
    }

    pub fn decline_challenge(&self, id: &str, reason: &str) -> Result<(), ApiError> {
        if !valid_id(id) {
            return Err(ApiError::BadInput(format!("challenge id {id:?}")));
        }
        self.post(&format!("/api/challenge/{id}/decline"), &[("reason", reason)])
    }

    /// Challenge another account to a standard game. Returns the challenge id (which becomes the
    /// game id if the opponent accepts).
    pub fn create_challenge(
        &self,
        username: &str,
        rated: bool,
        limit_secs: u32,
        increment_secs: u32,
    ) -> Result<String, ApiError> {
        if !valid_username(username) {
            return Err(ApiError::BadInput(format!("username {username:?}")));
        }
        let limit = limit_secs.to_string();
        let inc = increment_secs.to_string();
        let body = self
            .api
            .post(&self.url(&format!("/api/challenge/{username}")))
            .set("Authorization", &self.auth)
            .send_form(&[
                ("rated", if rated { "true" } else { "false" }),
                ("clock.limit", limit.as_str()),
                ("clock.increment", inc.as_str()),
                ("variant", "standard"),
            ])
            .map_err(map_err)?
            .into_string()
            .map_err(|e| ApiError::Transport(e.to_string()))?;
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| ApiError::Status(200, format!("challenge response is not JSON: {e}")))?;
        let id = v["challenge"]["id"]
            .as_str()
            .or_else(|| v["id"].as_str())
            .unwrap_or("");
        if !valid_id(id) {
            return Err(ApiError::Status(200, "challenge response had no usable id".into()));
        }
        Ok(id.to_string())
    }

    /// Start a game against Lichess's built-in Stockfish (`level` 1..=8). The game begins at once
    /// and shows up on the event stream; returns its id.
    pub fn create_ai_game(
        &self,
        level: u8,
        limit_secs: u32,
        increment_secs: u32,
        white: bool,
    ) -> Result<String, ApiError> {
        if !(1..=8).contains(&level) {
            return Err(ApiError::BadInput(format!("AI level {level}")));
        }
        let level = level.to_string();
        let limit = limit_secs.to_string();
        let inc = increment_secs.to_string();
        let color = if white { "white" } else { "black" };
        let mut form: Vec<(&str, &str)> = vec![("level", level.as_str()), ("color", color), ("variant", "standard")];
        // limit and increment both 0 = no clock at all (unlimited time).
        if limit_secs > 0 || increment_secs > 0 {
            form.push(("clock.limit", limit.as_str()));
            form.push(("clock.increment", inc.as_str()));
        }
        let body = self
            .api
            .post(&self.url("/api/challenge/ai"))
            .set("Authorization", &self.auth)
            .send_form(&form)
            .map_err(map_err)?
            .into_string()
            .map_err(|e| ApiError::Transport(e.to_string()))?;
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| ApiError::Status(200, format!("AI game response is not JSON: {e}")))?;
        let id = v["id"].as_str().or_else(|| v["gameId"].as_str()).unwrap_or("");
        if !valid_id(id) {
            return Err(ApiError::Status(200, "AI game response had no usable id".into()));
        }
        Ok(id.to_string())
    }

    pub fn cancel_challenge(&self, id: &str) -> Result<(), ApiError> {
        if !valid_id(id) {
            return Err(ApiError::BadInput(format!("challenge id {id:?}")));
        }
        self.post(&format!("/api/challenge/{id}/cancel"), &[])
    }

    /// Usernames of bots that are currently online (at most `limit`).
    pub fn online_bots(&self, limit: usize) -> Result<Vec<String>, ApiError> {
        let body = self
            .api
            .get(&self.url(&format!("/api/bot/online?nb={}", limit.clamp(1, 200))))
            .set("Authorization", &self.auth)
            .call()
            .map_err(map_err)?
            .into_string()
            .map_err(|e| ApiError::Transport(e.to_string()))?;
        Ok(body
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| v["username"].as_str().or_else(|| v["id"].as_str()).map(str::to_string))
            .filter(|n| valid_username(n))
            .collect())
    }

    pub fn make_move(&self, game_id: &str, uci: &str) -> Result<(), ApiError> {
        if !valid_id(game_id) {
            return Err(ApiError::BadInput(format!("game id {game_id:?}")));
        }
        if !valid_uci(uci) {
            return Err(ApiError::BadInput(format!("move {uci:?}")));
        }
        self.post(&format!("/api/bot/game/{game_id}/move/{uci}"), &[])
    }
}

pub enum StreamItem {
    Event(Value),
    /// Blank line (Lichess heartbeat) or a line we could not parse.
    KeepAlive,
}

/// Newline-delimited JSON stream reader.
pub struct NdjsonStream {
    reader: BufReader<Box<dyn Read + Send + Sync>>,
    buf: String,
}

impl NdjsonStream {
    pub fn from_reader<R: Read + Send + Sync + 'static>(r: R) -> Self {
        NdjsonStream {
            reader: BufReader::new(Box::new(r)),
            buf: String::new(),
        }
    }

    /// `None` = clean end of stream. `Some(Err)` = read error / timeout.
    pub fn next_item(&mut self) -> Option<std::io::Result<StreamItem>> {
        self.buf.clear();
        match self.reader.read_line(&mut self.buf) {
            Ok(0) => None,
            Ok(_) => {
                let line = self.buf.trim();
                if line.is_empty() {
                    return Some(Ok(StreamItem::KeepAlive));
                }
                match serde_json::from_str::<Value>(line) {
                    Ok(v) => Some(Ok(StreamItem::Event(v))),
                    Err(e) => {
                        eprintln!("warning: ignoring unparseable stream line ({e})");
                        Some(Ok(StreamItem::KeepAlive))
                    }
                }
            }
            Err(e) => Some(Err(e)),
        }
    }
}
