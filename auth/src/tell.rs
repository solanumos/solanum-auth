use std::process::ExitCode;

use solanum_common::events::{self, Event, Kind};

pub struct Teller {
    pub events: bool,
}

impl Teller {
    pub fn say(&self, kind: Kind, text: &str) {
        match kind {
            _ if self.events => events::send(&Event::new(kind, text)),
            Kind::Warn | Kind::Fail => eprintln!("{text}"),
            _ => println!("{text}"),
        }
    }

    pub fn progress(&self, text: &str, done: u64, total: u64) {
        match self.events {
            true => events::send(&Event::progress(text, done, total.max(done))),
            false => println!("{text}"),
        }
    }

    pub fn stopped(&self) -> bool {
        self.events && events::stopped()
    }

    pub fn failed(&self, why: &str) -> ExitCode {
        self.say(Kind::Fail, why);
        ExitCode::FAILURE
    }
}
