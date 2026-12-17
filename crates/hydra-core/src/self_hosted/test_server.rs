//! A tiny HTTP/1.1 server for tests: answers each request from `respond`
//! (path with its query → status and JSON body), one connection at a time.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// One request the server got.
#[derive(Clone, Debug, PartialEq)]
pub struct Recorded {
    /// Upper case, e.g. `PUT`.
    pub method: String,
    /// With its query.
    pub path: String,
    /// The JSON body (`Null` when none or not JSON).
    pub body: Value,
}

/// The requests a [`serve_requests`] server got, oldest first.
pub type Log = Arc<Mutex<Vec<Recorded>>>;

/// Serves on 127.0.0.1 in a background thread; returns its base URL.
pub fn serve(respond: impl Fn(&str) -> (u16, String) + Send + 'static) -> String {
    serve_requests(move |request| respond(&request.path)).0
}

/// [`serve`], answering from the whole request, and recording every request
/// (before it's answered).
pub fn serve_requests(
    respond: impl Fn(&Recorded) -> (u16, String) + Send + 'static,
) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let log: Log = Arc::default();
    let recorded = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                continue;
            }
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; length];
            let _ = std::io::Read::read_exact(&mut reader, &mut body);
            let mut parts = request_line.split_whitespace();
            let request = Recorded {
                method: parts.next().unwrap_or("GET").to_string(),
                path: parts.next().unwrap_or("/").to_string(),
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            };
            if let Ok(mut log) = recorded.lock() {
                log.push(request.clone());
            }
            let (status, body) = respond(&request);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (base, log)
}

/// A state with a server at `url` that offers `features`.
pub fn server_state(url: &str, features: &[&str]) -> super::State {
    super::State {
        url: Some(url.to_string()),
        capabilities: Some(super::Capabilities {
            url: url.to_string(),
            version: None,
            features: features.iter().map(|f| f.to_string()).collect(),
            launcher: None,
        }),
    }
}

/// The requests `log` holds so far.
pub fn requests(log: &Log) -> Vec<Recorded> {
    log.lock().map(|log| log.clone()).unwrap_or_default()
}

/// A database of its own, in a new folder (LevelDB locks its folder).
pub fn temp_db() -> std::sync::Arc<hydra_db::Db> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hydra-test-db-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    std::sync::Arc::new(hydra_db::Db::open(&dir).expect("db"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HydraApi, Options};

    #[test]
    fn records_requests_and_signs_in_with_a_user_id() {
        let (base, log) = serve_requests(|_| (200, "{}".into()));
        let api = HydraApi::for_tests(&base, "user-7");
        assert_eq!(api.auth_context().expect("auth").user_id, "user-7");
        api.put(
            "/profile/x?a=1",
            &serde_json::json!({ "k": 1 }),
            Options::default(),
        )
        .expect("put");
        let got = requests(&log);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].method, "PUT");
        assert_eq!(got[0].path, "/profile/x?a=1");
        assert_eq!(got[0].body["k"], 1);
    }
}
