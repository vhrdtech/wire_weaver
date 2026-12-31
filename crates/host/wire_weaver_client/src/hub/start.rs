//! Finding the hub, starting it when none runs (CLT-39).
//!
//! One hub per user holds `hub.lock` for its whole life ([hub_running]). A client that wants the hub and finds none
//! takes `hub.start.lock`, checks again (another client may have started one meanwhile), removes a socket file left
//! behind by a hub that is gone, starts the newest hub executable it can find ([candidates]) detached from itself,
//! and waits until the hub answers a preamble on its socket. Two clients starting at once end up with one hub: the
//! second waits on the start lock and finds the first one's hub.

use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use semver::Version;
use tracing::{debug, info};
use ww_byte_stream::Target;
use ww_local_socket::files::{HUB_LOCK, HUB_LOG, HUB_SOCKET, HUB_START_LOCK};

use super::{EXE_ENV, HANDOVER_ENV, SERVE_ENV, VERSION_ARG};

/// How long a started hub has to answer on its socket: a hang detector, not the happy-path speed (an early exit of
/// the child is caught at once, whatever this is; a loaded PC can still take real wall-clock time to spawn a
/// process, init its runtime and bind the socket, so this stays generous rather than racing that).
const READY_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a candidate executable has to print its hub version.
const VERSION_TIMEOUT: Duration = Duration::from_secs(2);
/// Waiting for another client that is starting a hub: its start plus its readiness wait ([READY_TIMEOUT]), with
/// margin for spawning the process itself.
const START_LOCK_TIMEOUT: Duration = Duration::from_secs(20);
/// One readiness probe: connect, preamble, answer.
const PROBE_TIMEOUT: Duration = Duration::from_millis(300);
const POLL: Duration = Duration::from_millis(20);

/// A program able to serve as the hub, from [register_self_hosting] / [register_self_hosting_with].
struct SelfHost {
    version: String,
    /// `None`: [std::env::current_exe], run with no arguments (a Rust program re-execs itself).
    exe: Option<PathBuf>,
    /// Given before [VERSION_ARG] / [SERVE_ENV]'s invocation, e.g. `["-m", "wire_weaver.hub"]` for Python.
    args: Vec<String>,
}

/// The program able to serve as the hub, when it registered itself.
static SELF_HOSTING: OnceLock<SelfHost> = OnceLock::new();

/// Says that this executable serves as the hub when started with [SERVE_ENV] set, with hub version `version`.
/// `ww_hub::main_if_hub()` calls it; a client then starts the hub from the app itself when it has no newer one.
pub fn register_self_hosting(version: &str) {
    let _ = SELF_HOSTING.set(SelfHost {
        version: version.to_string(),
        exe: None,
        args: vec![],
    });
}

/// Same as [register_self_hosting], naming the executable and the arguments to start it with (before [VERSION_ARG]
/// / [SERVE_ENV]'s invocation): `wire_weaver_py` registers `sys.executable`, `["-m", "wire_weaver.hub"]`, since a
/// Python interpreter run with no arguments doesn't serve the hub.
pub fn register_self_hosting_with(version: &str, exe: PathBuf, args: Vec<String>) {
    let _ = SELF_HOSTING.set(SelfHost {
        version: version.to_string(),
        exe: Some(exe),
        args,
    });
}

/// The sockets of the hubs this process serves, see [serving].
// spirit-level: allow(T0004) which hubs a process serves is a fact of the process, asked for by every connect in it
static SERVING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// This process serves the hub on a socket, until it is dropped: see [serving].
#[derive(Debug)]
pub struct Serving(PathBuf);

/// Says that this process serves the hub on `socket` until the answer is dropped. Its own connections in
/// [HubMode::Auto](super::HubMode::Auto) then go through that hub, as every other program's do: opened directly, a
/// device would be taken from the hub's clients. `ww_hub` calls it.
///
/// # Panics
///
/// Never: nothing panics while it holds the list's lock.
pub fn serving(socket: &Path) -> Serving {
    let mut serving = SERVING.lock().expect("nothing panics holding it");
    serving.push(socket.to_owned());
    Serving(socket.to_owned())
}

impl Drop for Serving {
    fn drop(&mut self) {
        // also while unwinding: a poisoned lock must not abort the process
        let mut serving = SERVING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = serving.iter().position(|socket| *socket == self.0) {
            serving.swap_remove(at);
        }
    }
}

/// The socket of the user's hub, when this process serves it.
pub(crate) fn served_here() -> Option<PathBuf> {
    let socket = ww_local_socket::runtime_dir().ok()?.join(HUB_SOCKET);
    let serving = SERVING.lock().expect("nothing panics holding it");
    serving.contains(&socket).then_some(socket)
}

/// Why no hub is there to use.
#[derive(Debug)]
pub enum HubUnavailable {
    /// None runs, and none was to be started
    NotRunning,
    /// No hub executable found
    NoExecutable,
    /// The hub was started (or runs) but didn't answer on its socket in time
    NotReady {
        socket: PathBuf,
    },
    /// Starting it failed
    StartFailed {
        exe: PathBuf,
        why: String,
    },
    Io(io::Error),
}

impl fmt::Display for HubUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HubUnavailable::NotRunning => write!(f, "no ww hub runs"),
            HubUnavailable::NoExecutable => write!(
                f,
                "no ww hub executable found: install `ww` (cargo install --locked --git \
                 https://github.com/vhrdtech/ww_tools ww), set {EXE_ENV}, or call ww_hub::main_if_hub() first in main"
            ),
            HubUnavailable::NotReady { socket } => write!(
                f,
                "the ww hub doesn't answer on {} within {READY_TIMEOUT:?}",
                socket.display()
            ),
            HubUnavailable::StartFailed { exe, why } => {
                write!(f, "starting the ww hub ({}) failed: {why}", exe.display())
            }
            HubUnavailable::Io(e) => write!(f, "ww hub: {e}"),
        }
    }
}

impl std::error::Error for HubUnavailable {}

impl From<io::Error> for HubUnavailable {
    fn from(e: io::Error) -> Self {
        HubUnavailable::Io(e)
    }
}

/// Whether a hub runs for this user: someone holds `hub.lock`. Nothing is connected to.
pub fn hub_running() -> bool {
    ww_local_socket::runtime_dir().is_ok_and(|dir| lock_held(&dir.join(HUB_LOCK)))
}

fn lock_held(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => false,
    }
}

/// The socket of the user's hub once it answers there. With `start`, a hub is started when none runs; without, an
/// absent hub is [HubUnavailable::NotRunning].
pub async fn ensure_running(start: bool) -> Result<PathBuf, HubUnavailable> {
    // this process is the hub: it neither waits for itself while it exits nor replaces itself
    if let Some(socket) = served_here() {
        return Ok(socket);
    }
    let dir = ww_local_socket::runtime_dir()?;
    let socket = dir.join(HUB_SOCKET);
    if lock_held(&dir.join(HUB_LOCK)) {
        // it may have just taken the lock and not listen yet
        let is_gone = || hub_is_gone(&dir);
        if let Some(running) = wait_running(&socket, is_gone).await? {
            if start {
                _ = replace_older(&dir, &socket, &running).await;
            }
            return Ok(socket);
        }
        debug!("ww hub: the running one is gone");
    }
    if !start {
        return Err(HubUnavailable::NotRunning);
    }
    let _start_lock = start_lock(&dir).await?;
    if lock_held(&dir.join(HUB_LOCK)) {
        debug!("ww hub: started by another program meanwhile");
        // the start lock is held here, so nobody else starts one
        let is_gone = || !lock_held(&dir.join(HUB_LOCK));
        if wait_running(&socket, is_gone).await?.is_some() {
            return Ok(socket);
        }
    }
    // nobody holds hub.lock: a socket file there is left over from a hub that is gone
    #[cfg(unix)]
    match std::fs::remove_file(&socket) {
        Ok(()) => debug!("ww hub: removed stale {}", socket.display()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let candidate = tokio::task::spawn_blocking(candidates)
        .await
        .map_err(|e| HubUnavailable::Io(io::Error::other(e)))?
        .into_iter()
        .next()
        .ok_or(HubUnavailable::NoExecutable)?;
    let mut child = spawn(&dir, &candidate, false)?;
    info!(
        "ww hub {} started from {} ({}), pid {}",
        candidate.version,
        candidate.exe.display(),
        candidate.source,
        child.id()
    );
    let ready = wait_started(&dir, &socket, &mut child, &candidate.exe).await;
    // the hub outlives us or exits when idle: someone has to reap it
    std::thread::spawn(move || child.wait());
    ready.map(|_| socket)
}

/// Replaces a running hub that is older than this program's own (SRV-30), starting none: what `ww hub replace` does,
/// for [ensure_running] does it only when a program connects to a device. The old and new versions when it did.
pub async fn replace_running_older() -> Option<(String, String)> {
    if !hub_running() {
        return None;
    }
    let dir = ww_local_socket::runtime_dir().ok()?;
    let socket = dir.join(HUB_SOCKET);
    let running = probe(&socket).await?;
    replace_older(&dir, &socket, &running).await
}

/// Replaces the running hub of version `running` with this program's own when that is strictly newer (SRV-30): the
/// new one takes over (`Hub::handover`) and the clients of the old one reconnect to it (CLT-40). Only this program's
/// own hub is considered (registered by `ww_hub::main_if_hub()`): it costs no process to find out, so every connect
/// can check. A failure leaves the running hub in place and is logged.
async fn replace_older(dir: &Path, socket: &Path, running: &str) -> Option<(String, String)> {
    let sh = SELF_HOSTING.get()?;
    let ours = sh.version.as_str();
    if !newer(ours, running) {
        return None;
    }
    let exe = sh.exe.clone().or_else(|| std::env::current_exe().ok())?;
    // as for a start: one program at a time, and no client starts a hub in the gap
    let _start_lock = match start_lock(dir).await {
        Ok(lock) => lock,
        Err(e) => {
            debug!("ww hub: not replacing {running}: {e}");
            return None;
        }
    };
    // another program may have replaced it meanwhile
    match probe(socket).await {
        Some(v) if newer(ours, &v) => {}
        _ => return None,
    }
    info!("ww hub {running} is older than this program's {ours}: replacing it");
    let candidate = Candidate {
        exe,
        args: sh.args.clone(),
        version: Version::parse(ours).unwrap_or(Version::new(0, 0, 0)),
        source: "this program",
    };
    let mut child = match spawn(dir, &candidate, true) {
        Ok(child) => child,
        Err(e) => {
            info!("ww hub: replacing {running} failed: {e}");
            return None;
        }
    };
    let deadline = Instant::now() + START_LOCK_TIMEOUT;
    let mut took_over = None;
    loop {
        if probe(socket).await.as_deref() == Some(ours) {
            info!("ww hub {ours} took over from {running}");
            took_over = Some((running.to_owned(), ours.to_owned()));
            break;
        }
        if let Ok(Some(status)) = child.try_wait() {
            info!(
                "ww hub: replacing {running} failed, the new hub exited with {status}, see {}",
                dir.join(HUB_LOG).display()
            );
            break;
        }
        if Instant::now() >= deadline {
            info!("ww hub: replacing {running} takes too long, going on with what answers");
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    std::thread::spawn(move || child.wait());
    took_over
}

/// `a` is a later version than `b`.
fn newer(a: &str, b: &str) -> bool {
    match (Version::parse(a), Version::parse(b)) {
        (Ok(a), Ok(b)) => a > b,
        _ => false,
    }
}

/// The version of the hub answering on `socket`, if one does.
async fn probe(socket: &Path) -> Option<String> {
    match tokio::time::timeout(
        PROBE_TIMEOUT,
        crate::local_socket::open(
            socket,
            Target::Hub,
            crate::byte_stream::LOCAL_ANSWER_TIMEOUT,
        ),
    )
    .await
    {
        Ok(Ok(tunnel)) => Some(tunnel.hub_version),
        Ok(Err(crate::local_socket::OpenError::Refused { answer, .. })) => Some(answer.hub_version),
        _ => None,
    }
}

/// `hub.start.lock`, held until dropped.
async fn start_lock(dir: &Path) -> Result<File, HubUnavailable> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(HUB_START_LOCK))?;
    let deadline = Instant::now() + START_LOCK_TIMEOUT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                tokio::time::sleep(POLL).await
            }
            Err(TryLockError::WouldBlock) => {
                return Err(HubUnavailable::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "another program holds hub.start.lock and doesn't finish",
                )));
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

/// No hub holds `hub.lock` in `dir` and no program is about to start or replace one. The start lock comes first: a hub
/// that is being replaced lets go of `hub.lock` for a moment, while the program replacing it holds the start lock.
fn hub_is_gone(dir: &Path) -> bool {
    !lock_held(&dir.join(HUB_START_LOCK)) && !lock_held(&dir.join(HUB_LOCK))
}

/// What a wait for the hub came to.
enum Waited<E> {
    /// It answers, with this version.
    Answers(String),
    /// There is none to wait for any more.
    Ended(E),
}

/// Waits until the hub that holds `hub.lock` answers; its version, `None` once `is_gone` says that there is none any
/// more. The system closes the connections of a killed hub before it frees its lock, so a client that lost its
/// connection may still find the lock held.
async fn wait_running(
    socket: &Path,
    is_gone: impl Fn() -> bool,
) -> Result<Option<String>, HubUnavailable> {
    match wait_ready(socket, || is_gone().then_some(())).await? {
        Waited::Answers(version) => Ok(Some(version)),
        Waited::Ended(()) => Ok(None),
    }
}

/// Waits until the hub started as `child` answers. One that exits early fails it, unless another hub took `hub.lock`
/// (two starters raced, the other one won).
async fn wait_started(
    dir: &Path,
    socket: &Path,
    child: &mut Child,
    exe: &Path,
) -> Result<(), HubUnavailable> {
    let exit = || match child.try_wait() {
        Ok(Some(status)) if !lock_held(&dir.join(HUB_LOCK)) => Some(status),
        _ => None,
    };
    match wait_ready(socket, exit).await? {
        Waited::Answers(_) => Ok(()),
        Waited::Ended(status) => Err(HubUnavailable::StartFailed {
            exe: exe.to_path_buf(),
            why: format!("exited with {status}, see {}", dir.join(HUB_LOG).display()),
        }),
    }
}

/// Polls the socket until the hub answers a preamble or `ended` says that none will, [READY_TIMEOUT] at most.
async fn wait_ready<E>(
    socket: &Path,
    mut ended: impl FnMut() -> Option<E>,
) -> Result<Waited<E>, HubUnavailable> {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        // any answer is a hub that listens; a refusal of the hub API itself (preamble version) is the tunnel's to
        // report
        if let Some(version) = probe(socket).await {
            return Ok(Waited::Answers(version));
        }
        if let Some(end) = ended() {
            return Ok(Waited::Ended(end));
        }
        if Instant::now() >= deadline {
            return Err(HubUnavailable::NotReady {
                socket: socket.to_path_buf(),
            });
        }
        tokio::time::sleep(POLL).await;
    }
}

/// A hub executable and its hub version.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub exe: PathBuf,
    /// Given before [VERSION_ARG] / [SERVE_ENV]'s invocation, e.g. `["-m", "wire_weaver.hub"]` for Python.
    pub args: Vec<String>,
    pub version: Version,
    /// Where it was found: `WW_HUB_EXE`, `this program`, `next to this program`, `PATH`
    pub source: &'static str,
}

/// Hub executables to start, best first: [EXE_ENV] alone when set; else this program if it registered itself
/// ([register_self_hosting] / [register_self_hosting_with]), `ww` next to it and `ww` on `PATH`, the newest hub
/// version first (each asked with [VERSION_ARG]; one that doesn't answer is left out).
pub fn candidates() -> Vec<Candidate> {
    if let Some(exe) = std::env::var_os(EXE_ENV).filter(|e| !e.is_empty()) {
        let exe = PathBuf::from(exe);
        let version = hub_version(&exe, &[]).unwrap_or(Version::new(0, 0, 0));
        return vec![Candidate {
            exe,
            args: vec![],
            version,
            source: "WW_HUB_EXE",
        }];
    }
    let current = std::env::current_exe().ok();
    let mut found: Vec<Candidate> = vec![];
    if let Some(sh) = SELF_HOSTING.get()
        && let Some(exe) = sh.exe.clone().or_else(|| current.clone())
        && let Ok(version) = Version::parse(&sh.version)
    {
        found.push(Candidate {
            exe,
            args: sh.args.clone(),
            version,
            source: "this program",
        });
    }
    let ww = format!("ww{}", std::env::consts::EXE_SUFFIX);
    let mut others: Vec<(PathBuf, &'static str)> = vec![];
    if let Some(dir) = current.as_ref().and_then(|e| e.parent()) {
        others.push((dir.join(&ww), "next to this program"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        others.extend(std::env::split_paths(&path).map(|d| (d.join(&ww), "PATH")));
    }
    let mut seen: Vec<PathBuf> = found
        .iter()
        .filter_map(|c| c.exe.canonicalize().ok())
        .collect();
    others.retain(|(exe, _)| {
        let Ok(real) = exe.canonicalize() else {
            return false;
        };
        if !real.is_file() || seen.contains(&real) {
            return false;
        }
        seen.push(real);
        true
    });
    let asked: Vec<_> = others
        .into_iter()
        .map(|(exe, source)| {
            std::thread::spawn(move || {
                hub_version(&exe, &[]).map(|version| Candidate {
                    exe,
                    args: vec![],
                    version,
                    source,
                })
            })
        })
        .collect();
    found.extend(asked.into_iter().filter_map(|t| t.join().ok().flatten()));
    // stable: among equal versions the order above wins
    found.sort_by(|a, b| b.version.cmp(&a.version));
    found
}

/// Runs `exe <args> --hub-version`, its answer if it gives one in time.
fn hub_version(exe: &Path, args: &[String]) -> Option<Version> {
    let mut child = Command::new(exe)
        .args(args)
        .arg(VERSION_ARG)
        .env_remove(SERVE_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + VERSION_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if Instant::now() >= deadline => {
                debug!("{} doesn't answer {VERSION_ARG}", exe.display());
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    let mut out = String::new();
    io::Read::read_to_string(&mut child.stdout.take()?, &mut out).ok()?;
    Version::parse(out.trim()).ok()
}

/// Starts `candidate` as the hub, detached: its own process group (a Ctrl-C in the terminal doesn't reach it), no
/// console window on Windows, stdin and stdout closed, stderr appended to `hub.log` in the runtime dir.
/// With `handover`, it takes over from the running hub ([HANDOVER_ENV], SRV-30).
fn spawn(dir: &Path, candidate: &Candidate, handover: bool) -> Result<Child, HubUnavailable> {
    // kept from the hub before, which may still run and write (a handover); the hub holds the file to a size
    let log = (File::options().create(true).append(true)).open(dir.join(HUB_LOG))?;
    let mut cmd = Command::new(&candidate.exe);
    if handover {
        cmd.env(HANDOVER_ENV, "1");
    } else {
        cmd.env_remove(HANDOVER_ENV);
    }
    cmd.args(&candidate.args)
        .env(SERVE_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(|e| HubUnavailable::StartFailed {
        exe: candidate.exe.clone(),
        why: e.to_string(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The runtime dir and the hub's variables come from the environment: tests that set them run one at a time.
    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Runs `f` with a fresh runtime dir (and no hub variables set), restoring the environment after.
    pub(crate) fn with_runtime_dir<R>(f: impl FnOnce(&Path) -> R) -> R {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!("ww-hub-client-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let vars = [
            ww_local_socket::RUNTIME_DIR_ENV,
            super::super::MODE_ENV,
            super::super::OPENS_ENV,
            EXE_ENV,
        ];
        let saved: Vec<_> = vars.iter().map(std::env::var_os).collect();
        // SAFETY: tests that touch the environment hold ENV_LOCK
        unsafe {
            std::env::set_var(ww_local_socket::RUNTIME_DIR_ENV, &tmp);
            for v in &vars[1..] {
                std::env::remove_var(v);
            }
        }
        let result = f(&ww_local_socket::runtime_dir().unwrap());
        for (v, s) in vars.iter().zip(saved) {
            // SAFETY: as above
            unsafe {
                match s {
                    Some(s) => std::env::set_var(v, s),
                    None => std::env::remove_var(v),
                }
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
        result
    }

    #[test]
    fn no_hub_runs_in_a_fresh_dir() {
        with_runtime_dir(|_| assert!(!hub_running()));
    }

    #[test]
    fn a_held_hub_lock_is_a_running_hub() {
        with_runtime_dir(|dir| {
            let lock = File::create(dir.join(HUB_LOCK)).unwrap();
            lock.lock().unwrap();
            assert!(hub_running());
            drop(lock);
            assert!(!hub_running());
        });
    }

    /// A killed hub: its connections are closed, its lock is freed a moment later. No socket answers here, so without
    /// a look at the lock the wait ends with [HubUnavailable::NotReady].
    #[test]
    fn a_wait_ends_when_the_running_hub_frees_its_lock() {
        with_runtime_dir(|dir| {
            let lock = File::create(dir.join(HUB_LOCK)).unwrap();
            lock.lock().unwrap();
            let mut lock = Some(lock);
            let mut looks = 0;
            let socket = dir.join(HUB_SOCKET);
            let waited = wait_ready(&socket, || {
                looks += 1;
                let is_gone = hub_is_gone(dir);
                // held at the first look, free at the second
                lock.take();
                is_gone.then_some(())
            });
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            assert!(matches!(runtime.block_on(waited), Ok(Waited::Ended(()))));
            assert_eq!(looks, 2);
        });
    }

    #[test]
    fn a_hub_that_is_being_replaced_is_not_gone() {
        with_runtime_dir(|dir| {
            assert!(hub_is_gone(dir));
            let starting = File::create(dir.join(HUB_START_LOCK)).unwrap();
            starting.lock().unwrap();
            assert!(!hub_is_gone(dir));
            drop(starting);
            assert!(hub_is_gone(dir));
        });
    }

    /// The whole way of a client whose hub was killed: it finds the lock held, and goes on when it is free.
    #[test]
    fn a_killed_hub_is_not_waited_for() {
        with_runtime_dir(|dir| {
            let lock = File::create(dir.join(HUB_LOCK)).unwrap();
            lock.lock().unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let found = runtime.block_on(async {
                let free_later = async {
                    tokio::task::yield_now().await;
                    drop(lock);
                };
                tokio::join!(ensure_running(false), free_later).0
            });
            assert!(
                matches!(found, Err(HubUnavailable::NotRunning)),
                "{found:?}"
            );
        });
    }

    /// A Python-style self-host (an interpreter run with no arguments doesn't serve the hub, `-m wire_weaver.hub`
    /// does): the registered exe and args end up on the candidate, carried into both the version check and spawn.
    #[test]
    fn self_hosting_with_args_keeps_them_on_the_candidate() {
        with_runtime_dir(|_| {
            let exe = PathBuf::from("/usr/bin/python3");
            register_self_hosting_with(
                "1.2.3",
                exe.clone(),
                vec!["-m".into(), "wire_weaver.hub".into()],
            );
            let found = candidates();
            let mine = found.iter().find(|c| c.source == "this program").unwrap();
            assert_eq!(mine.exe, exe);
            assert_eq!(
                mine.args,
                vec!["-m".to_string(), "wire_weaver.hub".to_string()]
            );
            assert_eq!(mine.version, Version::new(1, 2, 3));
        });
    }

    #[test]
    fn an_executable_named_in_the_env_is_the_only_candidate() {
        with_runtime_dir(|dir| {
            let exe = dir.join("no-such-hub");
            // SAFETY: with_runtime_dir holds ENV_LOCK and restores the variable
            unsafe { std::env::set_var(EXE_ENV, &exe) };
            let found = candidates();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].exe, exe);
        });
    }
}
