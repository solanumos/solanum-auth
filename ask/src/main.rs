mod helper;
mod question;
mod window;

use std::cell::{Cell, RefCell};
use std::process::ExitCode;
use std::rc::Rc;

use solanum_common::look::gtk::gio::ApplicationFlags;
use solanum_common::look::gtk::prelude::*;
use solanum_common::look::gtk::{self, glib};
use solanum_common::{log, look, words};

use question::Question;
use window::Asking;

const ID: &str = "org.solanumos.Password";
const RENDERER: &str = "GSK_RENDERER";
const DISMISSED: u8 = 1;
const FAILED: u8 = 2;

fn main() -> ExitCode {
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0);
        if std::env::var_os(RENDERER).is_none() {
            std::env::set_var(RENDERER, "cairo");
        }
    }
    log::start("solanum-password");
    words::start("auth");
    let question = match Question::read(std::io::stdin().lock()) {
        Ok(question) => question,
        Err(error) => {
            log::error(format_args!("there's no question to ask: {error}"));
            return ExitCode::from(FAILED);
        }
    };
    if let Err(error) = gtk::init() {
        log::error(format_args!("the question can't be shown: {error}"));
        return ExitCode::from(FAILED);
    }
    let app = gtk::Application::builder()
        .application_id(ID)
        .flags(ApplicationFlags::NON_UNIQUE)
        .build();
    look::start(&app, "password");
    let granted = Rc::new(Cell::new(false));
    let question = RefCell::new(Some(question));
    let open: Rc<RefCell<Option<Rc<Asking>>>> = Rc::default();
    let (held, result) = (Rc::clone(&open), Rc::clone(&granted));
    app.connect_activate(move |app| {
        if let Some(question) = question.take() {
            *held.borrow_mut() = Some(Asking::open(app, question, Rc::clone(&result)));
        }
    });
    let ended = app.run_with_args::<&str>(&[]);
    open.take();
    match (granted.get(), ended) {
        (true, _) => ExitCode::SUCCESS,
        (false, glib::ExitCode::SUCCESS) => ExitCode::from(DISMISSED),
        _ => ExitCode::from(FAILED),
    }
}
