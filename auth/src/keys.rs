use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use solanum_common::words::t;

use crate::reader::Trouble;

pub const FILE: &str = "/etc/solanum/u2f_keys";
pub const ORIGIN: &str = "pam://solanum";
const PROGRAM: &str = "pamu2fcfg";
const PATIENCE: Duration = Duration::from_secs(2 * 60);
const TICK: Duration = Duration::from_millis(200);
const LONGEST: usize = 1000;
const MOST: u64 = 16 * 1024;

enum Heard {
    Asked,
    Line(String),
    Ended,
}

fn letters(text: &str, most: usize, more: &[u8]) -> bool {
    !text.is_empty()
        && text.len() <= most
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || more.contains(&byte))
}

pub fn sound(key: &str) -> bool {
    let parts: Vec<&str> = key.split(',').collect();
    let [handle, public, kind, flags] = parts[..] else {
        return false;
    };
    let lower = |text: &str, more: char| {
        text.chars()
            .all(|letter| letter.is_ascii_lowercase() || letter == more)
    };
    letters(handle, LONGEST, b"+/=_-")
        && letters(public, LONGEST, b"+/=_-")
        && letters(kind, 16, b"")
        && flags.len() <= 40
        && lower(flags, '+')
}

pub fn count(login: &str) -> usize {
    let text = fs::read_to_string(FILE).unwrap_or_default();
    let yours = text.lines().find_map(|line| {
        let (name, keys) = line.split_once(':')?;
        (name == login).then_some(keys)
    });
    yours.map_or(0, |keys| {
        keys.split(':').filter(|key| !key.is_empty()).count()
    })
}

fn why(errors: &str) -> String {
    let known = [
        ("PIN_INVALID", "That isn't the key's PIN"),
        (
            "PIN_AUTH_BLOCKED",
            "The key wants to be plugged in again after too many wrong PINs",
        ),
        (
            "PIN_BLOCKED",
            "The key is blocked after too many wrong PINs",
        ),
        ("ACTION_TIMEOUT", "The key wasn't touched in time"),
        ("OPERATION_DENIED", "The key refused"),
        ("No device found", "There's no security key plugged in"),
        ("No U2F device", "There's no security key plugged in"),
    ];
    if let Some((_, words)) = known.iter().find(|(mark, _)| errors.contains(mark)) {
        return t(words, &[]);
    }
    match errors.lines().rfind(|line| !line.trim().is_empty()) {
        Some(last) => t("The key wasn't added: %s", &[&last.trim()]),
        None => t("The key wasn't added", &[]),
    }
}

fn started(alone: bool) -> io::Result<Child> {
    let mut command = Command::new(PROGRAM);
    command
        .args(["-n", "-o", ORIGIN, "-i", ORIGIN])
        .env("LC_ALL", "C.UTF-8")
        .stdout(Stdio::piped());
    if alone {
        command.stdin(Stdio::piped()).stderr(Stdio::piped());
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    command.spawn()
}

fn listen(errors: impl Read + Send + 'static, heard: Sender<Heard>) {
    thread::spawn(move || {
        let mut line = Vec::new();
        for byte in BufReader::new(errors).bytes().map_while(Result::ok) {
            match byte {
                b'\n' | b'\r' => {
                    let said = String::from_utf8_lossy(&line).into_owned();
                    line.clear();
                    let _ = heard.send(Heard::Line(said));
                }
                _ => line.push(byte),
            }
            if line.starts_with(b"Enter PIN") && line.ends_with(b": ") {
                line.clear();
                let _ = heard.send(Heard::Asked);
            }
        }
        let _ = heard.send(Heard::Line(String::from_utf8_lossy(&line).into_owned()));
        let _ = heard.send(Heard::Ended);
    });
}

fn talk(
    child: &mut Child,
    heard: &Receiver<Heard>,
    pin: impl Fn() -> Option<String>,
    stopped: impl Fn() -> bool,
) -> Result<String, Trouble> {
    let mut errors = String::new();
    let mut until = Instant::now() + PATIENCE;
    loop {
        if stopped() {
            return Err(Trouble::Stopped);
        }
        if Instant::now() >= until {
            return Err(Trouble::Failed(t("The key wasn't touched in time", &[])));
        }
        match heard.recv_timeout(TICK) {
            Ok(Heard::Asked) => {
                let pin = pin().ok_or(Trouble::Stopped)?;
                let written = child.stdin.as_mut().map(|stdin| writeln!(stdin, "{pin}"));
                if written.is_none_or(|done| done.is_err()) {
                    return Err(Trouble::Failed(t("The key didn't take the PIN", &[])));
                }
                until = Instant::now() + PATIENCE;
            }
            Ok(Heard::Line(line)) => {
                errors.push_str(&line);
                errors.push('\n');
            }
            Ok(Heard::Ended) | Err(RecvTimeoutError::Disconnected) => return Ok(errors),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

fn missing(error: &io::Error) -> Trouble {
    Trouble::Failed(match error.kind() {
        io::ErrorKind::NotFound => t(
            "Security keys need pamu2fcfg, which isn't installed: the app installer has it",
            &[],
        ),
        _ => t("pamu2fcfg can't start: %s", &[error]),
    })
}

fn read(child: &mut Child, errors: &str) -> Result<String, Trouble> {
    let mut line = String::new();
    if let Some(out) = child.stdout.take() {
        let _ = BufReader::new(out.take(MOST)).read_line(&mut line);
    }
    let ended = child.wait().is_ok_and(|status| status.success());
    let key = line.trim().trim_start_matches(':').to_string();
    match ended && sound(&key) {
        true => Ok(key),
        false => Err(Trouble::Failed(why(errors))),
    }
}

pub fn on_the_terminal() -> Result<String, Trouble> {
    let mut child = started(false).map_err(|error| missing(&error))?;
    read(&mut child, "")
}

pub fn asking(
    pin: impl Fn() -> Option<String>,
    stopped: impl Fn() -> bool,
) -> Result<String, Trouble> {
    let mut child = started(true).map_err(|error| missing(&error))?;
    let (send, heard) = mpsc::channel();
    if let Some(errors) = child.stderr.take() {
        listen(errors, send);
    }
    match talk(&mut child, &heard, pin, stopped) {
        Ok(errors) => read(&mut child, &errors),
        Err(trouble) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(trouble)
        }
    }
}
