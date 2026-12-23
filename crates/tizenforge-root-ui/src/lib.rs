//! The TizenForge Root app screen. It installs and removes the root boot hook.

// Slint generates todo! for component embedding, which this app does not use.
#![allow(clippy::todo)]

use screen::{Key, Screen};
use slint::platform::Key as SlintKey;
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::error::Error;
use tizenforge_app::{Application, Event};

mod controls;
mod screen;

slint::include_modules!();
tizenforge_app::app_main!(main);

const FONTS: [&str; 3] = [
    "LexendDeca-Regular.ttf",
    "LexendDeca-SemiBold.ttf",
    "JetBrainsMono-SemiBold.ttf",
];

thread_local! {
    static SCREEN: RefCell<Option<Screen>> = const { RefCell::new(None) };
}

/// Runs `f` with the screen on the thread of the event loop.
fn with(f: impl FnOnce(&mut Screen)) {
    SCREEN.with_borrow_mut(|screen| {
        if let Some(screen) = screen {
            f(screen);
        }
    });
}

fn key(text: &str) -> Option<Key> {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    [
        (SlintKey::UpArrow, Key::Up),
        (SlintKey::DownArrow, Key::Down),
        (SlintKey::LeftArrow, Key::Left),
        (SlintKey::RightArrow, Key::Right),
        (SlintKey::Return, Key::Ok),
        (SlintKey::Escape, Key::Back),
    ]
    .into_iter()
    .find_map(|(k, key)| (char::from(k) == c).then_some(key))
}

fn main(app: &Application) -> Result<(), Box<dyn Error>> {
    let directories = app.directory_info();
    let fonts = FONTS.map(|name| {
        directories
            .resource
            .join("fonts")
            .join(name)
            .display()
            .to_string()
    });
    // SAFETY: no other thread of this process reads or writes the environment yet.
    unsafe { std::env::set_var("SLINT_FONT_PATH", fonts.join(":")) };
    tizenforge_slint::init(app)?;
    let ui = AppWindow::new()?;
    ui.on_key(|text, repeat| {
        if let Some(key) = key(&text) {
            with(|screen| screen.key(key, repeat));
        }
    });
    let package = app.package_id().to_string();
    let data_dir = app.directory_info().data;
    SCREEN.set(Some(Screen::new(ui.clone_strong(), &package, data_dir)));
    tizenforge_slint::on_app_event(|event| {
        if matches!(event, Event::Resume) {
            with(Screen::refresh);
        }
    });
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, screen::STEP, || with(Screen::tick));
    ui.run()?;
    SCREEN.set(None);
    Ok(())
}
