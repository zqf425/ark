//! Desktop-only `arkd` supervision.
//!
//! The shell starts one local runtime when no listener already owns the port.
//! It deliberately does not import an ark crate: process lifecycle is its only
//! responsibility and Agent/provider/plugin decisions remain in `arkd`.
//!
//! The main window is created only after `arkd` answers `/health`: the page's
//! first act is `GET /v1/threads`, and a window that loads before the runtime
//! binds its listener turns the dev proxy's connection refusal into a bare
//! `HTTP 500` error in the thread list (retry-only recovery). Gating the window
//! on the same health probe the shell already trusts removes the race at its
//! source instead of papering over it in the renderer.
//!
//! Supervision diagnostics go straight to the console: the shell installs no
//! logger, so a `log` record would be dropped and a runtime that never binds
//! would leave no trace of why.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_shell::{process::CommandEvent, ShellExt};

const RUNTIME_PORT: u16 = 18_791;
pub(super) const RUNTIME_ADDRESS: &str = "127.0.0.1:18791";
/// The server drains for 10 seconds; leave time for its final process teardown.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(12);
const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How often the readiness watcher re-probes `/health`.
const READY_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// Fallback cap for the readiness wait. Debug builds reach here through
/// `cargo run`, which may compile first, so the default stays generous; an
/// exited child aborts the wait early, so a broken runtime never stalls the
/// window for the full budget.
const DEFAULT_READY_TIMEOUT_SECS: u64 = 120;
const READY_TIMEOUT_ENV: &str = "ARK_DESKTOP_READY_TIMEOUT_SECS";

/// The process started by this shell, if any.
///
/// Existing listeners are deliberately not recorded, so shutdown never kills a
/// user-managed runtime. The mutex only protects ownership transfer; it is not
/// held while waiting for a process to exit.
#[derive(Default)]
pub struct ManagedRuntime(Mutex<Option<ManagedProcess>>);

struct ManagedProcess {
    child: tauri_plugin_shell::process::CommandChild,
    exited: Arc<AtomicBool>,
    bound: Arc<AtomicBool>,
}

/// Start arkd for this AppHandle or show the existing listener's status.
/// Returns a Tauri result for window creation or process startup.
pub fn launch(app: &AppHandle) -> tauri::Result<()> {
    if let Some(listener) = probe_existing_listener() {
        return create_main_window(app, Some(listener));
    }

    let command = runtime_command(app)?;
    let (mut events, child) = command
        .spawn()
        .map_err(|error| tauri::Error::Anyhow(anyhow::anyhow!(error)))?;
    // The runtime's exit is observable outside the logging task: the readiness
    // watcher aborts as soon as the child dies instead of burning its whole
    // timeout against a process that will never bind.
    let exited = Arc::new(AtomicBool::new(false));
    let bound = Arc::new(AtomicBool::new(false));
    app.state::<ManagedRuntime>().set(ManagedProcess {
        child,
        exited: exited.clone(),
        bound: bound.clone(),
    });

    tauri::async_runtime::spawn({
        let exited = exited.clone();
        async move {
            while let Some(event) = events.recv().await {
                match event {
                    CommandEvent::Stdout(line) => {
                        let line = String::from_utf8_lossy(&line);
                        // A same-version service can win the race while cargo is
                        // building. Only our child's bind announcement proves ownership.
                        if line.trim() == format!("arkd listening on {RUNTIME_ADDRESS}") {
                            bound.store(true, Ordering::Release);
                        }
                        console(&format!("arkd: {line}"))
                    }
                    CommandEvent::Stderr(line) => {
                        console(&format!("arkd: {}", String::from_utf8_lossy(&line)))
                    }
                    CommandEvent::Terminated(payload) => {
                        console(&format!("arkd exited: {payload:?}"));
                        exited.store(true, Ordering::Release);
                    }
                    _ => {}
                }
            }
            // The event stream closing also means the process is gone.
            exited.store(true, Ordering::Release);
        }
    });

    tauri::async_runtime::spawn(readiness_watch(app.clone(), exited));
    Ok(())
}

/// Wait for the runtime to answer `/health`, then create the main window.
///
/// A timeout or an exited child still opens the window so the renderer can
/// show its own error state instead of the app appearing not to start.
async fn readiness_watch(app: AppHandle, exited: Arc<AtomicBool>) {
    let timeout = ready_timeout();
    let listener = wait_until_ready(probe_existing_listener, exited.clone(), timeout).await;
    if listener.is_none() {
        // This console is the only diagnosis surface for a failed dev start:
        // the shell installs no logger, so a `log` record would be dropped and
        // the child output forwarded above is all the user can act on.
        if exited.load(Ordering::Acquire) {
            console(&format!(
                "arkd exited before binding {RUNTIME_ADDRESS}; read the arkd output above. Opening the window anyway"
            ));
        } else {
            console(&format!(
                "arkd did not answer /health within {}s; a cold `cargo run` build can take longer (raise {READY_TIMEOUT_ENV}). Opening the window anyway",
                timeout.as_secs()
            ));
        }
    }
    if let Err(error) = create_main_window(&app, listener) {
        console(&format!("failed to create the main window: {error}"));
    }
}

/// Write one diagnostic line to the console.
///
/// `println!` panics when the handle is invalid, and a release build is a
/// GUI-subsystem process with no console attached: a failed write must never
/// take the shell down with it.
fn console(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// A newly bound sidecar may not serve HTTP yet. Retry incomplete probes
/// within the startup budget, but surface a confirmed version conflict at once.
async fn wait_until_ready<F>(
    mut probe: F,
    exited: Arc<AtomicBool>,
    timeout: Duration,
) -> Option<Listener>
where
    F: FnMut() -> Option<Listener>,
{
    let deadline = Instant::now() + timeout;
    loop {
        let result = probe();
        if matches!(result, Some(Listener::Compatible | Listener::Mismatch(_)))
            || exited.load(Ordering::Relaxed)
            || Instant::now() >= deadline
        {
            return result;
        }
        tokio::time::sleep(READY_POLL_INTERVAL).await;
    }
}

/// Readiness budget, overridable for faster dev loops.
fn ready_timeout() -> Duration {
    let secs = std::env::var(READY_TIMEOUT_ENV)
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(DEFAULT_READY_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

/// Create the app window with the settings that used to live in
/// `tauri.conf.json` (`windows[0]`); the label must stay `"main"` so the
/// `default` capability keeps applying.
fn create_main_window(app: &AppHandle, listener: Option<Listener>) -> tauri::Result<()> {
    // Only a dev build trusts `build.devUrl`: a release binary must not
    // whitelist a local Vite origin just because the key survived in the
    // generated config (`is_dev` is false once `custom-protocol` is on).
    let dev_origin = if tauri::is_dev() {
        app.config().build.dev_url.clone()
    } else {
        None
    };
    let navigator = app.clone();
    let popup = app.clone();
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::default());
    if let Some(script) = conflict_script(listener) {
        builder = builder.initialization_script(script);
    }
    let window = builder
        .title("ark")
        .inner_size(1440.0, 920.0)
        .min_inner_size(960.0, 640.0)
        .resizable(true)
        // The window owns the only surface that can show the workspace again:
        // the renderer is a single-page app with no router or history UI, and
        // model prose can carry arbitrary links. A foreign document must
        // therefore never replace it in place — the refused navigation is
        // handed to the OS browser instead.
        .on_navigation(move |url| {
            if is_internal_url(url, dev_origin.as_ref()) {
                return true;
            }
            console(&format!(
                "opening external navigation in the system browser: {url}"
            ));
            open_in_browser(&navigator, url);
            false
        })
        // `window.open`/`target=_blank` would spawn a second webview with no
        // capability and no route back into the app; treat it as a link too.
        .on_new_window(move |url, _features| {
            open_in_browser(&popup, &url);
            tauri::webview::NewWindowResponse::Deny
        })
        // The default native drag-drop handler swallows file drops before the
        // webview sees them (Windows WebView2 replaces the HTML5 handler), so
        // the composer's drag-drop attachments never fire. Disabling it hands
        // drops back to the page; no Tauri `DragDropEvent` consumer exists.
        .disable_drag_drop_handler()
        .build()?;
    let _ = window.set_focus();
    Ok(())
}

/// Whether a top-level navigation may load inside the app window.
///
/// Allowed: the bundled asset origins (`tauri://localhost` on macOS/Linux,
/// `http(s)://tauri.localhost` on Windows) and, in development, the Vite
/// origin declared by `build.devUrl`. Everything else is a foreign document.
fn is_internal_url(url: &tauri::Url, dev_origin: Option<&tauri::Url>) -> bool {
    if url.scheme() == "tauri" {
        return url.host_str() == Some("localhost");
    }
    if url.host_str() == Some("tauri.localhost") {
        return matches!(url.scheme(), "http" | "https");
    }
    dev_origin.is_some_and(|dev| same_origin(dev, url))
}

/// Origin comparison that ignores path/query and treats default ports as equal.
fn same_origin(left: &tauri::Url, right: &tauri::Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
}

/// Hand a web URL to the OS default handler.
///
/// A missing handler or a refused scheme must never fail the navigation
/// decision: the window simply stays where it was, which is the safe outcome.
fn open_in_browser(app: &AppHandle, url: &tauri::Url) {
    if !matches!(url.scheme(), "http" | "https") {
        console(&format!("refusing to open a non-web url externally: {url}"));
        return;
    }
    if let Err(error) = app.opener().open_url(url.as_str(), None::<&str>) {
        console(&format!(
            "failed to open {url} in the system browser: {error}"
        ));
    }
}

#[derive(Debug, PartialEq)]
enum Listener {
    Compatible,
    Mismatch(String),
    Unknown,
}

fn probe_existing_listener() -> Option<Listener> {
    probe_listener(([127, 0, 0, 1], RUNTIME_PORT).into())
}

fn probe_listener(address: std::net::SocketAddr) -> Option<Listener> {
    // Windows can time out on a free loopback port before it reports refusal.
    // Once connected, a read timeout is an unknown owner, never a free port.
    use std::io::ErrorKind::{ConnectionRefused, TimedOut};
    match TcpStream::connect_timeout(&address, Duration::from_millis(100)) {
        Ok(stream) => Some(read_health(stream).unwrap_or(Listener::Unknown)),
        Err(error) if matches!(error.kind(), ConnectionRefused | TimedOut) => None,
        Err(_) => Some(Listener::Unknown),
    }
}

fn read_health(mut stream: TcpStream) -> std::io::Result<Listener> {
    let timeout = Duration::from_millis(500);
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")?;
    let deadline = Instant::now() + timeout;
    let mut response = [0_u8; 4096];
    let mut used = 0;
    while used < response.len() && Instant::now() < deadline {
        stream.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
        let count = stream.read(&mut response[used..])?;
        if count == 0 {
            return Ok(classify_health(&response[..used]));
        }
        used += count;
    }
    Ok(Listener::Unknown)
}

fn classify_health(response: &[u8]) -> Listener {
    let Some((headers, body)) = std::str::from_utf8(response)
        .ok()
        .and_then(|text| text.split_once("\r\n\r\n"))
    else {
        return Listener::Unknown;
    };
    let Ok(health) = serde_json::from_str::<serde_json::Value>(body) else {
        return Listener::Unknown;
    };
    if !headers.starts_with("HTTP/1.1 200 ")
        || health["status"] != "ok"
        || !health["uptime_ms"].is_u64()
    {
        return Listener::Unknown;
    }
    match health["version"].as_str() {
        Some(env!("CARGO_PKG_VERSION")) => Listener::Compatible,
        Some(version) if !version.is_empty() && version.len() <= 128 => {
            Listener::Mismatch(version.to_owned())
        }
        _ => Listener::Unknown,
    }
}

fn conflict_script(listener: Option<Listener>) -> Option<String> {
    let actual = match listener {
        Some(Listener::Compatible) => return None,
        Some(Listener::Mismatch(version)) => Some(version),
        Some(Listener::Unknown) | None => None,
    };
    // The health body is untrusted. Serialize it as data before the page starts.
    let versions = serde_json::json!([env!("CARGO_PKG_VERSION"), actual]);
    Some(format!("window.__ARK_RUNTIME_CONFLICT__ = {versions};"))
}

/// Drain the managed runtime, then reclaim its owned process group.
pub fn shutdown(app: &AppHandle) {
    if let Some(ManagedProcess {
        child,
        exited,
        bound,
    }) = app.state::<ManagedRuntime>().take()
    {
        let result = wait_for_runtime_shutdown(
            || exited.load(Ordering::Acquire) || !bound.load(Ordering::Acquire),
            || request_runtime_shutdown(RUNTIME_ADDRESS),
            || child.kill().map_err(|error| error.to_string()),
            SHUTDOWN_TIMEOUT,
            std::thread::sleep,
        );
        if let Err(error) = result {
            console(&format!("failed to stop the managed arkd process: {error}"));
        }
    }
}

fn request_runtime_shutdown(address: &str) -> std::io::Result<()> {
    let address = address
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no address"))?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    stream.write_all(
        format!(
            "POST /v1/shutdown HTTP/1.1\r\nHost: {RUNTIME_ADDRESS}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
}

fn wait_for_runtime_shutdown(
    mut has_exited: impl FnMut() -> bool,
    request_shutdown: impl FnOnce() -> std::io::Result<()>,
    kill_owned_group: impl FnOnce() -> Result<(), String>,
    timeout: Duration,
    mut sleep: impl FnMut(Duration),
) -> Result<(), String> {
    // The leader can exit before its tool processes. Dropping CommandChild would
    // close the Windows job without terminating them, so every path must clean
    // the owned group; the shell plugin scopes this to our child, never by name.
    if has_exited() {
        return kill_owned_group();
    }
    if let Err(error) = request_shutdown() {
        console(&format!(
            "failed to request graceful arkd shutdown: {error}"
        ));
    }
    let mut waited = Duration::ZERO;
    while !has_exited() && waited < timeout {
        let delay = (timeout - waited).min(SHUTDOWN_POLL_INTERVAL);
        sleep(delay);
        waited += delay;
    }
    kill_owned_group()
}

impl ManagedRuntime {
    fn set(&self, process: ManagedProcess) {
        let mut guard = self
            .0
            .lock()
            .expect("managed runtime mutex is not poisoned");
        *guard = Some(process);
    }

    fn take(&self) -> Option<ManagedProcess> {
        self.0
            .lock()
            .expect("managed runtime mutex is not poisoned")
            .take()
    }
}

fn runtime_args(data_dir: &Path, workspace: &Path) -> [String; 7] {
    [
        "serve".to_string(),
        "--port".to_string(),
        RUNTIME_PORT.to_string(),
        "--data-dir".to_string(),
        data_dir.display().to_string(),
        "--workspace".to_string(),
        workspace.display().to_string(),
    ]
}

#[cfg(debug_assertions)]
fn runtime_command(app: &AppHandle) -> tauri::Result<tauri_plugin_shell::process::Command> {
    let root = repository_root();
    let (data_dir, workspace) = desktop_paths();
    Ok(app
        .shell()
        .command("cargo")
        .set_process_group(true)
        .kill_on_drop(false)
        .current_dir(&root)
        .args(["run", "--package", "arkd", "--"])
        .args(runtime_args(&data_dir, &workspace)))
}

#[cfg(not(debug_assertions))]
fn runtime_command(app: &AppHandle) -> tauri::Result<tauri_plugin_shell::process::Command> {
    let (data_dir, workspace) = desktop_paths();
    app.shell()
        .sidecar("arkd")
        .map(|command| {
            command
                .set_process_group(true)
                .kill_on_drop(false)
                .args(runtime_args(&data_dir, &workspace))
        })
        .map_err(|error| tauri::Error::Anyhow(anyhow::anyhow!(error)))
}

#[cfg(debug_assertions)]
fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("desktop manifest has a repository root")
        .to_path_buf()
}

fn desktop_paths() -> (PathBuf, PathBuf) {
    #[cfg(windows)]
    let candidates = ["ARK_HOME", "USERPROFILE", "HOME"];
    #[cfg(not(windows))]
    let candidates = ["ARK_HOME", "HOME", "USERPROFILE"];
    let home = candidates
        .into_iter()
        .find_map(|key| std::env::var_os(key).filter(|value| !value.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    desktop_paths_from(&home)
}

fn desktop_paths_from(home: &Path) -> (PathBuf, PathBuf) {
    let root = home.join(".arkd");
    (root.join("data"), root.join("workspace"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn runtime_arguments_isolate_the_desktop_port_and_data_directory() {
        assert_eq!(
            runtime_args(Path::new("D:/runtime"), Path::new("D:/work")),
            [
                "serve".to_string(),
                "--port".to_string(),
                "18791".to_string(),
                "--data-dir".to_string(),
                "D:/runtime".to_string(),
                "--workspace".to_string(),
                "D:/work".to_string(),
            ]
        );
    }

    #[test]
    fn debug_and_release_paths_share_the_arkd_home_layout() {
        assert_eq!(
            desktop_paths_from(Path::new("/home/user")),
            (
                PathBuf::from("/home/user/.arkd/data"),
                PathBuf::from("/home/user/.arkd/workspace")
            )
        );
    }

    #[test]
    fn unused_loopback_port_allows_sidecar_startup() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        assert_eq!(probe_listener(address), None);
    }

    #[test]
    fn does_not_reuse_an_older_runtime() {
        let old = classify_health(
            b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"ok\",\"version\":\"0.2.0\",\"uptime_ms\":1}",
        );
        assert_eq!(old, Listener::Mismatch("0.2.0".into()));
        assert!(conflict_script(Some(old)).unwrap().contains("0.2.0"));
        assert!(conflict_script(Some(Listener::Compatible)).is_none());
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
            let body = serde_json::json!({"status":"ok","version":env!("CARGO_PKG_VERSION"),"uptime_ms":1});
            write!(stream, "{body}").unwrap();
        });
        assert_eq!(
            read_health(TcpStream::connect(address).unwrap()).unwrap(),
            Listener::Compatible
        );
        server.join().unwrap();
    }

    #[test]
    fn runtime_health_probe_rejects_the_legacy_live_shape() {
        assert_eq!(
            classify_health(b"HTTP/1.1 200 OK\r\n\r\n{\"ok\":true,\"status\":\"live\"}"),
            Listener::Unknown
        );
        assert_eq!(
            classify_health(b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"ok\",\"version\":"),
            Listener::Unknown
        );
        assert!(conflict_script(Some(Listener::Unknown)).is_some());
    }

    #[test]
    fn unavailable_runtime_cannot_enable_the_workspace() {
        assert!(conflict_script(None).is_some());
    }

    #[test]
    fn readiness_retries_an_incomplete_startup_probe() {
        let mut responses = [Listener::Unknown, Listener::Compatible].into_iter();
        let status = tauri::async_runtime::block_on(wait_until_ready(
            || responses.next(),
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(2),
        ));
        assert_eq!(status, Some(Listener::Compatible));
    }

    #[test]
    fn bind_race_preserves_version_conflict_even_when_the_child_exits() {
        let ready = tauri::async_runtime::block_on(wait_until_ready(
            || Some(Listener::Mismatch("0.2.0".into())),
            Arc::new(AtomicBool::new(true)),
            Duration::ZERO,
        ));
        assert_eq!(ready, Some(Listener::Mismatch("0.2.0".into())));
    }

    #[test]
    fn readiness_wait_succeeds_as_soon_as_the_probe_reports_arkd() {
        let probes = Arc::new(AtomicUsizeProbe::default());
        let counter = probes.clone();
        let ready = tauri::async_runtime::block_on(wait_until_ready(
            move || {
                counter.bump();
                Some(Listener::Compatible)
            },
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
        ));
        assert_eq!(ready, Some(Listener::Compatible));
        assert_eq!(probes.count(), 1);
    }

    #[test]
    fn readiness_wait_gives_up_immediately_when_the_runtime_process_exits() {
        let probes = Arc::new(AtomicUsizeProbe::default());
        let counter = probes.clone();
        let ready = tauri::async_runtime::block_on(wait_until_ready(
            move || {
                counter.bump();
                None
            },
            Arc::new(AtomicBool::new(true)),
            Duration::from_secs(600),
        ));
        assert!(ready.is_none());
        // Must not have burned the (long) timeout against a dead process.
        assert_eq!(probes.count(), 1);
    }

    #[test]
    fn readiness_wait_keeps_polling_until_the_timeout_elapses() {
        let probes = Arc::new(AtomicUsizeProbe::default());
        let counter = probes.clone();
        let ready = tauri::async_runtime::block_on(wait_until_ready(
            move || {
                counter.bump();
                None
            },
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(600),
        ));
        assert!(ready.is_none());
        assert!(
            probes.count() >= 2,
            "the probe must be retried, not fired once"
        );
    }

    #[test]
    fn navigation_guard_accepts_only_the_app_origins() {
        let dev = tauri::Url::parse("http://127.0.0.1:5273").expect("dev origin parses");
        let guarded = |raw: &str| is_internal_url(&tauri::Url::parse(raw).unwrap(), Some(&dev));

        for allowed in [
            "http://127.0.0.1:5273/",
            "http://127.0.0.1:5273/index.html?thread=1",
            "tauri://localhost/",
            "http://tauri.localhost/",
            "https://tauri.localhost/assets/index.js",
        ] {
            assert!(guarded(allowed), "{allowed} must load in place");
        }
        for refused in [
            "https://accounts.google.com/signin",
            "http://127.0.0.1:18791/v1/threads",
            "http://127.0.0.1:5274/",
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(!guarded(refused), "{refused} must leave the window");
        }
    }

    #[test]
    fn release_window_refuses_the_dev_origin_when_no_dev_url_is_configured() {
        let url = |raw: &str| tauri::Url::parse(raw).unwrap();
        assert!(is_internal_url(&url("tauri://localhost/"), None));
        assert!(!is_internal_url(&url("http://127.0.0.1:5273/"), None));
    }

    #[test]
    fn shutdown_request_posts_to_the_loopback_shutdown_endpoint() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("test listener binds");
        let address = listener.local_addr().expect("test listener has an address");

        request_runtime_shutdown(&address.to_string()).expect("shutdown request is sent");

        let (mut stream, _) = listener.accept().expect("shutdown request is received");
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("read timeout is set");
        let mut reader = std::io::BufReader::new(&mut stream);
        let mut request = String::new();
        loop {
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .expect("request line is readable");
            if line == "\r\n" {
                break;
            }
            request.push_str(&line);
        }
        assert!(request.starts_with("POST /v1/shutdown HTTP/1.1\r\n"));
        assert!(request.contains("Host: 127.0.0.1:18791\r\n"));
        assert!(request.contains("Content-Length: 0\r\n"));
    }

    #[test]
    fn shutdown_cleans_the_owned_group_when_the_child_already_exited() {
        let requests = Arc::new(AtomicUsize::new(0));
        let kills = Arc::new(AtomicUsize::new(0));
        let request_count = requests.clone();
        let kill_count = kills.clone();
        let result = wait_for_runtime_shutdown(
            || true,
            || {
                request_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            || {
                kill_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            Duration::from_secs(12),
            |_| panic!("an exited child must not be waited on"),
        );

        assert!(result.is_ok());
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            kills.load(Ordering::SeqCst),
            1,
            "the exited leader may still have descendants in its owned group"
        );
    }

    #[test]
    fn shutdown_terminates_the_owned_group_only_after_the_graceful_timeout_expires() {
        let requests = Arc::new(AtomicUsize::new(0));
        let kills = Arc::new(AtomicUsize::new(0));
        let slept = Arc::new(Mutex::new(Duration::ZERO));
        let request_count = requests.clone();
        let kill_count = kills.clone();
        let slept_before_kill = slept.clone();
        let timeout = Duration::from_millis(250);
        let result = wait_for_runtime_shutdown(
            || false,
            || {
                request_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            || {
                assert_eq!(*slept_before_kill.lock().unwrap(), timeout);
                kill_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            timeout,
            |delay| *slept.lock().unwrap() += delay,
        );

        assert!(result.is_ok());
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(kills.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn shutdown_cleans_the_owned_group_without_waiting_for_timeout_after_child_exit() {
        let requests = Arc::new(AtomicUsize::new(0));
        let kills = Arc::new(AtomicUsize::new(0));
        let polls = Arc::new(AtomicUsize::new(0));
        let slept = Arc::new(Mutex::new(Duration::ZERO));
        let request_count = requests.clone();
        let kill_count = kills.clone();
        let poll_count = polls.clone();
        let timeout = Duration::from_secs(12);
        let result = wait_for_runtime_shutdown(
            || {
                let count = poll_count.fetch_add(1, Ordering::SeqCst);
                count >= 2
            },
            || {
                request_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            || {
                kill_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            timeout,
            |delay| *slept.lock().unwrap() += delay,
        );

        assert!(result.is_ok());
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(kills.load(Ordering::SeqCst), 1);
        assert!(*slept.lock().unwrap() < timeout);
    }

    /// Tiny shared counter so the injected probe can report how often it ran.
    #[derive(Default)]
    struct AtomicUsizeProbe(AtomicUsize);
    impl AtomicUsizeProbe {
        fn bump(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn count(&self) -> usize {
            self.0.load(Ordering::Relaxed)
        }
    }
    impl Clone for AtomicUsizeProbe {
        fn clone(&self) -> Self {
            Self(AtomicUsize::new(self.0.load(Ordering::Relaxed)))
        }
    }
}
