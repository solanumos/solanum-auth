use std::fs;
use std::io::{self, Read};

use serde_json::Value;
use solanum_common::words::t;

const RUN: &str = "org.freedesktop.policykit.exec";
const CALLER: &str = "polkit.caller-pid";
const PKEXEC: &str = "pkexec";
const USER: [&str; 2] = ["--user", "-u"];
const OPTIONS: [&str; 4] = ["--user", "-u", "--disable-internal-agent", "--keep-cwd"];
const ROOT: &str = "root";
const MOST: u64 = 1 << 20;
const LONGEST: usize = 160;

pub struct Person {
    pub name: String,
    pub full: String,
    pub you: bool,
}

pub struct Question {
    pub title: String,
    pub detail: String,
    pub cookie: String,
    pub people: Vec<Person>,
}

fn word(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn short(text: &str) -> String {
    if text.chars().count() <= LONGEST {
        return text.to_string();
    }
    let start: String = text.chars().take(LONGEST).collect();
    format!("{}…", start.trim_end())
}

fn line(text: &str) -> String {
    let clean = |letter: char| if letter.is_control() { ' ' } else { letter };
    let text: String = text.chars().map(clean).collect();
    text.trim().trim_end_matches('.').to_string()
}

fn person(value: &Value) -> Person {
    Person {
        name: word(&value["name"]),
        full: word(&value["full"]),
        you: value["you"] == true,
    }
}

fn as_root(pid: u32) -> bool {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let ids = status.lines().find_map(|line| line.strip_prefix("Uid:"));
    ids.and_then(|ids| ids.split_whitespace().nth(1)) == Some("0")
}

fn caller(details: &Value) -> Option<Vec<String>> {
    let pid: u32 = details[CALLER].as_str()?.parse().ok()?;
    if !as_root(pid) {
        return None;
    }
    let said = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let said = said.strip_suffix(b"\0").unwrap_or(&said);
    let word = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Some(said.split(|byte| *byte == 0).map(word).collect())
}

fn command(said: Vec<String>) -> Option<(Option<String>, Vec<String>)> {
    let mut words = said.into_iter().peekable();
    if words.next()?.rsplit('/').next() != Some(PKEXEC) {
        return None;
    }
    let mut user = None;
    while let Some(option) = words.next_if(|word| OPTIONS.contains(&word.as_str())) {
        if USER.contains(&option.as_str()) {
            user = words.next();
        }
    }
    let words: Vec<String> = words.collect();
    (!words.is_empty()).then_some((user, words))
}

fn whole(program: &str, message: &str) -> String {
    let own = |letter: char| letter.is_alphanumeric() || "/._-+~@".contains(letter);
    let tail = format!("/{program}");
    let mut ends = message.match_indices(&tail).map(|(at, _)| at + tail.len());
    let end = ends.find(|end| !message[*end..].starts_with(own));
    let path = end.map(|end| {
        let before = message[..end].rfind(|letter| !own(letter));
        let start = before.map_or(0, |at| {
            at + message[at..].chars().next().map_or(0, char::len_utf8)
        });
        &message[start..end]
    });
    path.filter(|path| path.starts_with('/'))
        .unwrap_or(program)
        .to_string()
}

fn run(details: &Value, message: &str) -> Option<(String, String)> {
    let (user, mut words) = command(caller(details)?)?;
    if !words[0].starts_with('/') {
        words[0] = whole(&words[0], message);
    }
    let name = line(words[0].rsplit('/').next().unwrap_or_default());
    let title = match user.as_deref() {
        None | Some(ROOT) => t("Run %s as an administrator?", &[&name]),
        Some(user) => t("Run %s as %s?", &[&name, &line(user)]),
    };
    let said = line(&words.join(" ")).replace('`', "'");
    Some((title, format!("`{}`", short(&said))))
}

impl Person {
    pub fn known_as(&self) -> &str {
        match self.full.is_empty() {
            true => &self.name,
            false => &self.full,
        }
    }

    pub fn password(&self) -> String {
        match self.you {
            true => t("Your password", &[]),
            false => t("%s's password", &[&self.known_as()]),
        }
    }
}

impl Question {
    pub fn read(from: impl Read) -> io::Result<Question> {
        let mut text = Vec::new();
        from.take(MOST).read_to_end(&mut text)?;
        let asked: Value = serde_json::from_slice(&text)?;
        let people: Vec<Person> = asked["people"]
            .as_array()
            .into_iter()
            .flatten()
            .map(person)
            .filter(|person| !person.name.is_empty())
            .collect();
        if people.is_empty() {
            return Err(io::Error::other("polkit names nobody who may allow it"));
        }
        let message = word(&asked["message"]);
        let own = asked["action"] == RUN;
        let (title, detail) = own
            .then(|| run(&asked["details"], &message))
            .flatten()
            .unwrap_or_else(|| (short(&line(&message)), String::new()));
        Ok(Question {
            title: match title.is_empty() {
                true => t("This needs an administrator", &[]),
                false => title,
            },
            detail,
            cookie: word(&asked["cookie"]),
            people,
        })
    }
}
