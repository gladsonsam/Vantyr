//! Run scripts from server commands (high privilege — gated on server): `PowerShell`
//! or cmd.exe on Windows, sh or bash on Linux.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use super::imp;

const MAX_IO_BYTES: usize = 64 * 1024;

pub(super) fn truncate_output(bytes: &[u8]) -> String {
    if bytes.len() > MAX_IO_BYTES {
        let s = String::from_utf8_lossy(&bytes[..MAX_IO_BYTES]);
        format!("{s}\n… (truncated)")
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

pub(super) fn protect_child_on_timeout(cmd: &mut Command) {
    cmd.kill_on_drop(true);
    imp::contain(cmd);
}

pub(super) async fn managed_output(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    let pid = child
        .id()
        .ok_or_else(|| std::io::Error::other("missing child pid"))?;
    let _tree = crate::platform::process_tree::ProcessTree::attach(pid)?;
    imp::resume(pid)?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (status, stdout, stderr) =
        tokio::try_join!(child.wait(), read_start(stdout), read_start(stderr))?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// The part of a script's output that is reported. The rest is read and dropped, so a
/// chatty script neither fills this process's memory nor blocks on a full pipe.
async fn read_start(pipe: Option<impl AsyncRead + Unpin>) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    if let Some(mut pipe) = pipe {
        // One byte more than is shown tells `truncate_output` that something is missing.
        (&mut pipe)
            .take(MAX_IO_BYTES as u64 + 1)
            .read_to_end(&mut kept)
            .await?;
        tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
    }
    Ok(kept)
}

pub struct RunOutcome {
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub error: Option<String>,
}

pub async fn run(shell: &str, script: &str, timeout_secs: u64) -> RunOutcome {
    let timeout_dur = Duration::from_secs(timeout_secs.max(1));
    imp::run_shell(shell, script, timeout_dur).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn long_output_is_cut_but_read_to_the_end() {
        let long = vec![b'a'; 3 * MAX_IO_BYTES];
        let mut pipe = long.as_slice();
        let kept = read_start(Some(&mut pipe)).await.unwrap();
        assert!(pipe.is_empty());
        assert_eq!(kept.len(), MAX_IO_BYTES + 1);
        assert_eq!(truncate_output(&kept), truncate_output(&long));

        let short = read_start(Some(&b"done"[..])).await.unwrap();
        assert_eq!(truncate_output(&short), "done");
        assert!(read_start(None::<&[u8]>).await.unwrap().is_empty());
    }
}
