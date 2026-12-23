//! Renders the screens of the root app on the desktop. The real screen code and the real interface
//! run with fixture states, and each scene of a scene file gives one PNG file.
// The preview has no TV, so some functions of the screen have no caller here.
#![allow(dead_code)]

slint::include_modules!();

#[path = "../../crates/tizenforge-root-ui/src/screen.rs"]
mod screen;

mod controls {
    pub fn play(_: tizenforge_system::UiSound) {}
}

use screen::{Key, Screen};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Scene {
    name: String,
    phase: String,
    error: String,
    sdb: String,
    loader: String,
    confirm: bool,
    keys: Vec<String>,
}

impl Scene {
    fn new(line: &str) -> Scene {
        let parts: Vec<&str> = line.split('|').map(str::trim).collect();
        let [name, settings, keys] = parts[..] else {
            panic!("the scene line needs three parts: {line}")
        };
        let mut scene = Scene {
            name: name.into(),
            phase: "checking".into(),
            error: String::new(),
            sdb: String::new(),
            loader: String::new(),
            confirm: false,
            keys: keys.split_whitespace().map(str::to_string).collect(),
        };
        for setting in settings
            .split(';')
            .map(str::trim)
            .filter(|word| !word.is_empty())
        {
            let (key, value) = setting.split_once(' ').unwrap_or((setting, ""));
            let value = value.trim().to_string();
            match key {
                "phase" => scene.phase = value,
                "error" => scene.error = value,
                "sdb" => scene.sdb = value,
                "loader" => scene.loader = value,
                "yes" => scene.confirm = true,
                _ => panic!("the setting {setting} is unknown"),
            }
        }
        scene
    }
}

struct Shown {
    ui: AppWindow,
    screen: Screen,
}

impl Shown {
    fn start(scene: &Scene, out: &Path) -> Shown {
        let root = out.join(".data").join(&scene.name).join("rootfs");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ui = AppWindow::new().unwrap();
        let mut screen = Screen::preview(ui.clone_strong(), "io.github.tizenforge.root", &root);
        screen.preview_state(
            &scene.phase,
            &scene.error,
            &scene.sdb,
            &scene.loader,
            scene.confirm,
        );
        ui.show().unwrap();
        Shown { ui, screen }
    }
}

struct Run {
    scenes: Vec<Scene>,
    out: PathBuf,
    scene: usize,
    step: usize,
    shown: Option<Shown>,
    wait: Instant,
}

impl Run {
    /// Does one step when the time of the step before it has passed.
    fn tick(&mut self) {
        if Instant::now() < self.wait {
            return;
        }
        let pause = |ms| Instant::now() + Duration::from_millis(ms);
        let Some(scene) = self.scenes.get(self.scene) else {
            slint::quit_event_loop().unwrap();
            return;
        };
        let Some(shown) = &mut self.shown else {
            self.shown = Some(Shown::start(scene, &self.out));
            self.step = 0;
            self.wait = pause(400);
            return;
        };
        let step = self.step;
        self.step += 1;
        if let Some(name) = scene.keys.get(step) {
            self.wait = pause(120);
            let key = match name.as_str() {
                "up" => Key::Up,
                "down" => Key::Down,
                "left" => Key::Left,
                "right" => Key::Right,
                "ok" => Key::Ok,
                "back" => Key::Back,
                _ => panic!("the key {name} is unknown"),
            };
            shown.screen.key(key, false);
        } else if step == scene.keys.len() {
            // Wait for the animations.
            self.wait = pause(500);
        } else {
            let file = self.out.join(format!("{}.png", scene.name));
            let picture = shown.ui.window().take_snapshot().unwrap();
            image::save_buffer(
                &file,
                picture.as_bytes(),
                picture.width(),
                picture.height(),
                image::ColorType::Rgba8,
            )
            .unwrap();
            println!("{}", file.display());
            shown.ui.hide().unwrap();
            self.shown = None;
            self.scene += 1;
        }
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let [_, scenes, out, only @ ..] = &arguments[..] else {
        eprintln!("use: root-preview <scene file> <out folder> [scene name...]");
        std::process::exit(2);
    };
    let scenes: Vec<Scene> = std::fs::read_to_string(scenes)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(Scene::new)
        .filter(|scene| only.is_empty() || only.contains(&scene.name))
        .collect();
    std::fs::create_dir_all(out).unwrap();
    let run = RefCell::new(Run {
        scenes,
        out: PathBuf::from(out),
        scene: 0,
        step: 0,
        shown: None,
        wait: Instant::now(),
    });
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(20), move || {
        run.borrow_mut().tick()
    });
    slint::run_event_loop_until_quit().unwrap();
}
