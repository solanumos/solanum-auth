mod desk;
mod person;

use std::collections::HashMap;
use std::io;
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;

use futures_channel::oneshot;
use serde_json::json;
use solanum_common::bus::Bus;
use solanum_common::{log, words};
use zbus::blocking::MessageIterator;
use zbus::message::Header;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Structure, Value};
use zbus::{MatchRule, interface};

use desk::{Answer, Desk};
use person::Identity;

const AUTHORITY: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY_INTERFACE: &str = "org.freedesktop.PolicyKit1.Authority";
const LOGIN: &str = "org.freedesktop.login1";
const LOGIN_PATH: &str = "/org/freedesktop/login1";
const LOGIN_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIN_USER: &str = "org.freedesktop.login1.User";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DAEMON: &str = "org.freedesktop.DBus";
const DAEMON_PATH: &str = "/org/freedesktop/DBus";
const PATH: &str = "/org/solanumos/PasswordAgent";
const USAGE: &str = "usage: password-agent [--process PID]";

type Subject = (&'static str, HashMap<&'static str, Value<'static>>);

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum Refused {
    #[zbus(error)]
    Bus(zbus::Error),
    Failed(String),
    Cancelled(String),
}

struct Agent {
    desk: Arc<Desk>,
    bus: Bus,
}

fn failed(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

fn from_polkit(bus: &Bus, sender: &str) -> bool {
    let owner: io::Result<String> =
        bus.call(DAEMON, DAEMON_PATH, DAEMON, "GetNameOwner", &(AUTHORITY,));
    owner.is_ok_and(|owner| owner == sender)
}

#[interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        action: String,
        words: String,
        _icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<Identity>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Refused> {
        let (sender, answer) = oneshot::channel();
        let (desk, bus) = (Arc::clone(&self.desk), self.bus.clone());
        let from = header.sender().map(|name| name.to_string());
        self.desk.join(&cookie);
        thread::spawn(move || {
            if !from_polkit(&bus, &from.unwrap_or_default()) {
                desk.withdraw(&cookie);
                let _ = sender.send(Answer::Failed(String::from("only polkit may ask")));
                return;
            }
            let question = json!({
                "action": action,
                "message": words,
                "details": details,
                "cookie": cookie,
                "people": person::people(&identities),
            });
            let _ = sender.send(desk.ask(&cookie, &question));
        });
        match answer.await {
            Ok(Answer::Granted) => Ok(()),
            Ok(Answer::Dismissed) => Err(Refused::Cancelled(String::from("not now"))),
            Ok(Answer::Failed(why)) => {
                log::error(&why);
                Err(Refused::Failed(why))
            }
            Err(_) => Err(Refused::Failed(String::from("the question ended early"))),
        }
    }

    async fn cancel_authentication(&self, cookie: String) {
        self.desk.withdraw(&cookie);
    }
}

fn session(bus: &Bus) -> io::Result<String> {
    if let Some(session) = std::env::var("XDG_SESSION_ID")
        .ok()
        .filter(|id| !id.is_empty())
    {
        return Ok(session);
    }
    let uid = unsafe { libc::getuid() };
    let user: OwnedObjectPath = bus.call(LOGIN, LOGIN_PATH, LOGIN_MANAGER, "GetUser", &(uid,))?;
    let shown: OwnedValue = bus.call(
        LOGIN,
        user.as_str(),
        PROPERTIES,
        "Get",
        &(LOGIN_USER, "Display"),
    )?;
    let shown = Structure::try_from(shown).map_err(failed)?;
    let session = shown
        .fields()
        .first()
        .and_then(|field| <&str>::try_from(field).ok());
    session
        .filter(|session| !session.is_empty())
        .map(str::to_string)
        .ok_or_else(|| failed("logind knows no session on a screen for you"))
}

fn started(pid: u32) -> io::Result<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let after = stat.rsplit_once(')').map(|(_, rest)| rest);
    after
        .and_then(|rest| rest.split_whitespace().nth(19))
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| failed(format!("/proc/{pid}/stat has no start time")))
}

fn subject(bus: &Bus, process: Option<u32>) -> io::Result<Subject> {
    let Some(pid) = process else {
        let session = Value::from(session(bus)?);
        return Ok(("unix-session", HashMap::from([("session-id", session)])));
    };
    let about = HashMap::from([
        ("pid", Value::from(pid)),
        ("start-time", Value::from(started(pid)?)),
    ]);
    Ok(("unix-process", about))
}

fn register(bus: &Bus, process: Option<u32>) -> io::Result<()> {
    let language = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
    let language = language.unwrap_or_else(|| String::from("C.UTF-8"));
    bus.call(
        AUTHORITY,
        AUTHORITY_PATH,
        AUTHORITY_INTERFACE,
        "RegisterAuthenticationAgent",
        &(subject(bus, process)?, language, PATH),
    )
}

fn run(process: Option<u32>) -> io::Result<()> {
    let bus = Bus::system()?;
    let desk: Arc<Desk> = Arc::default();
    let agent = Agent {
        desk: Arc::clone(&desk),
        bus: Bus::system()?,
    };
    let connection = zbus::blocking::Connection::from(bus.connection().clone());
    connection.object_server().at(PATH, agent).map_err(failed)?;
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(DAEMON)
        .and_then(|rule| rule.member("NameOwnerChanged"))
        .and_then(|rule| rule.arg(0, AUTHORITY))
        .map_err(failed)?
        .build();
    let changes = MessageIterator::for_match_rule(rule, &connection, Some(16)).map_err(failed)?;
    match register(&bus, process) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            log::warn(format_args!("polkit isn't there yet: {error}"));
        }
        done => done?,
    }
    for change in changes {
        let body = change.map_err(failed)?.body();
        let names = body.deserialize::<(String, String, String)>();
        desk.forget();
        if names.is_ok_and(|(_, _, owner)| !owner.is_empty()) {
            if let Err(error) = register(&bus, process) {
                log::error(format_args!("polkit started again, but: {error}"));
            }
        }
    }
    Err(failed("the system bus closed the connection"))
}

fn main() -> ExitCode {
    log::start("solanum-password");
    words::start("auth");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let process = match args[..] {
        [] => None,
        ["--process", pid] => match pid.parse() {
            Ok(pid) => Some(pid),
            Err(_) => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        },
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(process) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error(format_args!("administrators can't be asked: {error}"));
            ExitCode::FAILURE
        }
    }
}
