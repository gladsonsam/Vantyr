//! Launching the user-session companion and the SYSTEM capture worker into
//! the active console session.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tracing::{debug, info, warn};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID, WAIT_OBJECT_0};
use windows::Win32::Security::{
    AdjustTokenPrivileges, DuplicateTokenEx, LookupPrivilegeValueW, SecurityImpersonation,
    SetTokenInformation, TokenPrimary, TokenSessionId, SE_PRIVILEGE_ENABLED, TOKEN_ACCESS_MASK,
    TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_PRIVILEGES, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DUPLICATE, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcessToken,
    TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};

use super::{program_data_path, to_wide_z};

/// A process this service launched. Dropping it only forgets the process.
struct Child {
    process: HANDLE,
    launched: Instant,
}

// The handle is owned here and only used through thread-safe Win32 calls.
unsafe impl Send for Child {}

impl Child {
    /// The exit code, once the process has ended.
    fn exit_code(&self) -> Option<u32> {
        if unsafe { WaitForSingleObject(self.process, 0) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0;
        unsafe { GetExitCodeProcess(self.process, &raw mut code) }.ok()?;
        Some(code)
    }

    fn kill(&self) {
        let _ = unsafe { TerminateProcess(self.process, 0) };
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.process) };
    }
}

/// Pause between launch attempts, so a process that dies at once (or a session
/// with nobody signed in) is retried without spinning.
const RELAUNCH_PAUSE: Duration = Duration::from_secs(3);
/// The same just after a sign-in, sign-out or switch of user, when the first attempts often
/// come before Windows has the new session ready and somebody may be watching.
const SETTLING_PAUSE: Duration = Duration::from_millis(400);
/// How long after such a change the short pause applies.
const SETTLING: Duration = Duration::from_secs(10);

/// The processes this service keeps running in the console session.
#[derive(Default)]
pub(super) struct ConsoleSessionProcesses {
    /// Needs a signed-in user. One per session: with fast user switching the
    /// previous user stays signed in and keeps theirs.
    companions: HashMap<u32, Child>,
    /// Runs as SYSTEM and needs no user, so it is there at the lock and sign-in
    /// screens. Only one, in the active session.
    worker: Option<(u32, Child)>,
    companion_retry: Option<Instant>,
    worker_retry: Option<Instant>,
    changed: Option<Instant>,
}

impl ConsoleSessionProcesses {
    /// Another session may be on screen, or a user signed in: start what it needs now
    /// rather than after the pause that follows a failed attempt.
    pub(super) fn session_changed(&mut self) {
        self.companion_retry = None;
        self.worker_retry = None;
        self.changed = Some(Instant::now());
        self.ensure_running();
    }

    /// When to call [`Self::ensure_running`] again.
    pub(super) fn next_check(&self) -> Duration {
        self.pause().min(Duration::from_secs(1))
    }

    fn pause(&self) -> Duration {
        if self.changed.is_some_and(|at| at.elapsed() < SETTLING) {
            SETTLING_PAUSE
        } else {
            RELAUNCH_PAUSE
        }
    }

    /// Keep the user companion and the SYSTEM capture worker running in the
    /// active console session. Called at least every second.
    pub(super) fn ensure_running(&mut self) {
        let active = unsafe { WTSGetActiveConsoleSessionId() };
        // The worker must never outlive its session being on screen: two of them
        // would answer the same remote-control commands.
        if let Some((_, worker)) = self.worker.take_if(|(session, _)| *session != active) {
            worker.kill();
        }
        if active == u32::MAX {
            return; // No console session attached (transitioning).
        }
        self.ensure_companion(active);
        self.ensure_worker(active);
    }

    fn ensure_companion(&mut self, session: u32) {
        // Exit code 0 is deliberate (quit from the tray, or another copy already
        // runs); anything else is a crash and gets replaced.
        let mut ended = false;
        self.companions.retain(|&id, child| {
            let crashed = child.exit_code().is_some_and(|code| code != 0);
            if crashed {
                warn!("Agent in session {id} ended unexpectedly.");
                ended |= id == session;
            }
            !crashed && (id == session || child.exit_code().is_none())
        });
        if ended {
            // Windows also ends it when the user signs out. A new one would then only
            // hold that up, so wait until the session is gone.
            self.companion_retry = Some(Instant::now() + RELAUNCH_PAUSE);
        }
        let pause = self.pause();
        if self.companions.contains_key(&session) || !due(&mut self.companion_retry, pause) {
            return;
        }
        match launch_user_agent_in_session(session) {
            Ok(child) => {
                self.companions.insert(session, child);
                info!("Launched agent process in user session {session}.");
            }
            // Normal while nobody is signed in.
            Err(e) => debug!("No agent in session {session} yet: {e:#}"),
        }
    }

    fn ensure_worker(&mut self, session: u32) {
        if let Some((_, worker)) = &self.worker {
            let Some(code) = worker.exit_code() else {
                return;
            };
            warn!(
                "Capture worker ended with code {code} after {:?}; relaunching.",
                worker.launched.elapsed()
            );
            self.worker = None;
        }
        let pause = self.pause();
        if !due(&mut self.worker_retry, pause) {
            return;
        }
        match launch_capture_worker_in_session(session) {
            Ok(child) => {
                self.worker = Some((session, child));
                info!("Launched SYSTEM capture worker in session {session}.");
            }
            Err(e) => warn!("Failed launching capture worker in session {session}: {e:#}"),
        }
    }
}

/// Whether the next attempt may run now; if so, starts the pause before the one after it.
fn due(retry: &mut Option<Instant>, pause: Duration) -> bool {
    let now = Instant::now();
    if retry.is_some_and(|at| now < at) {
        return false;
    }
    *retry = Some(now + pause);
    true
}

/// Stop the user-session agents best-effort when the service stops (waits for
/// `taskkill`).
pub(super) fn stop_user_agents() {
    use std::os::windows::process::CommandExt;

    let _ = std::process::Command::new("taskkill")
        .creation_flags(CREATE_NO_WINDOW.0)
        .args(["/F", "/IM", "Vantyr Agent.exe"])
        .status();
    let _ = std::process::Command::new("taskkill")
        .creation_flags(CREATE_NO_WINDOW.0)
        .args(["/F", "/IM", "vantyr-agent.exe"])
        .status();
}

/// Start this executable with `args` in the session and with the rights of
/// `token`, on the normal desktop.
fn launch_with_token(token: HANDLE, args: &str, flags: PROCESS_CREATION_FLAGS) -> Result<Child> {
    let exe = std::env::current_exe().context("Cannot resolve current executable path")?;
    let mut cmdline = to_wide_z(&format!("\"{}\" {args}", exe.display()));
    let desktop = to_wide_z("winsta0\\default");
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop.as_ptr().cast_mut()),
        ..Default::default()
    };

    // The target user's own environment (LOCALAPPDATA for WebView2 and so on);
    // without it the process would inherit LocalSystem's.
    let mut env_block: *mut core::ffi::c_void = std::ptr::null_mut();
    unsafe { CreateEnvironmentBlock(&raw mut env_block, Some(token), false) }
        .ok()
        .context("CreateEnvironmentBlock failed")?;
    let mut info = PROCESS_INFORMATION::default();
    let created = unsafe {
        CreateProcessAsUserW(
            Some(token),
            PCWSTR::null(),
            Some(PWSTR(cmdline.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT | flags,
            Some(env_block),
            PCWSTR::null(),
            &raw const startup,
            &raw mut info,
        )
    };
    let _ = unsafe { DestroyEnvironmentBlock(env_block) };
    created.ok().context("CreateProcessAsUserW failed")?;

    let _ = unsafe { CloseHandle(info.hThread) };
    Ok(Child {
        process: info.hProcess,
        launched: Instant::now(),
    })
}

/// Closes a token handle when the launch is done with it.
struct Token(HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Token {
    fn duplicate_primary(&self) -> Result<Self> {
        let access: TOKEN_ACCESS_MASK = TOKEN_ASSIGN_PRIMARY
            | TOKEN_DUPLICATE
            | TOKEN_QUERY
            | TOKEN_ADJUST_DEFAULT
            | TOKEN_ADJUST_SESSIONID
            | TOKEN_ADJUST_PRIVILEGES;
        let mut primary = HANDLE::default();
        unsafe {
            DuplicateTokenEx(
                self.0,
                access,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &raw mut primary,
            )
        }
        .ok()
        .context("DuplicateTokenEx failed")?;
        Ok(Self(primary))
    }
}

/// Launch the companion as the user signed in to `session_id`.
fn launch_user_agent_in_session(session_id: u32) -> Result<Child> {
    let mut user = HANDLE::default();
    unsafe { WTSQueryUserToken(session_id, &raw mut user) }
        .ok()
        .context("WTSQueryUserToken failed")?;
    let token = Token(user).duplicate_primary()?;
    // A stable log location, so failures of a service-started agent are visible.
    let log = program_data_path("user-agent.log");
    launch_with_token(
        token.0,
        &format!("--service-managed --log-file \"{}\"", log.display()),
        PROCESS_CREATION_FLAGS(0),
    )
}

/// Launch the SYSTEM capture worker into the console session `session_id`.
///
/// Unlike [`launch_user_agent_in_session`], this needs no signed-in user: it
/// duplicates the service's own LocalSystem token and retargets it at the
/// session (`SetTokenInformation`/`TokenSessionId`, which requires
/// `SeTcbPrivilege`), so the worker is present from the sign-in/lock screen
/// onward. The worker attaches its own threads to the live input desktop.
fn launch_capture_worker_in_session(session_id: u32) -> Result<Child> {
    let mut own = HANDLE::default();
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ASSIGN_PRIMARY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID,
            &raw mut own,
        )
    }
    .ok()
    .context("OpenProcessToken(service) failed")?;
    let token = Token(own).duplicate_primary()?;
    unsafe {
        SetTokenInformation(
            token.0,
            TokenSessionId,
            (&raw const session_id).cast::<core::ffi::c_void>(),
            std::mem::size_of::<u32>() as u32,
        )
    }
    .context("SetTokenInformation(TokenSessionId) failed")?;
    let log = program_data_path("capture-worker.log");
    launch_with_token(
        token.0,
        &format!("--capture-worker --no-ui --log-file \"{}\"", log.display()),
        CREATE_NO_WINDOW,
    )
}

pub(super) fn enable_privileges(names: &[&str]) -> Result<()> {
    let mut token = HANDLE::default();
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &raw mut token,
        )
    }
    .ok()
    .context("OpenProcessToken failed")?;

    for &name in names {
        let mut luid = LUID::default();
        let name_w = to_wide_z(name);
        unsafe { LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(name_w.as_ptr()), &raw mut luid) }
            .ok()
            .with_context(|| format!("LookupPrivilegeValueW failed for {name}"))?;

        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [windows::Win32::Security::LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };

        unsafe { AdjustTokenPrivileges(token, false, Some(&raw const tp), 0, None, None) }
            .ok()
            .with_context(|| format!("AdjustTokenPrivileges failed for {name}"))?;
    }

    let _ = unsafe { CloseHandle(token) };
    Ok(())
}
