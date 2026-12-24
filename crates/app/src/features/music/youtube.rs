//! YouTube's sound through mpv, which finds it with yt-dlp. mpv runs without
//! a window and takes commands over its JSON IPC: a named pipe on Windows, a
//! Unix socket elsewhere. The app starts it with the first piece and ends it
//! on stop or quit. Blocking; callers run it off the main thread.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use gentle_core::youtube::{self, PROPERTIES, Playback};
use serde_json::{Value, json};

/// mpv answers a command in milliseconds.
const ANSWER: Duration = Duration::from_secs(3);
/// mpv makes a new pipe after each connection, so one may be missing for a
/// moment.
const CONNECT: Duration = Duration::from_millis(500);
/// Its first start may wait for an antivirus.
const START: Duration = Duration::from_secs(15);
/// yt-dlp takes a few seconds per search.
const LOAD: Duration = Duration::from_secs(60);
/// Nothing to play for this long after loading: yt-dlp found nothing.
const IDLE: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// mpv or yt-dlp isn't installed.
    Missing,
    /// mpv didn't start or stopped answering.
    Unavailable,
    /// yt-dlp found nothing it can play.
    NotFound,
    /// It was stopped meanwhile.
    Stopped,
}

struct Mpv {
    child: Child,
    address: String,
}

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static MPV: Mutex<Option<Mpv>> = Mutex::new(None);

fn mpv() -> MutexGuard<'static, Option<Mpv>> {
    MPV.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The `.exe` itself on Windows: mpv also ships `mpv.com`, a wrapper that
/// outlives a kill, and its yt-dlp hook only takes an `.exe`.
fn tool(name: &str) -> Option<PathBuf> {
    pi_rpc::find_program(&format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Resolve metadata only; never download or start a second audio stream.
pub fn resolve_url(target: &str) -> Option<String> {
    let search = target.strip_prefix("ytdl://")?;
    if !search.starts_with("ytsearch") {
        return None;
    }
    let mut command = pi_rpc::command(tool("yt-dlp")?);
    command
        .args([
            "--ignore-config",
            "--flat-playlist",
            "--skip-download",
            "--print",
            "id",
            "--",
            search,
        ])
        .env("PATH", pi_rpc::child_path())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let (ok, output) = pi_rpc::output_within(&mut command, START)?;
    let id = output.trim();
    (ok && id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
    .then(|| format!("https://www.youtube.com/watch?v={id}"))
}

/// How many times the user cancelled or replaced a YouTube load.
static STOPS: AtomicUsize = AtomicUsize::new(0);

/// Taken when a piece is asked for: a newer load or stop invalidates it, even
/// one that mpv hasn't received yet.
#[derive(Clone, Copy)]
pub struct Ticket(usize);

impl Ticket {
    pub fn is_stale(self) -> bool {
        self.0 != STOPS.load(Ordering::SeqCst)
    }
}

pub fn ticket() -> Ticket {
    Ticket(STOPS.load(Ordering::SeqCst))
}

/// Cancel what was asked for so far. [`quit`] ends what already plays.
pub fn cancel() {
    STOPS.fetch_add(1, Ordering::SeqCst);
}

fn new_address() -> String {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let name = format!(
        "gentle-shell-mpv-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    if cfg!(windows) {
        format!(r"\\.\pipe\{name}")
    } else {
        std::env::temp_dir().join(name).display().to_string()
    }
}

#[cfg(windows)]
fn connect(address: &str) -> io::Result<impl Read + Write + use<>> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(address)
}

#[cfg(unix)]
fn connect(address: &str) -> io::Result<impl Read + Write + use<>> {
    std::os::unix::net::UnixStream::connect(address)
}

/// Send `commands` and wait for the answer to each, in their order.
fn exchange(mut stream: impl Read + Write, commands: &[Value]) -> io::Result<Vec<Value>> {
    // Request 0 is this one: events would only pile up between the answers.
    let mut lines = youtube::request(0, &json!(["disable_event", "all"]));
    for (index, command) in commands.iter().enumerate() {
        lines.push_str(&youtube::request(index + 1, command));
    }
    stream.write_all(lines.as_bytes())?;
    stream.flush()?;
    let mut answers = vec![None; commands.len()];
    let mut lines = BufReader::new(stream).lines();
    while answers.iter().any(Option::is_none) {
        let line = lines.next().ok_or(io::ErrorKind::UnexpectedEof)??;
        if let Some((id, data)) = youtube::reply(&line)
            && let Some(answer) = id.checked_sub(1).and_then(|index| answers.get_mut(index))
        {
            *answer = Some(data);
        }
    }
    Ok(answers.into_iter().flatten().collect())
}

/// [`exchange`] over a new connection. A pipe's reads have no timeout of
/// their own, so they run on a thread that ends with mpv at the latest.
fn send(address: &str, commands: Vec<Value>, patience: Duration) -> io::Result<Vec<Value>> {
    let deadline = Instant::now() + patience;
    let stream = loop {
        match connect(address) {
            Ok(stream) => break stream,
            Err(error) if Instant::now() >= deadline => return Err(error),
            Err(_) => std::thread::sleep(RETRY),
        }
    };
    let (sender, answers) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(exchange(stream, &commands));
    });
    answers
        .recv_timeout(ANSWER)
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

/// Commands to the running mpv. One that no longer answers is ended.
fn ask(commands: Vec<Value>) -> Result<Vec<Value>, Error> {
    let address = mpv().as_ref().map(|mpv| mpv.address.clone());
    let address = address.ok_or(Error::Stopped)?;
    send(&address, commands, CONNECT).map_err(|_| {
        let mut running = mpv();
        // Another one may have started since.
        if running.as_ref().is_some_and(|mpv| mpv.address == address) {
            end(running.take());
            Error::Unavailable
        } else {
            Error::Stopped
        }
    })
}

fn end(mpv: Option<Mpv>) {
    if let Some(mut mpv) = mpv {
        let _ = mpv.child.kill();
        let _ = mpv.child.wait();
    }
}

fn start(volume: u32) -> Result<(), Error> {
    let mut running = mpv();
    if SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err(Error::Stopped);
    }
    if running.is_some() {
        return Ok(());
    }
    let (Some(program), Some(ytdl)) = (tool("mpv"), tool("yt-dlp")) else {
        return Err(Error::Missing);
    };
    let address = new_address();
    let child = pi_rpc::command(program)
        .env("PATH", pi_rpc::child_path())
        // The user's own mpv settings and scripts stay out of this.
        .args(["--no-config", "--idle=yes", "--no-terminal"])
        .args(["--no-video", "--force-window=no"])
        .arg("--ytdl-format=bestaudio/best")
        .arg(format!(
            "--script-opts-append=ytdl_hook-ytdl_path={}",
            ytdl.display()
        ))
        .arg(format!("--volume={volume}"))
        .arg(format!("--input-ipc-server={address}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    pi_rpc::contain(&child);
    let mpv = Mpv { child, address };
    if send(
        &mpv.address,
        vec![json!(["get_property", "idle-active"])],
        START,
    )
    .is_err()
    {
        end(Some(mpv));
        return Err(Error::Unavailable);
    }
    *running = Some(mpv);
    Ok(())
}

/// Replace the queue with `target` ([`youtube::target`]), playing, starting
/// mpv when it isn't running. Returns before anything is heard:
/// [`wait_loaded`] tells.
pub fn load(target: &str, volume: u32, ticket: Ticket) -> Result<(), Error> {
    if ticket.is_stale() {
        return Err(Error::Stopped);
    }
    start(volume)?;
    if ticket.is_stale() {
        return Err(Error::Stopped);
    }
    ask(vec![
        json!(["stop"]),
        json!(["loadfile", target, "replace"]),
        json!(["set_property", "pause", false]),
    ])?;
    if ticket.is_stale() {
        return Err(Error::Stopped);
    }
    Ok(())
}

/// Wait until the piece [`load`] asked for can be heard.
pub fn wait_loaded(ticket: Ticket) -> Result<Option<Playback>, Error> {
    let deadline = Instant::now() + LOAD;
    let mut idle_since = None;
    loop {
        if ticket.is_stale() {
            return Err(Error::Stopped);
        }
        match ask_playback()? {
            Some(state) if !state.loading => return Ok(Some(state)),
            Some(_) => idle_since = None,
            None => {
                let since = *idle_since.get_or_insert_with(Instant::now);
                if since.elapsed() > IDLE {
                    return Err(Error::NotFound);
                }
            }
        }
        if Instant::now() > deadline {
            if !ticket.is_stale() {
                quit();
            }
            return Err(Error::NotFound);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Keep a separate event connection for the current track. Normal command
/// connections disable events. A stop, replacement or disconnect is not EOF.
pub fn watch_end(ticket: Ticket, ended: async_channel::Sender<()>) {
    let Some(address) = mpv().as_ref().map(|player| player.address.clone()) else {
        return;
    };
    let Ok(stream) = connect(&address) else {
        return;
    };
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        if ticket.is_stale() {
            return;
        }
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if event["event"] == "end-file" {
            if event["reason"] == "eof" {
                let _ = ended.try_send(());
            }
            return;
        }
    }
}

fn ask_playback() -> Result<Option<Playback>, Error> {
    let commands = PROPERTIES.map(|name| json!(["get_property", name]));
    Ok(youtube::playback(&ask(commands.to_vec())?))
}

/// What is playing now; `None` when nothing is.
pub fn playback() -> Option<Playback> {
    ask_playback().ok().flatten()
}

fn run(command: Value) -> Result<Option<Playback>, Error> {
    ask(vec![command])?;
    ask_playback()
}

pub fn set_paused(paused: bool) -> Result<Option<Playback>, Error> {
    run(json!(["set_property", "pause", paused]))
}

pub fn set_volume(percent: u32) -> Result<Option<Playback>, Error> {
    run(json!(["set_property", "volume", percent]))
}

/// Move by `seconds`, back when negative.
pub fn skip(seconds: i32) -> Result<Option<Playback>, Error> {
    run(json!(["seek", seconds, "relative"]))
}

pub fn seek_percent(percent: f32) -> Result<Option<Playback>, Error> {
    run(json!(["seek", percent, "absolute-percent"]))
}

/// Make sure it is silent: paused, or ended when it can't be.
pub fn silence() {
    // One that doesn't answer is ended by the attempt.
    let _ = set_paused(true);
}

/// Prevent pending loads from starting mpv after app shutdown.
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Release);
    cancel();
    quit();
}

/// End mpv, if it runs.
pub fn quit() {
    let running = mpv().take();
    if let Some(mpv) = &running {
        // Asked first: a launcher in between (Scoop's shim) may be all that
        // `kill` reaches.
        let _ = send(&mpv.address, vec![json!(["quit"])], CONNECT);
    }
    end(running);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// mpv's side of a connection: what it says, and what it was told.
    struct Fake<'a> {
        says: Cursor<&'static str>,
        told: &'a mut Vec<u8>,
    }

    impl Read for Fake<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.says.read(buffer)
        }
    }

    impl Write for Fake<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.told.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn answers_come_back_in_the_order_asked() {
        let mut told = Vec::new();
        let fake = Fake {
            says: Cursor::new(concat!(
                "{\"event\":\"idle\"}\n",
                "{\"request_id\":0,\"error\":\"success\"}\n",
                "{\"data\":80,\"request_id\":2,\"error\":\"success\"}\n",
                "{\"request_id\":1,\"error\":\"property unavailable\"}\n",
            )),
            told: &mut told,
        };
        let commands = [
            json!(["get_property", "time-pos"]),
            json!(["get_property", "volume"]),
        ];
        let answers = exchange(fake, &commands).unwrap();
        assert_eq!(answers, [Value::Null, json!(80)]);
        assert_eq!(String::from_utf8(told).unwrap().lines().count(), 3);
    }

    #[test]
    fn a_connection_that_ends_early_is_an_error() {
        let mut told = Vec::new();
        let fake = Fake {
            says: Cursor::new("{\"request_id\":0,\"error\":\"success\"}\n"),
            told: &mut told,
        };
        assert!(exchange(fake, &[json!(["quit"])]).is_err());
    }
}
