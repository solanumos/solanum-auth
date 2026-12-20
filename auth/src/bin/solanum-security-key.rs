use std::env;
use std::ffi::CStr;
use std::process::ExitCode;

use serde_json::json;
use solanum_auth::keys;
use solanum_auth::reader::Trouble;
use solanum_auth::tell::Teller;
use solanum_common::events::{self, Answer, Event, Kind};
use solanum_common::log;
use solanum_common::privilege::{self, DISMISSED, NOT_ALLOWED};
use solanum_common::words::{self, t};

const USAGE: &str = "usage: solanum-security-key list [--json]
       solanum-security-key add [--events]
       solanum-security-key remove [--events]

Adds a FIDO2 or U2F key of your own, such as a YubiKey, or removes all of yours.
Adding asks you to touch the key, and for its PIN if it has one; saving it needs
an administrator's password. Settings chooses what a key unlocks.";
const HELPER: &str = "settings";

type Done = Result<ExitCode, Trouble>;

fn login() -> Result<String, Trouble> {
    let entry = unsafe { libc::getpwuid(libc::getuid()) };
    if entry.is_null() {
        return Err(Trouble::Failed(t("Your account has no name here", &[])));
    }
    let name = unsafe { CStr::from_ptr((*entry).pw_name) };
    Ok(name.to_string_lossy().into_owned())
}

fn many(count: usize) -> String {
    match count {
        0 => t("You have no security key here", &[]),
        1 => t("You have 1 security key here", &[]),
        _ => t("You have %d security keys here", &[&count]),
    }
}

fn helper(verb: &str, args: &[&str], teller: &Teller) -> Result<(), Trouble> {
    let root = privilege::root(HELPER);
    if !root.path().exists() {
        let words = "Settings keeps the keys, and it isn't installed";
        return Err(Trouble::Failed(t(words, &[])));
    }
    let mut started = root
        .verb(verb, args)
        .run()
        .map_err(|error| Trouble::Failed(t("settings-helper didn't start: %s", &[&error])))?;
    let mut said = Vec::new();
    for event in started.by_ref() {
        match event.kind {
            Kind::Fail => said.push(event.text),
            Kind::Ok => {}
            _ if teller.events => events::send(&event),
            _ => {}
        }
    }
    let ending = started.end();
    match ending.code {
        Some(0) if ending.ok() => Ok(()),
        Some(DISMISSED | NOT_ALLOWED) => {
            let words = "No administrator allowed it, so nothing changed";
            Err(Trouble::Failed(t(words, &[])))
        }
        _ if said.is_empty() => Err(Trouble::Failed(ending.to_string())),
        _ => Err(Trouble::Failed(said.join("; "))),
    }
}

fn list(json: bool) -> Done {
    let count = keys::count(&login()?);
    match json {
        true => println!("{}", json!({"keys": count, "words": many(count)})),
        false => println!("{}", many(count)),
    }
    Ok(ExitCode::SUCCESS)
}

fn pin() -> Option<String> {
    let asked = Event::new(Kind::Password, &t("The key's PIN", &[]));
    match events::ask(&asked) {
        Answer::Given(pin) => Some(pin),
        Answer::Stopped => None,
    }
}

fn add(teller: &Teller) -> Done {
    let login = login()?;
    let start = "Plug in your security key, and touch it when it blinks";
    teller.say(Kind::Busy, &t(start, &[]));
    let key = match teller.events {
        true => keys::asking(pin, || teller.stopped())?,
        false => keys::on_the_terminal()?,
    };
    helper("key-add", &[&key], teller)?;
    teller.say(Kind::Ok, &t("Your security key is added", &[]));
    teller.say(Kind::Result, &many(keys::count(&login)));
    Ok(ExitCode::SUCCESS)
}

fn remove(teller: &Teller) -> Done {
    let login = login()?;
    if keys::count(&login) == 0 {
        teller.say(Kind::Skip, &many(0));
        return Ok(ExitCode::SUCCESS);
    }
    helper("key-remove", &[], teller)?;
    teller.say(Kind::Ok, &t("Your security keys are removed", &[]));
    Ok(ExitCode::SUCCESS)
}

fn usage() -> ExitCode {
    eprintln!("{}", t(USAGE, &[]));
    ExitCode::from(2)
}

fn main() -> ExitCode {
    log::start("solanum-security-key");
    words::start("auth");
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let teller = Teller {
        events: args.last() == Some(&"--events"),
    };
    if unsafe { libc::geteuid() } == 0 {
        let words = "The keys are your own, so run it as yourself, not as root";
        return teller.failed(&t(words, &[]));
    }
    let done = match args.as_slice() {
        ["list"] => list(false),
        ["list", "--json"] => list(true),
        ["add"] | ["add", "--events"] => add(&teller),
        ["remove"] | ["remove", "--events"] => remove(&teller),
        ["-h" | "--help"] => {
            println!("{}", t(USAGE, &[]));
            Ok(ExitCode::SUCCESS)
        }
        _ => return usage(),
    };
    match done {
        Ok(code) => code,
        Err(Trouble::Failed(why)) => teller.failed(&why),
        Err(Trouble::Stopped) => {
            teller.say(Kind::Skip, &t("Stopped, so no key was added", &[]));
            ExitCode::FAILURE
        }
    }
}
