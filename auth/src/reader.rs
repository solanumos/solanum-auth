use std::io;
use std::time::{Duration, Instant};

use solanum_common::bus::zbus::zvariant::OwnedObjectPath;
use solanum_common::bus::{Bus, Signal, Watch};
use solanum_common::log;
use solanum_common::words::t;

const SERVICE: &str = "net.reactivated.Fprint";
const MANAGER_PATH: &str = "/net/reactivated/Fprint/Manager";
const MANAGER: &str = "net.reactivated.Fprint.Manager";
const DEVICE: &str = "net.reactivated.Fprint.Device";
const YOU: &str = "";
const TICK: Duration = Duration::from_millis(200);
const PATIENCE: Duration = Duration::from_secs(3 * 60);
const LOOK: Duration = Duration::from_secs(2);

pub struct Reader {
    bus: Bus,
    path: String,
    pub name: String,
    pub swipe: bool,
    pub stages: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Started,
    Passed(u64),
    Again(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    Stopped,
    Failed(String),
}

enum Heard {
    Passed,
    Again(&'static str),
    Saved,
    Failed(&'static str),
}

fn named(error: &io::Error, name: &str) -> bool {
    let name = format!("{SERVICE}.Error.{name}");
    error.to_string().contains(&name)
}

fn why(error: &io::Error) -> String {
    let known = [
        ("NoSuchDevice", "There's no fingerprint reader here"),
        ("AlreadyInUse", "Another program is using the reader"),
        ("NoEnrolledPrints", "No finger is saved"),
    ];
    if let Some((_, words)) = known.iter().find(|(name, _)| named(error, name)) {
        return t(words, &[]);
    }
    match error.kind() {
        io::ErrorKind::NotFound => t(
            "Fingerprints need fprintd, which isn't installed: the app installer has it",
            &[],
        ),
        io::ErrorKind::PermissionDenied => t("Your password wasn't given, so nothing changed", &[]),
        _ => t("The fingerprint reader didn't work: %s", &[error]),
    }
}

fn heard(result: &str, done: bool, swipe: bool) -> Heard {
    match result {
        "enroll-stage-passed" => Heard::Passed,
        "enroll-completed" => Heard::Saved,
        "enroll-retry-scan" if swipe => Heard::Again("That didn't read. Swipe it again"),
        "enroll-retry-scan" => Heard::Again("That didn't read. Touch the reader again"),
        "enroll-swipe-too-short" => Heard::Again("Too short. Swipe again, a little slower"),
        "enroll-too-fast" if swipe => Heard::Again("Too fast. Swipe again, a little slower"),
        "enroll-too-fast" => Heard::Again("Too fast. Leave your finger on a little longer"),
        "enroll-finger-not-centered" => Heard::Again("Put your finger in the middle of the reader"),
        "enroll-remove-and-retry" => Heard::Again("Lift your finger, then try again"),
        "enroll-duplicate" => Heard::Failed("That finger is saved already"),
        "enroll-data-full" => Heard::Failed("The reader is full. Remove a finger first"),
        "enroll-disconnected" => Heard::Failed("The reader was disconnected"),
        "enroll-failed" => {
            Heard::Failed("That finger wasn't saved. Try again, or try another finger")
        }
        _ if !done => Heard::Again("That didn't read. Try it again"),
        _ => Heard::Failed("The reader had a problem. Try again"),
    }
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Trouble {
        Trouble::Failed(why(&error))
    }
}

impl Reader {
    pub fn find() -> Result<Reader, String> {
        let bus = Bus::system().map_err(|error| why(&error))?;
        let path: OwnedObjectPath = bus
            .call(SERVICE, MANAGER_PATH, MANAGER, "GetDefaultDevice", &())
            .map_err(|error| why(&error))?;
        let path = path.to_string();
        let text = |key: &str| bus.property::<String>(SERVICE, &path, DEVICE, key);
        let stages = bus.property::<i32>(SERVICE, &path, DEVICE, "num-enroll-stages");
        Ok(Reader {
            name: text("name").unwrap_or_default(),
            swipe: text("scan-type").is_ok_and(|kind| kind == "swipe"),
            stages: stages.map_or(0, |stages| u64::try_from(stages).unwrap_or(0)),
            path,
            bus,
        })
    }

    pub fn saved(&self) -> Result<Vec<String>, String> {
        let found: io::Result<Vec<String>> =
            self.bus
                .call(SERVICE, &self.path, DEVICE, "ListEnrolledFingers", &(YOU,));
        match found {
            Err(error) if named(&error, "NoEnrolledPrints") => Ok(Vec::new()),
            found => found.map_err(|error| why(&error)),
        }
    }

    fn held<T>(
        &self,
        bus: &Bus,
        work: impl FnOnce(&Bus) -> Result<T, Trouble>,
    ) -> Result<T, Trouble> {
        let bus = bus.asking();
        let _: () = bus.call(SERVICE, &self.path, DEVICE, "Claim", &(YOU,))?;
        let done = work(&bus);
        let given: io::Result<()> = bus.call(SERVICE, &self.path, DEVICE, "Release", &());
        if let Err(error) = given {
            log::warn(format_args!(
                "the fingerprint reader stays claimed: {error}"
            ));
        }
        done
    }

    pub fn remove(&self, finger: Option<&str>) -> Result<(), Trouble> {
        self.held(&self.bus, |bus| {
            let path = &self.path;
            let done: io::Result<()> = match finger {
                Some(finger) => bus.call(SERVICE, path, DEVICE, "DeleteEnrolledFinger", &(finger,)),
                None => bus.call(SERVICE, path, DEVICE, "DeleteEnrolledFingers2", &()),
            };
            done.map_err(Trouble::from)
        })
    }

    pub fn save(
        &self,
        finger: &str,
        mut each: impl FnMut(Step),
        stopped: impl Fn() -> bool,
    ) -> Result<(), Trouble> {
        let mut watch = self.bus.watch(SERVICE)?;
        let bus = watch.bus().clone();
        self.held(&bus, |bus| {
            let _: () = bus.call(SERVICE, &self.path, DEVICE, "EnrollStart", &(finger,))?;
            each(Step::Started);
            let done = self.follow(&mut watch, each, stopped);
            let ended: io::Result<()> = bus.call(SERVICE, &self.path, DEVICE, "EnrollStop", &());
            if let Err(error) = ended {
                log::warn(format_args!("the fingerprint reader didn't stop: {error}"));
            }
            done
        })
    }

    fn result(&self, signal: &Signal) -> Option<(String, bool)> {
        let ours = signal.path == self.path && signal.interface == DEVICE;
        if !ours || signal.member != "EnrollStatus" {
            return None;
        }
        signal.message.body().deserialize().ok()
    }

    fn follow(
        &self,
        watch: &mut Watch,
        mut each: impl FnMut(Step),
        stopped: impl Fn() -> bool,
    ) -> Result<(), Trouble> {
        let mut passed = 0;
        let mut until = Instant::now() + PATIENCE;
        let mut look = Instant::now() + LOOK;
        loop {
            if stopped() {
                return Err(Trouble::Stopped);
            }
            let now = Instant::now();
            if now >= until {
                let words = "No finger came for three minutes, so nothing was saved";
                return Err(Trouble::Failed(t(words, &[])));
            }
            if now >= look {
                look = now + LOOK;
                if !self.bus.has(SERVICE)? {
                    let words = "fprintd stopped, so nothing was saved. Try again";
                    return Err(Trouble::Failed(t(words, &[])));
                }
            }
            let said = watch.wait(TICK)?;
            let Some((result, done)) = said.and_then(|signal| self.result(&signal)) else {
                continue;
            };
            until = Instant::now() + PATIENCE;
            match heard(&result, done, self.swipe) {
                Heard::Passed => {
                    passed += 1;
                    each(Step::Passed(passed));
                }
                Heard::Again(words) => each(Step::Again(t(words, &[]))),
                Heard::Saved => return Ok(()),
                Heard::Failed(words) => return Err(Trouble::Failed(t(words, &[]))),
            }
        }
    }
}
