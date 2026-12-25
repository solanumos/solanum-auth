use std::fs;
use std::io::{self, Read};

use serde_json::Value;
use solanum_common::words::t;

const RUN: &str = "org.freedesktop.policykit.exec";
const CALLER: &str = "polkit.caller-pid";
const USER: [&str; 2] = ["--user", "-u"];
const OPTIONS: [&str; 4] = ["--user", "-u", "--disable-internal-agent", "--keep-cwd"];
const ROOT: &str = "root";
const MOST: u64 = 1 << 20;
const LONGEST: usize = 160;
const NAME: usize = 60;
const COMMAND: usize = 360;
const CUT: &str = " ... ";
const LOST: char = '\u{FFFD}';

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

fn short(text: &str, longest: usize) -> String {
    if text.chars().count() <= longest {
        return text.to_string();
    }
    let start: String = text.chars().take(longest).collect();
    format!("{}…", start.trim_end())
}

fn line(text: &str) -> String {
    let clean = |letter: char| match letter {
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => LOST,
        letter if letter.is_control() => ' ',
        letter => letter,
    };
    let text: String = text.chars().map(clean).collect();
    text.trim().trim_end_matches('.').to_string()
}

fn unseen(letter: char) -> bool {
    letter.is_control()
        || matches!(
            letter,
            '\u{AD}'
                | '\u{61C}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFB}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

fn seen(text: &str) -> String {
    let show = |letter: char| match letter {
        '`' => '\u{2CB}',
        letter if unseen(letter) => LOST,
        letter => letter,
    };
    text.chars().map(show).collect()
}

fn quoted(word: &str) -> String {
    let plain = |letter: char| letter.is_alphanumeric() || "/._-+~@%=:,".contains(letter);
    match !word.is_empty() && word.chars().all(plain) {
        true => word.to_string(),
        false => format!("'{}'", word.replace('\'', "'\\''")),
    }
}

fn spelt(words: &[String]) -> String {
    let all: Vec<String> = words.iter().map(|word| quoted(word)).collect();
    let all = seen(&all.join(" "));
    let more = all.chars().count().saturating_sub(COMMAND);
    if more == 0 {
        return format!("`{all}`");
    }
    let start: String = all.chars().take(COMMAND).collect();
    let more = t("and %s more letters that don't fit here", &[&more]);
    format!("`{start}`… {more}")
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
    let mut words = said.into_iter().skip(1).peekable();
    let mut user = None;
    while let Some(option) = words.next_if(|word| OPTIONS.contains(&word.as_str())) {
        if USER.contains(&option.as_str()) {
            user = words.next();
        }
    }
    let words: Vec<String> = words.collect();
    (!words.is_empty()).then_some((user, words))
}

fn whole(words: &[String], message: &str) -> Option<String> {
    let said = &message[message.find('/')?..];
    let tail = format!("/{}", words[0]);
    let after = words[1..].iter().flat_map(|word| [" ", word.as_str()]);
    let rest: String = after.collect();
    let cut = said.find(CUT);
    let closes =
        |letter: char| !letter.is_alphanumeric() && !letter.is_whitespace() && letter != '/';
    let fits = |end: &usize| {
        let whole = said[*end..].strip_prefix(&rest);
        let begun = cut.filter(|cut| end <= cut).map(|cut| &said[*end..cut]);
        whole.is_some_and(|after| after.starts_with(closes))
            || begun.is_some_and(|begun| rest.starts_with(begun) && !begun.is_empty())
    };
    let ends = said.match_indices(&tail).map(|(at, _)| at + tail.len());
    Some(said[..ends.filter(fits).last()?].to_string())
}

fn run(details: &Value, message: &str) -> Option<(String, String)> {
    let (user, mut words) = command(caller(details)?)?;
    let path = match words[0].starts_with('/') {
        true => Some(words[0].clone()),
        false => whole(&words, message),
    };
    let sure = path.is_some();
    words[0] = path.unwrap_or_else(|| words[0].clone());
    let name = words[0].rsplit('/').next().unwrap_or_default();
    let code = |word: &str| format!("`{}`", short(&seen(&quoted(word)), NAME));
    let name = code(name);
    let title = match user.as_deref() {
        None | Some(ROOT) => t("Run %s as an administrator?", &[&name]),
        Some(user) => t("Run %s as %s?", &[&name, &code(user)]),
    };
    let detail = spelt(&words);
    Some(match sure {
        true => (title, detail),
        false => (title, format!("{detail}\n{}", seen(message))),
    })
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
            .unwrap_or_else(|| (short(&line(&message), LONGEST), String::new()));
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
