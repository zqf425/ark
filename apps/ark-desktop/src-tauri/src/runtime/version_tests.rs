//! Version checks for both existing listeners and sidecar startup.
use super::*;
use std::io::BufRead;
use std::net::TcpListener;

#[test]
fn unused_loopback_port_allows_sidecar_startup() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    assert_eq!(probe_listener(address, "1.2.3"), None);
}

#[test]
fn does_not_reuse_an_older_runtime() {
    let old = classify_health(
        b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"ok\",\"version\":\"0.2.0\",\"uptime_ms\":1}",
        "1.2.3",
    );
    assert_eq!(old, Listener::Mismatch("0.2.0".into()));
    let script = conflict_script(Some(old), "1.2.3").unwrap();
    assert!(script.contains(r#"["1.2.3","0.2.0"]"#));
    assert!(conflict_script(Some(Listener::Compatible), "1.2.3").is_none());
}

#[test]
fn health_can_arrive_across_reads() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(&stream);
        while reader.read_line(&mut String::new()).unwrap() > 2 {}
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(10));
        let body = serde_json::json!({"status":"ok","version":"1.2.3","uptime_ms":1});
        write!(stream, "{body}").unwrap();
    });
    assert_eq!(
        read_health(TcpStream::connect(address).unwrap(), "1.2.3").unwrap(),
        Listener::Compatible
    );
    server.join().unwrap();
}

#[test]
fn runtime_health_probe_rejects_the_legacy_live_shape() {
    assert_eq!(
        classify_health(
            b"HTTP/1.1 200 OK\r\n\r\n{\"ok\":true,\"status\":\"live\"}",
            "1.2.3"
        ),
        Listener::Unknown
    );
    assert_eq!(
        classify_health(
            b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"ok\",\"version\":",
            "1.2.3"
        ),
        Listener::Unknown
    );
    assert!(conflict_script(Some(Listener::Unknown), "1.2.3").is_some());
}

#[test]
fn unavailable_runtime_cannot_enable_the_workspace() {
    assert!(conflict_script(None, "1.2.3").is_some());
}
