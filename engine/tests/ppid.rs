//! The MCP wrapper and its hooks must tell the daemon which agent session they belong to:
//! the wrapper sends its parent's pid, a hook sends its whole ancestor chain. Run the real binary
//! against a fake daemon and read the headers it sends.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};

/// Runs `mcp <args>` as our child, feeds it `stdin`, returns the lower-cased request it sent to the fake daemon.
fn request_sent_by(args: &[&str], stdin: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let tmp = std::env::temp_dir().join(format!("yapfc-ppid-{}-{}", std::process::id(), args.join("_")));
    std::fs::create_dir_all(&tmp).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mcp"))
        .args(args)
        .env("YAPFC_URL", format!("http://127.0.0.1:{port}"))
        .env("APPDATA", &tmp) // the token file goes here, not into the user's real config
        .env("HOME", &tmp)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let (mut s, _) = listener.accept().unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
    }
    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&tmp);
    String::from_utf8_lossy(&got).to_lowercase()
}

fn header<'a>(req: &'a str, name: &str) -> Option<&'a str> {
    req.lines().find_map(|l| l.strip_prefix(&format!("{name}:"))).map(str::trim)
}

#[test]
fn wrapper_reports_its_parent_pid() {
    let req = request_sent_by(&[], "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"say\",\"arguments\":{\"text\":\"hi\"}}}\n");
    assert_eq!(header(&req, "x-yapfc-ppid"), Some(std::process::id().to_string().as_str()), "request:\n{req}");
}

#[test]
fn hook_reports_a_chain_that_contains_its_session() {
    let req = request_sent_by(&["hook", "post"], "{}");
    let anc = header(&req, "x-yapfc-anc").unwrap_or_default();
    let me = std::process::id().to_string();
    assert!(anc.split(',').any(|p| p == me), "ancestors {anc:?} must hold the spawning process {me}");
}
