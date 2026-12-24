use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use solanum_common::log;
use solanum_common::run::detach;
use solanum_common::words::t;

const WINDOW: &str = "/usr/lib/solanum/password-window";
const DISMISSED: i32 = 1;
const NOES: usize = 5;
const WITHIN: Duration = Duration::from_secs(30);
const PEACE: Duration = Duration::from_secs(60);

pub enum Answer {
    Granted,
    Dismissed,
    Failed(String),
}

#[derive(Default)]
struct Now {
    shown: Option<(String, libc::pid_t)>,
    withdrawn: bool,
    forgotten: bool,
    waiting: Vec<String>,
    noes: Vec<Instant>,
    peace: Option<Instant>,
}

#[derive(Default)]
pub struct Desk {
    turn: Mutex<()>,
    now: Mutex<Now>,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn window() -> Command {
    let mut command = Command::new(WINDOW);
    command.stdin(Stdio::piped()).stdout(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    command
}

impl Now {
    fn at_peace(&self) -> bool {
        self.peace.is_some_and(|since| since.elapsed() < PEACE)
    }

    fn no(&mut self) {
        self.noes.retain(|at| at.elapsed() < WITHIN);
        self.noes.push(Instant::now());
        if self.noes.len() < NOES {
            return;
        }
        self.noes.clear();
        self.peace = Some(Instant::now());
        log::warn("a program keeps asking for the password, so it's refused for a minute");
        let title = t("Something keeps asking for your password", &[]);
        let body = t("It's refused for a minute, so you can work on.", &[]);
        let words = ["-a", "Password", "--", &title, &body];
        if let Err(error) = detach("notify-send", &words) {
            log::warn(format_args!("notify-send: {error}"));
        }
    }
}

impl Desk {
    pub fn join(&self, cookie: &str) {
        held(&self.now).waiting.push(cookie.to_string());
    }

    fn leave(&self, cookie: &str) -> bool {
        let mut now = held(&self.now);
        let waiting = now.waiting.len();
        now.waiting.retain(|each| each != cookie);
        now.waiting.len() < waiting
    }

    pub fn ask(&self, cookie: &str, question: &Value) -> Answer {
        let _turn = held(&self.turn);
        let failed = |error: std::io::Error| Answer::Failed(format!("{WINDOW}: {error}"));
        let mut child = {
            let mut now = held(&self.now);
            let waiting = now.waiting.len();
            now.waiting.retain(|each| each != cookie);
            if now.waiting.len() == waiting || now.at_peace() {
                return Answer::Dismissed;
            }
            let child = match window().spawn() {
                Ok(child) => child,
                Err(error) => return failed(error),
            };
            now.shown = Some((cookie.to_string(), child.id() as libc::pid_t));
            now.withdrawn = false;
            now.forgotten = false;
            child
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(question.to_string().as_bytes());
        }
        let ended = child.wait();
        let mut now = held(&self.now);
        now.shown = None;
        match ended {
            Ok(status) if status.success() => {
                now.noes.clear();
                Answer::Granted
            }
            Ok(_) if now.forgotten => Answer::Dismissed,
            Ok(status) if status.code() == Some(DISMISSED) || now.withdrawn => {
                now.no();
                Answer::Dismissed
            }
            Ok(status) => Answer::Failed(format!("{WINDOW} ended with {status}")),
            Err(error) => failed(error),
        }
    }

    pub fn withdraw(&self, cookie: &str) {
        if self.leave(cookie) {
            return;
        }
        let mut now = held(&self.now);
        let shown = now.shown.as_ref().filter(|(shown, _)| shown == cookie);
        if let Some(pid) = shown.map(|(_, pid)| *pid) {
            now.withdrawn = true;
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }

    pub fn forget(&self) {
        let mut now = held(&self.now);
        now.waiting.clear();
        if let Some(pid) = now.shown.as_ref().map(|(_, pid)| *pid) {
            now.forgotten = true;
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
}
