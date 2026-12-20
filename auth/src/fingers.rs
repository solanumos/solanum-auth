use solanum_common::words::t;

const FINGERS: [(&str, &str); 10] = [
    ("right-index-finger", "Right index finger"),
    ("left-index-finger", "Left index finger"),
    ("right-thumb", "Right thumb"),
    ("left-thumb", "Left thumb"),
    ("right-middle-finger", "Right middle finger"),
    ("left-middle-finger", "Left middle finger"),
    ("right-ring-finger", "Right ring finger"),
    ("left-ring-finger", "Left ring finger"),
    ("right-little-finger", "Right little finger"),
    ("left-little-finger", "Left little finger"),
];

pub fn known(name: &str) -> bool {
    FINGERS.iter().any(|(finger, _)| *finger == name)
}

pub fn label(name: &str) -> String {
    let found = FINGERS.iter().find(|(finger, _)| *finger == name);
    found.map_or_else(|| name.to_string(), |(_, label)| t(label, &[]))
}

pub fn free(saved: &[String]) -> Vec<&'static str> {
    let names = FINGERS.iter().map(|(finger, _)| *finger);
    names
        .filter(|finger| !saved.iter().any(|name| name == finger))
        .collect()
}
