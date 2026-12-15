//! Fork: the cloud save engine follows a self-hosted server's per-shop v2
//! features (its own process: the server setting is global).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use hydra_cloud_save::eligibility::{is_v2_supported, is_v2_supported_after_probe};
use hydra_core::self_hosted;

/// A server that only stores Steam's v2 saves (a 5.x one: it advertises
/// the fix launcher 5.x needs, see `self_hosted::compat`).
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request = String::new();
            let _ = reader.read_line(&mut request);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let body = match request.split_whitespace().nth(1) {
                Some("/health") => r#"{"name":"hydra-server","status":"ok","version":"5.0.2"}"#,
                Some("/capabilities") => {
                    r#"{"features":["cloud-saves-v2","cloud-saves-v2-stable-ids"]}"#
                }
                _ => "{}",
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    base
}

#[test]
fn a_shop_the_server_does_not_store_has_no_v2_cloud_saves() {
    let dir = std::env::temp_dir().join(format!("hydra-v2-gates-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = hydra_db::Db::open(dir.join("db")).expect("db");
    // official Hydra stores them all
    assert!(is_v2_supported("epic", None, "fn"));

    self_hosted::set_url(&db, Some(&serve())).expect("server URL");
    self_hosted::init(&db);
    // the worker's check waits for the server's first answer
    assert!(!is_v2_supported_after_probe("epic", None, "fn"));
    assert!(self_hosted::has_capabilities());
    assert!(is_v2_supported_after_probe("steam", None, "620"));
    assert!(is_v2_supported("steam", None, "620"));
    assert!(!is_v2_supported("epic", None, "fn"));
    let _ = std::fs::remove_dir_all(&dir);
}
