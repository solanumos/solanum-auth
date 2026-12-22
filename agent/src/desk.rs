use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

const WINDOW: &str = "/usr/lib/solanum/password-window";
const DISMISSED: i32 = 1;

pub enum Answer {
    Granted,
    Dismissed,
    Failed(String),
}

#[derive(Default)]
struct Now {
    shown: Option<(String, libc::pid_t)>,
    waiting: Vec<String>,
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
            if now.waiting.len() == waiting {
                return Answer::Dismissed;
            }
            let child = match window().spawn() {
                Ok(child) => child,
                Err(error) => return failed(error),
            };
            now.shown = Some((cookie.to_string(), child.id() as libc::pid_t));
            child
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(question.to_string().as_bytes());
        }
        let ended = child.wait();
        held(&self.now).shown = None;
        match ended {
            Ok(status) if status.success() => Answer::Granted,
            Ok(status) if status.code() == Some(DISMISSED) || status.code().is_none() => {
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
        let now = held(&self.now);
        if let Some((shown, pid)) = &now.shown {
            if shown == cookie {
                unsafe { libc::kill(*pid, libc::SIGTERM) };
            }
        }
    }
}
