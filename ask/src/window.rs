use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use futures_channel::mpsc::{self, UnboundedSender};
use futures_util::StreamExt;
use solanum_common::log;
use solanum_common::look::gtk::prelude::*;
use solanum_common::look::gtk::{self, gdk, glib};
use solanum_common::look::{self, Layer, Mark, Password};
use solanum_common::status::Status;
use solanum_common::words::t;

use crate::helper::{self, Heard, Helper, Secret};
use crate::question::Question;

const KEYS: &str = "wvkbd-mobintl";
const WIDE: f64 = 400.0;
const SHAKE: Duration = Duration::from_millis(50);
const SIDES: [&str; 2] = ["left", "right"];
const SHAKES: usize = 4;

type News = (u32, Heard);

pub struct Asking {
    app: gtk::Application,
    window: gtk::ApplicationWindow,
    card: gtk::Box,
    question: Question,
    who: Cell<usize>,
    field: Password,
    mark: Mark,
    line: gtk::Label,
    caps: gtk::Label,
    layout: gtk::Label,
    allow: gtk::Button,
    helper: RefCell<Option<Helper>>,
    held: RefCell<Option<Secret>>,
    wanted: Cell<bool>,
    tried: Cell<bool>,
    error: RefCell<Option<String>>,
    later: RefCell<Option<(String, bool)>>,
    kept: Cell<bool>,
    round: Cell<u32>,
    news: UnboundedSender<News>,
    granted: Rc<Cell<bool>>,
}

fn words(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    look::put(&label, text);
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(1);
    label
}

fn chip(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("word");
    label
}

fn wide() -> i32 {
    let dpi = gtk::Settings::default().map_or(0, |settings| settings.gtk_xft_dpi());
    match dpi > 0 {
        true => (WIDE * f64::from(dpi) / (96.0 * 1024.0)).round() as i32,
        false => WIDE as i32,
    }
}

fn layout(keyboard: &gdk::Device) -> Option<String> {
    let names = keyboard.layout_names();
    let at = usize::try_from(keyboard.active_layout_index()).ok()?;
    names
        .get(at)
        .filter(|_| names.len() > 1)
        .map(ToString::to_string)
}

fn moves() -> bool {
    gtk::Settings::default().is_none_or(|settings| settings.is_gtk_enable_animations())
}

fn keys_on_screen() -> bool {
    let programs = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    programs
        .filter_map(|program| std::fs::read_to_string(program.path().join("comm")).ok())
        .any(|name| name.trim_end() == KEYS)
}

fn capital() -> Option<gdk::Device> {
    gdk::Display::default()?.default_seat()?.keyboard()
}

impl Asking {
    pub fn open(app: &gtk::Application, question: Question, granted: Rc<Cell<bool>>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some(&question.title.replace('`', "")));
        look::layer(&window, Layer::Overlay, None);
        look::stay(&window);
        if keys_on_screen() {
            look::reserve(&window, false);
        }
        window.add_css_class("dialog");
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("card");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_size_request(wide(), -1);
        card.append(&words(&question.title, "question"));
        if !question.detail.is_empty() {
            card.append(&words(&question.detail, "rest"));
        }
        let field = Password::new(&t("Your password", &[]));
        field.widget().add_css_class("field");
        if !question.detail.is_empty() {
            let detail = question.detail.replace('`', "");
            field
                .widget()
                .update_property(&[gtk::accessible::Property::Description(&detail)]);
        }
        let mark = Mark::new(Status::Fail);
        mark.widget().add_css_class("chip");
        mark.widget().set_valign(gtk::Align::Center);
        mark.widget().set_visible(false);
        if let Some(word) = mark.widget().last_child() {
            word.set_visible(false);
        }
        let line = gtk::Label::new(None);
        line.add_css_class("help");
        line.set_xalign(0.0);
        line.set_wrap(true);
        line.set_hexpand(true);
        line.set_halign(gtk::Align::Start);
        let caps = chip(&t("Caps lock", &[]));
        caps.add_css_class("inverted");
        caps.set_visible(false);
        let layout = chip("");
        layout.add_css_class("whose");
        layout.set_visible(false);
        let back = gtk::Button::with_label(&t("Go back", &[]));
        let allow = gtk::Button::with_label(&t("Allow", &[]));
        allow.add_css_class("main");
        let (news, mut given) = mpsc::unbounded();
        let asking = Rc::new(Asking {
            app: app.clone(),
            window,
            card,
            question,
            who: Cell::new(0),
            field,
            mark,
            line,
            caps,
            layout,
            allow,
            helper: RefCell::default(),
            held: RefCell::default(),
            wanted: Cell::new(false),
            tried: Cell::new(false),
            error: RefCell::default(),
            later: RefCell::default(),
            kept: Cell::new(false),
            round: Cell::new(0),
            news,
            granted,
        });
        asking.fill(&back);
        asking.listen(&back);
        let here = Rc::downgrade(&asking);
        glib::spawn_future_local(async move {
            while let Some((round, heard)) = given.next().await {
                match here.upgrade() {
                    Some(asking) if asking.round.get() == round => asking.heard(heard),
                    Some(_) => {}
                    None => break,
                }
            }
        });
        asking.begin();
        asking.window.present();
        asking.field.focus();
        asking
    }

    fn fill(self: &Rc<Self>, back: &gtk::Button) {
        if self.question.people.len() > 1 {
            let names: Vec<&str> = self
                .question
                .people
                .iter()
                .map(|one| one.known_as())
                .collect();
            let people = gtk::DropDown::from_strings(&names);
            people.add_css_class("people");
            people.set_halign(gtk::Align::Start);
            people.update_property(&[gtk::accessible::Property::Label(&t("Who allows it", &[]))]);
            let here = Rc::downgrade(self);
            people.connect_selected_notify(move |people| {
                if let Some(asking) = here.upgrade() {
                    asking.who.set(people.selected() as usize);
                    asking.field.clear();
                    asking.say("", false);
                    asking.begin();
                    asking.field.focus();
                }
            });
            self.card.append(&people);
        }
        self.card.append(self.field.widget());
        let below = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        below.add_css_class("below");
        below.append(self.mark.widget());
        below.append(&self.line);
        below.append(&self.caps);
        below.append(&self.layout);
        self.card.append(&below);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        buttons.add_css_class("buttons");
        buttons.set_halign(gtk::Align::End);
        buttons.append(back);
        buttons.append(&self.allow);
        self.card.append(&buttons);
        let veil = gtk::Box::new(gtk::Orientation::Vertical, 0);
        veil.add_css_class("veil");
        let whole = gtk::Overlay::new();
        whole.set_child(Some(&veil));
        whole.add_overlay(&self.card);
        self.window.set_child(Some(&whole));
    }

    fn listen(self: &Rc<Self>, back: &gtk::Button) {
        let here = Rc::downgrade(self);
        self.field.on_enter(move |_| {
            if let Some(asking) = here.upgrade() {
                asking.submit();
            }
        });
        let here = Rc::downgrade(self);
        self.field.on_change(move |text| {
            if let Some(asking) = here.upgrade().filter(|_| !text.is_empty()) {
                asking.typed();
            }
        });
        let here = Rc::downgrade(self);
        self.allow.connect_clicked(move |_| {
            if let Some(asking) = here.upgrade() {
                asking.submit();
            }
        });
        let here = Rc::downgrade(self);
        back.connect_clicked(move |_| {
            if let Some(asking) = here.upgrade() {
                asking.app.quit();
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let here = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(asking) = here.upgrade() {
                asking.app.quit();
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);
        if let Some(keyboard) = capital() {
            self.follow(&keyboard);
            self.caps.set_visible(keyboard.is_caps_locked());
            let caps = self.caps.downgrade();
            keyboard.connect_caps_lock_state_notify(move |keyboard| {
                if let Some(caps) = caps.upgrade() {
                    caps.set_visible(keyboard.is_caps_locked());
                }
            });
        }
    }

    fn follow(self: &Rc<Self>, keyboard: &gdk::Device) {
        let show = |asking: &Asking, keyboard: &gdk::Device| {
            let name = layout(keyboard);
            asking.layout.set_text(name.as_deref().unwrap_or_default());
            asking.layout.set_visible(name.is_some());
        };
        show(self, keyboard);
        let here = Rc::downgrade(self);
        keyboard.connect_active_layout_index_notify(move |keyboard| {
            if let Some(asking) = here.upgrade() {
                show(&asking, keyboard);
            }
        });
        let here = Rc::downgrade(self);
        keyboard.connect_layout_names_notify(move |keyboard| {
            if let Some(asking) = here.upgrade() {
                show(&asking, keyboard);
            }
        });
    }

    fn say(&self, words: &str, wrong: bool) {
        self.line.set_text(words);
        self.mark.widget().set_visible(wrong);
        match wrong {
            true => self.line.add_css_class("wrong"),
            false => self.line.remove_css_class("wrong"),
        }
        if !words.is_empty() {
            let how = match wrong {
                true => gtk::AccessibleAnnouncementPriority::High,
                false => gtk::AccessibleAnnouncementPriority::Medium,
            };
            self.line.announce(words, how);
        }
    }

    fn begin(self: &Rc<Self>) {
        let round = self.round.get() + 1;
        self.round.set(round);
        self.wanted.set(false);
        self.tried.set(false);
        self.error.take();
        self.later.take();
        self.kept.set(false);
        self.held.take();
        self.open_to_words(true);
        let Some(person) = self.question.people.get(self.who.get()) else {
            return;
        };
        self.ask_for(&person.password());
        let news = self.news.clone();
        let tell = move |heard| drop(news.unbounded_send((round, heard)));
        match helper::start(&person.name, &self.question.cookie, tell) {
            Ok(helper) => drop(self.helper.replace(Some(helper))),
            Err(error) => {
                log::error(format_args!("polkit's helper can't start: {error}"));
                self.stuck();
            }
        }
    }

    fn open_to_words(&self, open: bool) {
        self.field.set_editable(open);
        self.allow.set_sensitive(open);
    }

    fn ask_for(&self, words: &str) {
        self.field.ask(words);
    }

    fn stuck(&self) {
        self.helper.take();
        self.open_to_words(false);
        self.say(&t("Passwords can't be checked now", &[]), true);
    }

    fn typed(&self) {
        if self.kept.replace(false) {
            if let Some((words, wrong)) = self.later.take() {
                self.say(&words, wrong);
            }
        }
    }

    fn nothing_typed(&self) {
        let now = (
            self.line.text().to_string(),
            self.mark.widget().is_visible(),
        );
        match self.kept.replace(true) {
            true => drop(self.later.borrow_mut().get_or_insert_default()),
            false => drop(self.later.replace(Some(now))),
        }
        self.say(&t("Nothing is typed yet", &[]), false);
        self.field.focus();
    }

    fn submit(self: &Rc<Self>) {
        if self.tried.get() || !self.allow.is_sensitive() {
            return;
        }
        if self.field.text().is_empty() {
            if self.wanted.get() {
                self.nothing_typed();
            }
            return;
        }
        self.tried.set(true);
        self.kept.set(false);
        self.open_to_words(false);
        self.say(&t("Checking…", &[]), false);
        let secret = Secret::new(self.field.text());
        match self.wanted.replace(false) {
            true => self.answer(&secret),
            false => drop(self.held.replace(Some(secret))),
        }
    }

    fn answer(&self, secret: &Secret) {
        self.error.take();
        let sent = self
            .helper
            .borrow_mut()
            .as_mut()
            .map(|helper| helper.answer(secret));
        if let Some(Err(error)) = sent {
            log::warn(format_args!("polkit's helper didn't listen: {error}"));
        }
    }

    fn heard(self: &Rc<Self>, heard: Heard) {
        match heard {
            Heard::Asks { words, hidden } => {
                if let Some(secret) = self.held.take() {
                    self.answer(&secret);
                    return;
                }
                self.wanted.set(true);
                let plain = words.trim_end_matches([':', ' ', '\u{a0}']);
                if !hidden || !plain.eq_ignore_ascii_case("password") {
                    self.ask_for(plain);
                }
                if self.tried.replace(false) {
                    self.field.clear();
                    self.open_to_words(true);
                    self.say("", false);
                }
            }
            Heard::Said { words, wrong } => {
                if wrong {
                    self.error.replace(Some(words.clone()));
                }
                match self.kept.get() {
                    true => drop(self.later.replace(Some((words, wrong)))),
                    false => self.say(&words, wrong),
                }
            }
            Heard::Ended { granted: true } => {
                self.granted.set(true);
                self.app.quit();
            }
            Heard::Ended { granted: false } if self.tried.get() => {
                let why = self.error.take();
                self.field.clear();
                self.begin();
                let why = why.unwrap_or_else(|| t("That password isn't right", &[]));
                self.say(&why, true);
                self.kept.set(true);
                self.field.focus();
                self.shake(0);
            }
            Heard::Ended { granted: false } => self.stuck(),
        }
    }

    fn shake(self: &Rc<Self>, step: usize) {
        for side in SIDES {
            self.card.remove_css_class(side);
        }
        if step == SHAKES || !moves() {
            return;
        }
        self.card.add_css_class(SIDES[step % SIDES.len()]);
        let here = Rc::downgrade(self);
        glib::timeout_add_local_once(SHAKE, move || {
            if let Some(asking) = here.upgrade() {
                asking.shake(step + 1);
            }
        });
    }
}
