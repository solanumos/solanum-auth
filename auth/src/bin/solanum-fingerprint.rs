use std::env;
use std::process::ExitCode;

use serde_json::json;
use solanum_auth::fingers::{free, known, label};
use solanum_auth::reader::{Reader, Step, Trouble};
use solanum_auth::tell::Teller;
use solanum_common::events::Kind;
use solanum_common::log;
use solanum_common::words::{self, t};

const USAGE: &str = "usage: solanum-fingerprint list [--json]
       solanum-fingerprint add [FINGER] [--events]
       solanum-fingerprint remove FINGER|all [--events]

Saves your own fingers on this computer's reader. FINGER is right- or left- and
index-finger, middle-finger, ring-finger, little-finger or thumb, such as
right-index-finger. Without one, add takes the first that isn't saved. Settings
chooses what a finger unlocks.";

type Done = Result<ExitCode, Trouble>;

fn list(json: bool) -> Done {
    let reader = Reader::find().map_err(Trouble::Failed);
    let (reader, why) = match reader {
        Err(Trouble::Failed(why)) if json => (None, why),
        reader => (Some(reader?), String::new()),
    };
    let saved = match &reader {
        Some(reader) => reader.saved().map_err(Trouble::Failed)?,
        None => Vec::new(),
    };
    if json {
        let one = |name: &str| json!({"name": name, "label": label(name)});
        let fingers: Vec<_> = saved.iter().map(|name| one(name)).collect();
        let free: Vec<_> = free(&saved).into_iter().map(one).collect();
        let name = reader.as_ref().map(|reader| reader.name.clone());
        println!(
            "{}",
            json!({"reader": name, "why": why, "fingers": fingers, "free": free})
        );
        return Ok(ExitCode::SUCCESS);
    }
    if saved.is_empty() {
        println!("{}", t("No finger is saved", &[]));
    }
    for name in &saved {
        println!("{name}");
    }
    Ok(ExitCode::SUCCESS)
}

fn add(finger: Option<&str>, teller: &Teller) -> Done {
    let reader = Reader::find().map_err(Trouble::Failed)?;
    let saved = reader.saved().map_err(Trouble::Failed)?;
    let finger = match finger.or_else(|| free(&saved).first().copied()) {
        Some(finger) if saved.iter().any(|name| name == finger) => {
            let words = t("Your %s is saved already", &[&label(finger).to_lowercase()]);
            return Err(Trouble::Failed(words));
        }
        Some(finger) => finger,
        None => return Err(Trouble::Failed(t("Every finger is saved already", &[]))),
    };
    let name = label(finger).to_lowercase();
    let start = match reader.swipe {
        true => "Swipe your %s over the reader, again and again until it's saved",
        false => "Touch the reader with your %s, lift it, and touch it again until it's saved",
    };
    let again = match reader.swipe {
        true => t("Got it. Swipe it again", &[]),
        false => t("Got it. Lift your finger and touch the reader again", &[]),
    };
    let stages = reader.stages;
    let each = |step: Step| match step {
        Step::Started => teller.say(Kind::Busy, &t(start, &[&name])),
        Step::Passed(done) if done == stages => teller.progress(&t("Got it", &[]), done, stages),
        Step::Passed(done) => teller.progress(&again, done, stages),
        Step::Again(words) => teller.say(Kind::Note, &words),
    };
    reader.save(finger, each, || teller.stopped())?;
    teller.say(Kind::Ok, &t("Your %s is saved", &[&name]));
    Ok(ExitCode::SUCCESS)
}

fn remove(finger: Option<&str>, teller: &Teller) -> Done {
    let reader = Reader::find().map_err(Trouble::Failed)?;
    let saved = reader.saved().map_err(Trouble::Failed)?;
    let there = match finger {
        Some(finger) => saved.iter().any(|name| name == finger),
        None => !saved.is_empty(),
    };
    if !there {
        let words = match finger {
            Some(finger) => t("Your %s isn't saved", &[&label(finger).to_lowercase()]),
            None => t("No finger is saved", &[]),
        };
        teller.say(Kind::Skip, &words);
        return Ok(ExitCode::SUCCESS);
    }
    reader.remove(finger)?;
    let words = match finger {
        Some(finger) => t("Your %s is removed", &[&label(finger).to_lowercase()]),
        None => t("Your fingers are removed", &[]),
    };
    teller.say(Kind::Ok, &words);
    Ok(ExitCode::SUCCESS)
}

fn usage() -> ExitCode {
    eprintln!("{}", t(USAGE, &[]));
    ExitCode::from(2)
}

fn main() -> ExitCode {
    log::start("solanum-fingerprint");
    words::start("auth");
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let teller = Teller {
        events: args.last() == Some(&"--events"),
    };
    let words = match teller.events {
        true => &args[..args.len() - 1],
        false => &args[..],
    };
    if unsafe { libc::geteuid() } == 0 {
        let words = "The fingers are your own, so run it as yourself, not as root";
        return teller.failed(&t(words, &[]));
    }
    let done = match words {
        ["list"] if !teller.events => list(false),
        ["list", "--json"] if !teller.events => list(true),
        ["add"] => add(None, &teller),
        ["add", finger] if known(finger) => add(Some(finger), &teller),
        ["remove", "all"] => remove(None, &teller),
        ["remove", finger] if known(finger) => remove(Some(finger), &teller),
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
            teller.say(Kind::Skip, &t("Stopped, so nothing was saved", &[]));
            ExitCode::FAILURE
        }
    }
}
