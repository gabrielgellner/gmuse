//! **A bounded call is bounded while it asks, not only while it waits** — #602.
//!
//! An engine that shakes hands and then stops reading never drains the socket. A bounded call
//! wrote its request with a blocking write before its timer started, so a request bigger than
//! the socket's buffer blocked for ever: Linux CI sat fifty minutes on it. Here the request is
//! 4 MB, past any socket buffer on any platform, and the call must come back as timed out.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

#[test]
fn a_call_to_an_engine_that_stopped_reading_times_out_rather_than_hanging() {
    let dir = std::env::temp_dir().join(format!("gmuse-client-bound-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    let socket = dir.join("engine.sock");
    let listener = UnixListener::bind(&socket).expect("bind");

    // Answers the handshake, then holds the connection and never reads again.
    let (read_after, after) = std::sync::mpsc::channel::<usize>();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut hello = String::new();
        reader.read_line(&mut hello).expect("hello");
        let id = serde_json::from_str::<serde_json::Value>(&hello).expect("json")["id"].clone();
        let mut w = stream.try_clone().expect("clone");
        writeln!(
            w,
            "{}",
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {
                "protocol": "gmuse/0", "engine_generation": "t", "stream_generation": 0,
                "engine_now_ns": 0, "sample_rate": 48000, "capabilities": [] } })
        )
        .expect("answer");
        // What the reader had buffered past the hello line is all this side ever takes.
        let _ = read_after.send(reader.buffer().len());
        std::thread::sleep(Duration::from_secs(60));
        drop(stream);
    });

    let client =
        gmuse_client::Client::connect(&socket, "test", "0").expect("the handshake is answered");
    let big = "x".repeat(4 << 20);
    let (done, outcome) = std::sync::mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        let r = client.call_within(
            "library.apply",
            Some(serde_json::json!({ "facts": [big] })),
            Duration::from_secs(1),
        );
        let _ = done.send(r.map(|_| ()).map_err(|e| e.to_string()));
    });

    let result = outcome.recv_timeout(Duration::from_secs(10)).expect(
        "a call bounded at one second was still writing after ten — the write is unbounded",
    );
    let err = result.expect_err("an engine that never read the request answered it");
    assert!(
        err.contains("timed out"),
        "not reported as a timeout: {err}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "bounded at a second, took {:?}",
        started.elapsed()
    );
    // The instrument: the fake really did stop reading — it never took more than what was
    // buffered with the handshake, a few KB at most against a 4 MB request.
    let taken = after
        .recv_timeout(Duration::from_secs(1))
        .expect("the fake reported");
    assert!(
        taken < 1 << 20,
        "the fake read {taken} bytes, so the request was drained"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
