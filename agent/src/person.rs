use std::collections::HashMap;
use std::ffi::{CStr, c_char};

use serde_json::{Value, json};
use zbus::zvariant::OwnedValue;

const USER: &str = "unix-user";
const ROOM: usize = 16384;

pub type Identity = (String, HashMap<String, OwnedValue>);

pub struct Person {
    uid: u32,
    name: String,
    full: String,
}

fn text(pointer: *const c_char) -> String {
    if pointer.is_null() {
        return String::new();
    }
    let text = unsafe { CStr::from_ptr(pointer) };
    text.to_string_lossy().into_owned()
}

fn known(uid: u32) -> Option<Person> {
    let mut room = vec![0u8; ROOM];
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            room.as_mut_ptr().cast(),
            room.len(),
            &mut found,
        )
    };
    if status != 0 || found.is_null() {
        return None;
    }
    let full = text(entry.pw_gecos);
    Some(Person {
        uid,
        name: text(entry.pw_name),
        full: full
            .split(',')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string(),
    })
}

fn uid((kind, about): &Identity) -> Option<u32> {
    let uid = about.get("uid").filter(|_| kind == USER)?;
    u32::try_from(uid).ok()
}

pub fn people(identities: &[Identity]) -> Vec<Value> {
    let you = unsafe { libc::getuid() };
    let mut people: Vec<Person> = identities
        .iter()
        .filter_map(uid)
        .filter_map(known)
        .collect();
    people.sort_by_key(|person| person.uid != you);
    let one = |person: &Person| json!({"name": person.name, "full": person.full, "you": person.uid == you});
    people.iter().map(one).collect()
}
