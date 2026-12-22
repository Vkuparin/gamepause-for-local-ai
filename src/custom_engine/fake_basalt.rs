//! In-process stand-in for a Basalt server's HTTP API, for tests only. It
//! follows the documented contract by default and can be told to misbehave.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::config::{CustomProfile, Endpoint};
use super::presets::PresetTemplate;

pub(crate) const KEY: &str = "fixture-key";

/// One scripted answer to `/pause` or `/wake`, used instead of the default.
#[derive(Clone, Debug)]
pub(crate) enum Scripted {
    /// Admission closes, but the model stays loaded.
    Busy,
    /// This status and body; nothing changes.
    Reply(u16, &'static str),
    /// Close the connection without an answer. `true` applies the request.
    Drop(bool),
}

#[derive(Clone, Debug)]
pub(crate) struct State {
    /// `/openapi.json`; null answers 404.
    pub api: Value,
    pub engine: Value,
    pub started: u64,
    pub paused: bool,
    pub loaded: bool,
    pub loading: bool,
    pub running: u64,
    pub queued: u64,
    /// The `activity` object, left out while null.
    pub activity: Value,
    /// `models[]` rows of a server with several models.
    pub models: Vec<Value>,
    pub pause: VecDeque<Scripted>,
    pub wake: VecDeque<Scripted>,
    /// Answer `/v1/status` with exactly this.
    pub status: Option<(u16, String)>,
    /// Every request as `METHOD /path`.
    pub requests: Vec<String>,
    /// Bodies sent to `/pause` and `/wake`.
    pub bodies: Vec<String>,
}
/// The parts of the API description that tell 0.10.0 from 0.9.
pub(crate) fn api_description(recent: bool) -> Value {
    let mut chat = json!({"properties": {"stream": {}}});
    if recent {
        chat["properties"]["reasoning_budget_tokens"] = json!({"type": "integer"});
    }
    json!({
        "info": {"version": "0"},
        "paths": {"/pause": {"post": {}}},
        "components": {"schemas": {
            "ChatRequest": chat,
            "PauseRequest": {"properties": {"unload": {"type": "boolean"}}},
        }},
    })
}
impl State {
    fn describe(&self) -> Value {
        let mut body = json!({
            "engine": self.engine, "started": self.started,
            "loaded": self.loaded, "loading": self.loading,
            "concurrency": {"running": self.running, "queued": self.queued},
        });
        // The field is absent, not false, while nothing holds the server.
        if self.paused {
            body["paused"] = json!(true);
        }
        if !self.activity.is_null() {
            body["activity"] = self.activity.clone();
        }
        if !self.models.is_empty() {
            body["models"] = json!(self.models);
        }
        body
    }
    fn pause(&mut self) {
        self.paused = true;
        self.loaded = false;
    }
    fn wake(&mut self) {
        self.paused = false;
        self.loaded = true;
    }
}

pub(crate) struct FakeBasalt {
    pub port: u16,
    pub state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl FakeBasalt {
    pub fn start() -> Self {
        Self::start_on(0)
    }
    /// Take the place of an earlier server on its port.
    pub fn start_on(port: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State {
            engine: json!("0.10.0"),
            api: Value::Null,
            started: 1_000,
            paused: false,
            loaded: true,
            loading: false,
            running: 0,
            queued: 0,
            activity: Value::Null,
            models: vec![],
            pause: VecDeque::new(),
            wake: VecDeque::new(),
            status: None,
            requests: vec![],
            bodies: vec![],
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopping) = (state.clone(), stop.clone());
        let thread = Some(std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopping.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(stream) = stream {
                    serve(stream, &shared);
                }
            }
        }));
        Self {
            port,
            state,
            stop,
            thread,
        }
    }
    pub fn edit(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap());
    }
    /// How many times `request`, such as `POST /wake`, arrived.
    pub fn count(&self, request: &str) -> usize {
        let state = self.state.lock().unwrap();
        state.requests.iter().filter(|r| *r == request).count()
    }
    /// A new server process: its own start time, model loaded, no hold.
    pub fn restart(&self) {
        self.edit(|state| {
            state.started += 100;
            state.paused = false;
            state.loaded = true;
            state.loading = false;
        });
    }
    /// A complete API-hold profile for this server.
    pub fn profile(&self) -> CustomProfile {
        let mut profile = PresetTemplate::basalt_api().draft_profile();
        profile.endpoint = Some(Endpoint {
            address: format!("127.0.0.1:{}", self.port),
            sealed_bearer: Some(crate::process_session::seal_value(&KEY.to_string()).unwrap()),
        });
        profile
    }
}
impl Drop for FakeBasalt {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        // The port is free only once the listener is gone.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(mut stream: TcpStream, shared: &Mutex<State>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 4096];
    let (head, body) = loop {
        match stream.read(&mut buffer) {
            Ok(count) if count > 0 => bytes.extend_from_slice(&buffer[..count]),
            _ => return,
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map_or(0, |(_, value)| value.trim().parse().unwrap());
        if body.len() >= length {
            break (head.to_string(), body.to_string());
        }
    };
    let line = head.lines().next().unwrap_or_default();
    let request = line.rsplit_once(' ').map_or(line, |(request, _)| request);
    let has = |wanted: &str| head.lines().any(|line| line.eq_ignore_ascii_case(wanted));
    let mut state = shared.lock().unwrap();
    state.requests.push(request.into());
    let reply = if !has(&format!("authorization: Bearer {KEY}")) {
        Some((401, json!({"error": "unauthorized"}).to_string()))
    } else {
        match request {
            "GET /v1/status" => Some(
                state
                    .status
                    .clone()
                    .unwrap_or_else(|| (200, state.describe().to_string())),
            ),
            "GET /health" => Some((200, state.describe().to_string())),
            "GET /openapi.json" if !state.api.is_null() => Some((200, state.api.to_string())),
            "POST /pause" | "POST /wake" if !has("content-type: application/json") => {
                Some((415, "{}".into()))
            }
            "POST /pause" => {
                state.bodies.push(body);
                match state.pause.pop_front() {
                    None => {
                        let unload = if state.loaded {
                            "unloaded"
                        } else {
                            "not loaded"
                        };
                        state.pause();
                        Some((200, json!({"status":"paused","unload":unload}).to_string()))
                    }
                    Some(Scripted::Busy) => {
                        state.paused = true;
                        Some((200, r#"{"status":"paused","unload":"busy"}"#.into()))
                    }
                    Some(Scripted::Reply(status, body)) => Some((status, body.into())),
                    Some(Scripted::Drop(apply)) => {
                        if apply {
                            state.pause();
                        }
                        None
                    }
                }
            }
            "POST /wake" => {
                state.bodies.push(body);
                match state.wake.pop_front() {
                    None => {
                        state.wake();
                        Some((200, r#"{"status":"awake"}"#.into()))
                    }
                    Some(Scripted::Busy) => Some((409, r#"{"error":"busy"}"#.into())),
                    Some(Scripted::Reply(status, body)) => Some((status, body.into())),
                    Some(Scripted::Drop(apply)) => {
                        if apply {
                            state.wake();
                        }
                        None
                    }
                }
            }
            _ => Some((404, "{}".into())),
        }
    };
    drop(state);
    if let Some((status, body)) = reply {
        let _ = write!(
            stream,
            "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
}
