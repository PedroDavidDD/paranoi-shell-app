//! Controls the background player through gentle-stream's CLI. Quick controls
//! share one warm `ctl-session` process, one JSON line per request; slow
//! requests, and players without `ctl-session`, use one `ctl --json` process
//! each. Blocking; callers run it off the main thread.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use gentle_core::music::{self, MusicState};

/// Why a request didn't get an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The player answered `nothing_playing`: this action needs one.
    NoPlayer,
    Failed(String),
}

/// The ctl arguments for one action: `--gentle-shell <shell> ctl <action>
/// [value] --json`. The launcher precedes `ctl` (only `mood` passes one), and
/// `value` is one argument (`volume`'s percent, or `mood`'s text, spaces
/// included).
pub fn args(action: &str, value: Option<&str>, shell: Option<&Path>) -> Vec<OsString> {
    let mut out: Vec<OsString> = Vec::new();
    if let Some(shell) = shell {
        out.push("--gentle-shell".into());
        out.push(shell.as_os_str().to_os_string());
    }
    out.push("ctl".into());
    out.push(action.into());
    if let Some(value) = value {
        out.push(value.into());
    }
    out.push("--json".into());
    out
}

/// One ctl request against `program`, bounded by `timeout`.
pub fn run(
    program: &Path,
    action: &str,
    value: Option<&str>,
    shell: Option<&Path>,
    timeout: Duration,
) -> Result<Option<MusicState>, Error> {
    if uses_session(action, shell) {
        match run_session(program, action, value, timeout) {
            Ok(output) => return interpret(&output),
            Err(error) if !error.can_retry() => return Err(Error::Failed(error.message())),
            Err(_) => {}
        }
    }
    run_with(program, action, value, shell, timeout, spawn)
}

/// `start` and `mood` may take minutes: in the shared session they would hold
/// up every other control.
fn uses_session(action: &str, shell: Option<&Path>) -> bool {
    shell.is_none() && !matches!(action, "start" | "mood")
}

fn request_line(action: &str, value: Option<&str>) -> String {
    let value: Vec<&str> = value.into_iter().collect();
    format!(
        "{}\n",
        serde_json::json!({ "action": action, "value": value })
    )
}

/// Why the session gave no answer.
#[derive(Debug, PartialEq, Eq)]
enum SessionError {
    /// The request never reached the player.
    NotSent,
    /// The player may have acted on the request: sending it again could skip
    /// two pieces or undo a pause.
    Lost(&'static str),
}

impl SessionError {
    fn can_retry(&self) -> bool {
        *self == Self::NotSent
    }

    fn message(&self) -> String {
        match self {
            Self::NotSent => "gentle-stream didn't start".into(),
            Self::Lost(message) => (*message).into(),
        }
    }
}

const TIMED_OUT: &str = "gentle-stream didn't answer in time.";
const CLOSED: &str = "gentle-stream closed without answering.";
/// argparse's exit code for a command it doesn't know: the player predates
/// `ctl-session` and read no request.
const UNKNOWN_COMMAND: i32 = 2;
/// How long a session whose input closed has to end by itself.
const EXIT_GRACE: Duration = Duration::from_secs(1);

struct Session {
    program: PathBuf,
    child: Child,
    input: ChildStdin,
    output: mpsc::Receiver<String>,
}

impl Session {
    fn start(program: &Path) -> Option<Self> {
        let mut child = crate::features::setup::music::player_command(program)
            .arg("ctl-session")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let input = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let (sender, output) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Some(Self {
            program: program.to_path_buf(),
            child,
            input,
            output,
        })
    }

    fn request(
        &mut self,
        action: &str,
        value: Option<&str>,
        timeout: Duration,
    ) -> Result<Output, SessionError> {
        self.input
            .write_all(request_line(action, value).as_bytes())
            .and_then(|()| self.input.flush())
            .map_err(|_| SessionError::NotSent)?;
        use mpsc::RecvTimeoutError::{Disconnected, Timeout};
        let line = match self.output.recv_timeout(timeout) {
            Ok(line) => line,
            Err(Timeout) => return Err(SessionError::Lost(TIMED_OUT)),
            Err(Disconnected) => return Err(SessionError::Lost(CLOSED)),
        };
        Ok(Output {
            success: true,
            stdout: line.into_bytes(),
            stderr: Vec::new(),
        })
    }

    /// Close the session's input, which ends it, and kill it past
    /// [`EXIT_GRACE`]. Its exit code, when it ended by itself.
    fn close(self) -> Option<i32> {
        let Self {
            mut child, input, ..
        } = self;
        drop(input);
        let deadline = Instant::now() + EXIT_GRACE;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }
}

struct Shared {
    session: Option<Session>,
    /// A player known to lack `ctl-session`: don't try it on every request.
    unsupported: Option<PathBuf>,
    /// [`Suspended`] guards alive: no session may open.
    suspended: usize,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    session: None,
    unsupported: None,
    suspended: 0,
});

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps the session closed while it lives, so the player's files can be
/// replaced or deleted (Windows locks a running program's).
pub struct Suspended(());

pub fn suspend() -> Suspended {
    let mut shared = shared();
    shared.suspended += 1;
    if let Some(session) = shared.session.take() {
        session.close();
    }
    Suspended(())
}

impl Drop for Suspended {
    fn drop(&mut self) {
        let mut shared = shared();
        shared.suspended -= 1;
        // The player may be another version now.
        shared.unsupported = None;
    }
}

fn run_session(
    program: &Path,
    action: &str,
    value: Option<&str>,
    timeout: Duration,
) -> Result<Output, SessionError> {
    let mut shared = shared();
    if shared.suspended > 0 || shared.unsupported.as_deref() == Some(program) {
        return Err(SessionError::NotSent);
    }
    let mut session = match shared.session.take() {
        Some(session) if session.program == program => session,
        other => {
            if let Some(stale) = other {
                stale.close();
            }
            Session::start(program).ok_or(SessionError::NotSent)?
        }
    };
    match session.request(action, value, timeout) {
        Ok(output) => {
            shared.session = Some(session);
            Ok(output)
        }
        Err(error) => {
            if session.close() == Some(UNKNOWN_COMMAND) {
                shared.unsupported = Some(program.to_path_buf());
                return Err(SessionError::NotSent);
            }
            Err(error)
        }
    }
}

/// What the process runner reports back.
#[derive(Clone, Debug)]
struct Output {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Run `program args…` with the app's combined PATH, reading both pipes to
/// the end and killing the child past `timeout`.
fn spawn(program: &Path, args: &[OsString], timeout: Duration) -> Result<Output, String> {
    let mut child = crate::features::setup::music::player_command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("gentle-stream didn't start: {e}"))?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(TIMED_OUT.into());
            }
        }
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    Ok(Output {
        success,
        stdout,
        stderr,
    })
}

/// The process runner, injectable so tests can drive [`run_with`] without a
/// real player, socket or network.
type Runner = fn(&Path, &[OsString], Duration) -> Result<Output, String>;

fn run_with(
    program: &Path,
    action: &str,
    value: Option<&str>,
    shell: Option<&Path>,
    timeout: Duration,
    runner: Runner,
) -> Result<Option<MusicState>, Error> {
    let args = args(action, value, shell);
    let output = runner(program, &args, timeout).map_err(Error::Failed)?;
    interpret(&output)
}

fn interpret(output: &Output) -> Result<Option<MusicState>, Error> {
    match music::parse_ctl(&String::from_utf8_lossy(&output.stdout)) {
        Ok(state) => Ok(state),
        Err(music::CtlError::NothingPlaying) => Err(Error::NoPlayer),
        Err(music::CtlError::InvalidRequest(message)) => Err(Error::Failed(message)),
        Err(music::CtlError::Unavailable(message)) => Err(Error::Failed(message)),
        Err(music::CtlError::Malformed) => Err(Error::Failed(last_stderr(output))),
    }
}

fn last_stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if output.success {
                "gentle-stream didn't answer".into()
            } else {
                "gentle-stream failed".into()
            }
        })
}

/// Read a child's pipe to the end on its own thread, so neither pipe fills
/// while the other is read.
fn drain(stream: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut stream) = stream {
            let _ = stream.read_to_end(&mut bytes);
        }
        bytes
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        static RUNS: RefCell<Vec<RunCall>> = const { RefCell::new(Vec::new()) };
        static REPLY: RefCell<Result<Output, String>> = const { RefCell::new(Ok(Output {
            success: true,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })) };
    }

    #[derive(Clone, Debug)]
    struct RunCall {
        program: PathBuf,
        args: Vec<OsString>,
        timeout: Duration,
    }

    fn fake(program: &Path, args: &[OsString], timeout: Duration) -> Result<Output, String> {
        RUNS.with(|runs| {
            runs.borrow_mut().push(RunCall {
                program: program.to_path_buf(),
                args: args.to_vec(),
                timeout,
            })
        });
        REPLY.with(|reply| reply.borrow().clone())
    }

    fn reply_ok(stdout: &str) {
        REPLY.with(|reply| {
            *reply.borrow_mut() = Ok(Output {
                success: true,
                stdout: stdout.as_bytes().to_vec(),
                stderr: Vec::new(),
            })
        });
    }

    fn reply_err(stderr: &str) {
        REPLY.with(|reply| {
            *reply.borrow_mut() = Err(stderr.to_string());
        })
    }

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn builds_exact_args_for_every_action() {
        assert_eq!(args("start", None, None), os(&["ctl", "start", "--json"]));
        assert_eq!(args("status", None, None), os(&["ctl", "status", "--json"]));
        assert_eq!(args("toggle", None, None), os(&["ctl", "toggle", "--json"]));
        assert_eq!(args("next", None, None), os(&["ctl", "next", "--json"]));
        assert_eq!(args("stop", None, None), os(&["ctl", "stop", "--json"]));
        assert_eq!(
            args("volume", Some("60"), None),
            os(&["ctl", "volume", "60", "--json"])
        );
        // The launcher precedes `ctl`, and the mood text is one argument.
        assert_eq!(
            args(
                "mood",
                Some("rainy night"),
                Some(Path::new("/bin/gentle-shell"))
            ),
            os(&[
                "--gentle-shell",
                "/bin/gentle-shell",
                "ctl",
                "mood",
                "rainy night",
                "--json"
            ])
        );
    }

    #[test]
    fn writes_one_json_line_per_session_request() {
        assert_eq!(
            request_line("pause", None),
            "{\"action\":\"pause\",\"value\":[]}\n"
        );
        assert_eq!(
            request_line("volume", Some("35")),
            "{\"action\":\"volume\",\"value\":[\"35\"]}\n"
        );
    }

    #[test]
    fn slow_requests_stay_out_of_the_shared_session() {
        for action in ["status", "toggle", "pause", "next", "stop", "volume"] {
            assert!(uses_session(action, None), "{action}");
        }
        assert!(!uses_session("start", None));
        assert!(!uses_session("mood", None));
        assert!(!uses_session("mood", Some(Path::new("gentle-shell"))));
    }

    /// A stand-in player: a script that logs each run and each request.
    fn stand_in(name: &str, windows: &str, unix: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("gentle-music-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (file, script) = if cfg!(windows) {
            ("player.cmd", windows)
        } else {
            ("player", unix)
        };
        let program = dir.join(file);
        std::fs::write(&program, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        (dir.join("runs.log"), program)
    }

    fn runs(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().to_string())
            .collect()
    }

    /// One test, because the session is shared by the whole process.
    #[test]
    fn repeats_a_request_only_when_the_player_never_got_it() {
        let timeout = Duration::from_secs(20);

        // It read the request and died: `next` must not run twice.
        let (log, player) = stand_in(
            "lost",
            "@echo off\r\necho %~1>>\"%~dp0runs.log\"\r\nset /p line=\r\nexit /b 1\r\n",
            "#!/bin/sh\necho \"$1\" >>\"$(dirname \"$0\")/runs.log\"\nread line\nexit 1\n",
        );
        assert_eq!(
            run(&player, "next", None, None, timeout),
            Err(Error::Failed(CLOSED.into()))
        );
        assert_eq!(runs(&log), ["ctl-session"]);

        // It predates `ctl-session`: each request runs once through `ctl`,
        // and the session is tried only the first time.
        let (log, player) = stand_in(
            "old",
            "@echo off\r\necho %~1>>\"%~dp0runs.log\"\r\nif %~1==ctl-session exit /b 2\r\necho {\"ok\": true, \"running\": false}\r\n",
            "#!/bin/sh\necho \"$1\" >>\"$(dirname \"$0\")/runs.log\"\n[ \"$1\" = ctl-session ] && exit 2\necho '{\"ok\": true, \"running\": false}'\n",
        );
        assert_eq!(run(&player, "next", None, None, timeout), Ok(None));
        assert_eq!(run(&player, "next", None, None, timeout), Ok(None));
        assert_eq!(runs(&log), ["ctl-session", "ctl", "ctl"]);

        // Suspended, for an install: no session opens.
        let suspended = suspend();
        std::fs::remove_file(&log).unwrap();
        assert_eq!(run(&player, "status", None, None, timeout), Ok(None));
        assert_eq!(runs(&log), ["ctl"]);
        drop(suspended);
    }

    #[test]
    fn runs_the_resolved_binary_with_the_given_timeout() {
        reply_ok(r#"{"ok": true, "running": false}"#);
        let program = Path::new("/tc/music/bin/gentle-stream");
        let result = run_with(program, "status", None, None, Duration::from_secs(5), fake);
        assert_eq!(result, Ok(None));
        let run = RUNS.with(|runs| runs.borrow()[0].clone());
        assert_eq!(run.program, program);
        assert_eq!(run.args, os(&["ctl", "status", "--json"]));
        assert_eq!(run.timeout, Duration::from_secs(5));
    }

    #[test]
    fn maps_a_snapshot_and_nothing_playing() {
        reply_ok(
            r#"{"ok": true, "running": true, "playing": true, "volume": 80, "name": "Cafe Rain", "genre": "jazz", "mood": "rainy cafe"}"#,
        );
        let state = run_with(
            Path::new("g"),
            "status",
            None,
            None,
            Duration::from_secs(1),
            fake,
        )
        .unwrap()
        .unwrap();
        assert_eq!(state.name, "Cafe Rain");
        assert_eq!(state.volume, 0.8);

        reply_ok(
            r#"{"ok": false, "error": {"code": "nothing_playing", "message": "nothing is playing"}}"#,
        );
        assert_eq!(
            run_with(
                Path::new("g"),
                "toggle",
                None,
                None,
                Duration::from_secs(1),
                fake
            ),
            Err(Error::NoPlayer)
        );
    }

    #[test]
    fn maps_structured_and_process_failures() {
        reply_ok(
            r#"{"ok": false, "error": {"code": "unavailable", "message": "the player is unavailable"}}"#,
        );
        assert_eq!(
            run_with(
                Path::new("g"),
                "start",
                None,
                None,
                Duration::from_secs(1),
                fake
            ),
            Err(Error::Failed("the player is unavailable".into()))
        );

        reply_err("gentle-stream didn't start: no such file");
        assert_eq!(
            run_with(
                Path::new("g"),
                "status",
                None,
                None,
                Duration::from_secs(1),
                fake
            ),
            Err(Error::Failed(
                "gentle-stream didn't start: no such file".into()
            ))
        );
    }

    #[test]
    fn malformed_output_falls_back_to_stderr() {
        REPLY.with(|reply| {
            *reply.borrow_mut() = Ok(Output {
                success: false,
                stdout: b"not json".to_vec(),
                stderr: b"boom\n".to_vec(),
            })
        });
        assert_eq!(
            run_with(
                Path::new("g"),
                "status",
                None,
                None,
                Duration::from_secs(1),
                fake
            ),
            Err(Error::Failed("boom".into()))
        );
    }
}
