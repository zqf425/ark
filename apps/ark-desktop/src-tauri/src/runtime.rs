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
const RUNTIME_ADDRESS: &str = "127.0.0.1:18791";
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
}

/// Start the local runtime unless a verified `arkd` listener already owns its port.
///
/// A listener with a different health response is rejected rather than reused
/// or killed. That prevents a desktop window from talking to an unrelated local
/// service and preserves the single-writer invariant for its data directory.
pub fn launch(app: &AppHandle) -> tauri::Result<()> {
    match probe_existing_listener() {
        // A verified arkd already owns the port: the page can load right away.
        Some(true) => return create_main_window(app),
        Some(false) => {
            return Err(tauri::Error::Anyhow(anyhow::anyhow!(
                "desktop runtime port {RUNTIME_ADDRESS} is occupied by a non-arkd service"
            )))
        }
        // Port is free: spawn the runtime and gate the window on readiness.
        None => {}
    }

    let command = runtime_command(app)?;
    let (mut events, child) = command
        .spawn()
        .map_err(|error| tauri::Error::Anyhow(anyhow::anyhow!(error)))?;
    // The runtime's exit is observable outside the logging task: the readiness
    // watcher aborts as soon as the child dies instead of burning its whole
    // timeout against a process that will never bind.
    let exited = Arc::new(AtomicBool::new(false));
    app.state::<ManagedRuntime>().set(ManagedProcess {
        child,
        exited: exited.clone(),
    });

    tauri::async_runtime::spawn({
        let exited = exited.clone();
        async move {
            while let Some(event) = events.recv().await {
                match event {
                    CommandEvent::Stdout(line) => {
                        console(&format!("arkd: {}", String::from_utf8_lossy(&line)))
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
    let ready = wait_until_ready(probe_existing_listener, exited.clone(), timeout).await;
    if !ready {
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
    if let Err(error) = create_main_window(&app) {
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

/// Poll the health probe until it reports a verified arkd, the process exits,
/// or the timeout elapses. Returns whether the runtime became ready.
async fn wait_until_ready<F>(mut probe: F, exited: Arc<AtomicBool>, timeout: Duration) -> bool
where
    F: FnMut() -> Option<bool>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if probe() == Some(true) {
            return true;
        }
        if exited.load(Ordering::Relaxed) {
            return false;
        }
        if Instant::now() >= deadline {
            return false;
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
fn create_main_window(app: &AppHandle) -> tauri::Result<()> {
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
    let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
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

/// `None` means the port is currently free; `Some(false)` is an unknown service.
fn probe_existing_listener() -> Option<bool> {
    let address = match RUNTIME_ADDRESS.to_socket_addrs() {
        Ok(mut addrs) => addrs.next()?,
        Err(_) => return None,
    };
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(100)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(250)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_millis(250)))
        .ok()?;
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .ok()?;

    let mut response = [0_u8; 2_048];
    let count = stream.read(&mut response).ok()?;
    Some(is_arkd_health_response(
        std::str::from_utf8(&response[..count]).unwrap_or_default(),
    ))
}

fn is_arkd_health_response(response: &str) -> bool {
    response.starts_with("HTTP/1.1 200")
        && response.contains("\"status\":\"ok\"")
        && response.contains("\"version\":")
}

/// Drain the managed runtime, then reclaim its owned process group.
pub fn shutdown(app: &AppHandle) {
    if let Some(ManagedProcess { child, exited }) = app.state::<ManagedRuntime>().take() {
        let result = wait_for_runtime_shutdown(
            || exited.load(Ordering::Acquire),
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
    fn runtime_health_probe_rejects_the_legacy_live_shape() {
        assert!(is_arkd_health_response(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"status\":\"ok\",\"version\":\"0.1.0\",\"uptime_ms\":1}"
        ));
        assert!(!is_arkd_health_response(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"ok\":true,\"status\":\"live\"}"
        ));
    }

    #[test]
    fn readiness_wait_succeeds_as_soon_as_the_probe_reports_arkd() {
        let probes = Arc::new(AtomicUsizeProbe::default());
        let counter = probes.clone();
        let ready = tauri::async_runtime::block_on(wait_until_ready(
            move || {
                counter.bump();
                Some(true)
            },
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
        ));
        assert!(ready);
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
        assert!(!ready);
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
        assert!(!ready);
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
