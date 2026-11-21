//! The control socket (ADR-0025): another program on this machine, such as a coding assistant, asks the
//! running window what it shows and for a picture of it, so nobody has to start a second copy to look.
//!
//! One JSON object per line in, one JSON line back. `{"cmd":"ping"}`, `{"cmd":"state"}`,
//! `{"cmd":"snapshot","out":"/abs/path.png"}`, and the commands that do what the user does in the window (ADR-0033): `open_outfit`,
//! `select`, `tool`, `fit`, `apply`, `cancel`, `camera`, `focus`, `reset`, `undo`, `redo`, `collide`, `visibility`, `brush`, `view`,
//! `characters`. The socket is `control.sock` in `$XDG_RUNTIME_DIR/arcanaeum/`
//! (mode 0600 in a 0700 folder), or where `ARCANAEUM_CONTROL` says; `ARCANAEUM_CONTROL=off` turns it off.
//! `arcanaeum ctl <cmd> [key=value ...]` is the client (`ctl wait` waits until the window is idle, `ctl raw '<json>'` sends JSON).

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use serde_json::{json, Value};

/// What a client asked for.
#[derive(Debug, PartialEq)]
pub enum Request {
    Ping,
    State,
    /// Save a picture of the window to this file.
    Snapshot { out: PathBuf },
    /// Do what the user does in the window (ADR-0033): the window decides what `cmd` is and what `args` mean.
    Remote { cmd: String, args: Value },
}

/// A request with the way back to the client that is waiting for the answer.
pub struct Call {
    pub request: Request,
    pub reply: Sender<Value>,
}

/// One line of a client's input as a request, or why it isn't one.
pub fn parse(line: &str) -> Result<Request, String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("not JSON: {e}"))?;
    match v["cmd"].as_str() {
        Some("ping") => Ok(Request::Ping),
        Some("state") => Ok(Request::State),
        Some("snapshot") => {
            let out = v["out"].as_str().ok_or("snapshot needs \"out\": the file to write")?;
            Ok(Request::Snapshot { out: PathBuf::from(out) })
        }
        Some(other) => Ok(Request::Remote { cmd: other.to_string(), args: v.clone() }),
        None => Err("missing \"cmd\"".into()),
    }
}

/// An error answer.
pub fn failure(message: impl Into<String>) -> Value {
    json!({ "ok": false, "error": message.into() })
}

pub use imp::{client, Control};

#[cfg(unix)]
mod imp {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    /// Where the socket is.
    pub fn socket_path() -> PathBuf {
        if let Some(p) = std::env::var_os("ARCANAEUM_CONTROL").filter(|p| p != "off") {
            return PathBuf::from(p);
        }
        dirs::runtime_dir().unwrap_or_else(std::env::temp_dir).join("arcanaeum").join("control.sock")
    }

    /// The listening socket; its requests wait here until the window's next frame answers them.
    pub struct Control {
        calls: Receiver<Call>,
        path: PathBuf,
    }

    impl Control {
        /// Listen, unless it is turned off or another running Arcanaeum already answers on the socket
        /// (the first copy keeps it; a second one, such as a scratch copy, must not take it over).
        pub fn start(ctx: &egui::Context) -> Option<Control> {
            if std::env::var_os("ARCANAEUM_CONTROL").is_some_and(|v| v == "off") {
                return None;
            }
            Self::start_at(ctx, socket_path())
        }

        pub fn start_at(ctx: &egui::Context, path: PathBuf) -> Option<Control> {
            if UnixStream::connect(&path).is_ok() {
                tracing::warn!("control socket {} is in use by another Arcanaeum; not taking it over", path.display());
                return None;
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).ok()?;
                if dir.file_name().is_some_and(|n| n == "arcanaeum") {
                    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
                }
            }
            let _ = std::fs::remove_file(&path); // a socket left behind by a copy that was killed
            let listener = UnixListener::bind(&path).ok()?;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            let (calls_tx, calls) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (calls_tx, ctx) = (calls_tx.clone(), ctx.clone());
                    std::thread::spawn(move || serve(stream, calls_tx, ctx));
                }
            });
            tracing::info!("control socket at {}", path.display());
            Some(Control { calls, path })
        }

        /// The requests that came in since the last frame.
        pub fn poll(&self) -> Vec<Call> {
            self.calls.try_iter().collect()
        }
    }

    impl Drop for Control {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// One client: read a line, hand it to the window, wait for its answer, write it back.
    fn serve(stream: UnixStream, calls: Sender<Call>, ctx: egui::Context) {
        let Ok(mut writer) = stream.try_clone() else { return };
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let answer = match parse(&line) {
                Err(e) => failure(e),
                Ok(request) => {
                    let (reply, wait) = channel();
                    if calls.send(Call { request, reply }).is_err() {
                        return;
                    }
                    ctx.request_repaint(); // wake the window if it is idle
                    wait.recv_timeout(Duration::from_secs(15)).unwrap_or_else(|_| failure("the window did not answer in 15 s"))
                }
            };
            if writeln!(writer, "{answer}").is_err() {
                return;
            }
        }
    }

    /// One value of a `key=value` argument: a number, a bool, JSON (starting with `[`, `{` or a quote), or text.
    fn value_of(text: &str) -> Value {
        match text {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => {
                if let Ok(n) = text.parse::<i64>() {
                    Value::from(n)
                } else if let Ok(f) = text.parse::<f64>() {
                    Value::from(f)
                } else if text.starts_with(['[', '{', '"']) {
                    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
                } else {
                    Value::String(text.to_string())
                }
            }
        }
    }

    /// One request and its answer on a fresh connection.
    fn ask(socket: &std::path::Path, request: &Value) -> Result<Value, String> {
        let mut stream = UnixStream::connect(socket).map_err(|e| format!("no Arcanaeum answers on {} ({e}). Is it running (not as a scratch copy)?", socket.display()))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        writeln!(stream, "{request}").map_err(|_| "could not send the request".to_string())?;
        let mut answer = String::new();
        if BufReader::new(stream).read_line(&mut answer).is_err() || answer.is_empty() {
            return Err("no answer".into());
        }
        serde_json::from_str(&answer).map_err(|e| format!("the answer was not JSON: {e}: {answer}"))
    }

    /// `arcanaeum ctl <cmd> [key=value ...]`, with `--socket PATH` for another socket. Prints the answer as a line of JSON; the exit code is
    /// 0 when it said ok. Special: `snapshot [--out FILE]` (or `out=FILE`), `wait [timeout=SECONDS]` (poll `state` until `idle`),
    /// `raw '<json>'` (send that object).
    pub fn client(args: &[String]) -> i32 {
        let usage = "usage: arcanaeum ctl <cmd> [key=value ...] [--socket PATH]   (cmds: ping state snapshot wait raw, and the window's: characters open_outfit select tool fit apply cancel camera focus reset undo redo collide visibility brush view)";
        let mut socket = socket_path();
        let mut cmd: Option<String> = None;
        let mut fields = serde_json::Map::new();
        let mut raw: Option<String> = None;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--socket" => match it.next() {
                    Some(p) => socket = PathBuf::from(p),
                    None => {
                        eprintln!("{usage}");
                        return 2;
                    }
                },
                "--out" => match it.next() {
                    Some(p) => {
                        fields.insert("out".into(), Value::String(p.clone()));
                    }
                    None => {
                        eprintln!("{usage}");
                        return 2;
                    }
                },
                other if cmd.is_none() && !other.starts_with("--") && !other.contains('=') => cmd = Some(other.to_string()),
                other if cmd.as_deref() == Some("raw") && raw.is_none() => raw = Some(other.to_string()),
                other if other.contains('=') => {
                    let (k, v) = other.split_once('=').unwrap();
                    fields.insert(k.to_string(), value_of(v));
                }
                _ => {
                    eprintln!("{usage}");
                    return 2;
                }
            }
        }
        let Some(cmd) = cmd else {
            eprintln!("{usage}");
            return 2;
        };
        let finish = |answer: Result<Value, String>| -> i32 {
            match answer {
                Ok(v) => {
                    println!("{v}");
                    if v["ok"] == true { 0 } else { 1 }
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        };
        match cmd.as_str() {
            "raw" => match raw.as_deref().map(serde_json::from_str::<Value>) {
                Some(Ok(v)) => finish(ask(&socket, &v)),
                _ => {
                    eprintln!("raw needs one JSON object: arcanaeum ctl raw '{{\"cmd\":\"ping\"}}'");
                    2
                }
            },
            "wait" => {
                // Poll until the window has nothing out: models loading, the fit thread working.
                let timeout = fields.get("timeout").and_then(Value::as_f64).unwrap_or(60.0);
                let start = std::time::Instant::now();
                loop {
                    match ask(&socket, &serde_json::json!({"cmd": "state"})) {
                        Ok(v) if v["idle"] == true => return finish(Ok(serde_json::json!({"ok": true, "idle": true, "waited_ms": start.elapsed().as_millis() as u64}))),
                        Ok(_) => {}
                        Err(e) => return finish(Err(e)),
                    }
                    if start.elapsed().as_secs_f64() > timeout {
                        return finish(Ok(serde_json::json!({"ok": false, "error": format!("still busy after {timeout} s")})));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            "snapshot" => {
                let out = fields.get("out").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("arcanaeum-snapshot.png"));
                // The window process has its own working folder: give it an absolute path.
                let out = if out.is_absolute() { out } else { std::env::current_dir().unwrap_or_default().join(out) };
                finish(ask(&socket, &serde_json::json!({"cmd": "snapshot", "out": out})))
            }
            other => {
                let mut request = serde_json::Map::new();
                request.insert("cmd".into(), Value::String(other.to_string()));
                request.extend(fields);
                finish(ask(&socket, &Value::Object(request)))
            }
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use super::*;

    /// No control socket on this system (a Unix-domain socket is how it talks).
    pub struct Control;

    impl Control {
        pub fn start(_ctx: &egui::Context) -> Option<Control> {
            None
        }
        pub fn poll(&self) -> Vec<Call> {
            Vec::new()
        }
    }

    pub fn client(_args: &[String]) -> i32 {
        eprintln!("arcanaeum ctl: the control socket is only on Linux and macOS");
        1
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn requests_parse() {
        assert_eq!(parse(r#"{"cmd":"ping"}"#), Ok(Request::Ping));
        assert_eq!(parse(r#"{"cmd":"state"}"#), Ok(Request::State));
        assert_eq!(parse(r#"{"cmd":"snapshot","out":"/tmp/a.png"}"#), Ok(Request::Snapshot { out: PathBuf::from("/tmp/a.png") }));
        assert!(parse(r#"{"cmd":"snapshot"}"#).is_err());
        // Any other command goes to the window, which says whether it knows it.
        assert_eq!(parse(r#"{"cmd":"explode","x":1}"#), Ok(Request::Remote { cmd: "explode".into(), args: serde_json::json!({"cmd": "explode", "x": 1}) }));
        assert!(parse("nope").is_err());
    }

    #[test]
    fn a_client_gets_the_answer_the_window_gives() {
        let dir = std::env::temp_dir().join(format!("arcanaeum-control-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("c.sock");
        let control = Control::start_at(&egui::Context::default(), path.clone()).expect("listens");
        // A second copy must not take the socket over.
        assert!(Control::start_at(&egui::Context::default(), path.clone()).is_none());
        let client_path = path.to_string_lossy().into_owned();
        let asker = std::thread::spawn(move || client(&["ping".into(), "--socket".into(), client_path]));
        let mut served = false;
        for _ in 0..200 {
            for call in control.poll() {
                assert_eq!(call.request, Request::Ping);
                call.reply.send(json!({"ok": true})).unwrap();
                served = true;
            }
            if served {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(served, "the request reached the window's side");
        assert_eq!(asker.join().unwrap(), 0);
        drop(control);
        assert!(!path.exists(), "the socket file goes with the window");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
