use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

const HELPERS: [&str; 2] = [
    "/usr/lib/polkit-1/polkit-agent-helper-1",
    "/usr/libexec/polkit-agent-helper-1",
];
const HIDDEN: &str = "PAM_PROMPT_ECHO_OFF ";
const PLAIN: &str = "PAM_PROMPT_ECHO_ON ";
const WRONG: &str = "PAM_ERROR_MSG ";
const SAID: &str = "PAM_TEXT_INFO ";
const GRANTED: &str = "SUCCESS";
const REFUSED: &str = "FAILURE";

pub struct Secret(Vec<u8>);

pub enum Heard {
    Asks { words: String, hidden: bool },
    Said { words: String, wrong: bool },
    Ended { granted: bool },
}

pub struct Helper {
    stdin: ChildStdin,
    pid: libc::pid_t,
    ended: Arc<AtomicBool>,
}

fn digit(byte: u8) -> Option<u32> {
    (b'0'..=b'7')
        .contains(&byte)
        .then(|| u32::from(byte - b'0'))
}

fn plain(line: &str) -> String {
    let mut out = Vec::with_capacity(line.len());
    let mut bytes = line.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let Some(next) = bytes.next() else {
            break;
        };
        let Some(first) = digit(next) else {
            out.push(match next {
                b'n' => b'\n',
                b't' => b'\t',
                b'r' => b'\r',
                b'b' | b'f' | b'v' => b' ',
                other => other,
            });
            continue;
        };
        let mut value = first;
        for _ in 0..2 {
            let Some(more) = bytes.peek().copied().and_then(digit) else {
                break;
            };
            value = value * 8 + more;
            bytes.next();
        }
        out.push(value as u8);
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn heard(line: &str) -> Option<Heard> {
    let line = plain(line);
    let words = |rest: &str| rest.trim().to_string();
    for (start, hidden) in [(HIDDEN, true), (PLAIN, false)] {
        if let Some(rest) = line.strip_prefix(start) {
            return Some(Heard::Asks {
                words: words(rest),
                hidden,
            });
        }
    }
    for (start, wrong) in [(WRONG, true), (SAID, false)] {
        if let Some(rest) = line.strip_prefix(start) {
            return Some(Heard::Said {
                words: words(rest),
                wrong,
            });
        }
    }
    match line.as_str() {
        GRANTED => Some(Heard::Ended { granted: true }),
        REFUSED => Some(Heard::Ended { granted: false }),
        _ => None,
    }
}

fn listen(mut child: Child, ended: &AtomicBool, tell: impl Fn(Heard)) {
    let lines = child.stdout.take().map(|out| BufReader::new(out).lines());
    let mut granted = false;
    for line in lines.into_iter().flatten().map_while(Result::ok) {
        match heard(&line) {
            Some(Heard::Ended { granted: how }) => {
                granted = how;
                break;
            }
            Some(said) => tell(said),
            None => {}
        }
    }
    ended.store(true, Ordering::Relaxed);
    let _ = child.wait();
    tell(Heard::Ended { granted });
}

pub fn start(
    person: &str,
    cookie: &str,
    tell: impl Fn(Heard) + Send + 'static,
) -> io::Result<Helper> {
    let program = HELPERS.iter().find(|path| Path::new(path).exists());
    let mut command = Command::new(program.unwrap_or(&HELPERS[0]));
    command
        .arg(person)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let pid = child.id() as libc::pid_t;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("the helper can't be answered"))?;
    stdin.write_all(format!("{cookie}\n").as_bytes())?;
    let ended = Arc::new(AtomicBool::new(false));
    let theirs = Arc::clone(&ended);
    thread::Builder::new()
        .name(String::from("helper"))
        .spawn(move || listen(child, &theirs, tell))?;
    Ok(Helper { stdin, pid, ended })
}

impl Helper {
    pub fn answer(&mut self, secret: &Secret) -> io::Result<()> {
        self.stdin.write_all(&secret.0)?;
        self.stdin.write_all(b"\n")
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if !self.ended.load(Ordering::Relaxed) {
            unsafe { libc::kill(self.pid, libc::SIGTERM) };
        }
    }
}

impl Secret {
    pub fn new(text: String) -> Secret {
        Secret(text.into_bytes())
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}
