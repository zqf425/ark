//! Run only the command the user entered in trusted host chrome.
//! Keep draining pipes after the capture budget to avoid blocking the child.
use super::*;
use std::process::{Command, Stdio};
use tokio::io::{AsyncRead, AsyncReadExt};

async fn tail(mut pipe: impl AsyncRead + Unpin) -> Result<String> {
    let mut buffer = [0; 8192];
    let mut saved = Vec::new();
    loop {
        let n = pipe.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        saved.extend_from_slice(&buffer[..n]);
        if saved.len() > 16384 {
            saved.drain(..saved.len() - 16384);
        }
    }
    Ok(String::from_utf8_lossy(&saved).into_owned())
}

pub(super) async fn test(run: &Run) -> Result<(bool, String)> {
    files::compare(&run.root(), &run.expected)?;
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd.exe");
        c.args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{}\"", run.detail.test_command))
            .creation_flags(0x08000000);
        c
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(&run.detail.test_command);
        c
    };
    command
        .env_clear()
        .envs(ark_common::process::default_shell_env())
        .current_dir(&run.detail.workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    ark_common::isolate(&mut command);
    let mut child = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .spawn()?;
    let mut tree = ark_common::ProcessTree::adopt(child.id());
    let out = child
        .stdout
        .take()
        .ok_or_else(|| ArkError::internal("test stdout unavailable"))?;
    let err = child
        .stderr
        .take()
        .ok_or_else(|| ArkError::internal("test stderr unavailable"))?;
    let wait = async {
        let result = child.wait().await;
        tree.disarm();
        result
    };
    let (status, out, err) = tokio::join!(wait, tail(out), tail(err));
    let status = status?;
    let report = format!(
        "$ {}\n{}\n\n{}\n{}",
        run.detail.test_command, status, out?, err?
    );
    Ok((status.success(), report))
}
