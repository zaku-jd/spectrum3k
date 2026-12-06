#![allow(unsafe_op_in_unsafe_fn, unused_must_use)]
#![windows_subsystem = "windows"]

mod audio;
mod config;
mod preview_icons;
mod renderer;
mod spectrum;
mod taskbar;
mod tray;
mod ui;

use config::Settings;
use spectrum::{DISPLAY_VALUES, SpectrumInbox};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

struct Session {
    stop: Arc<AtomicBool>,
    audio: JoinHandle<()>,
    render: JoinHandle<()>,
}

impl Session {
    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.render.join();
        let _ = self.audio.join();
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();

    log::info!("Spectrum3K starting");

    let settings = Arc::new(Mutex::new(Settings::load()));
    let is_running = Arc::new(AtomicBool::new(false));
    let active = Rc::new(RefCell::new(None::<Session>));

    let shared_falloff = Arc::new(Mutex::new(renderer::SharedFalloff {
        falloff: vec![0i16; DISPLAY_VALUES],
        peaks: vec![0i16; DISPLAY_VALUES],
        taskbar_size: None,
    }));

    // Start audio + render
    let start = {
        let settings = settings.clone();
        let is_running = is_running.clone();
        let active = active.clone();
        let shared_falloff = shared_falloff.clone();

        move || {
            if active.borrow().is_some() {
                return;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let inbox = Arc::new(Mutex::new(SpectrumInbox::default()));
            let capture_inbox = inbox.clone();

            // Audio thread — sends directly to renderer
            let stop_a = stop.clone();
            let settings_a = settings.clone();
            let audio = std::thread::Builder::new()
                .name("audio-capture".into())
                .spawn(move || {
                    audio::audio_thread(capture_inbox, stop_a, settings_a);
                })
                .expect("Failed to spawn audio thread");

            // Render thread
            let stop_r = stop.clone();
            let settings_r = settings.clone();
            let sf = shared_falloff.clone();
            let render = std::thread::Builder::new()
                .name("renderer".into())
                .spawn(move || {
                    renderer::render_loop(inbox, settings_r, stop_r, sf);
                })
                .expect("Failed to spawn render thread");
            *active.borrow_mut() = Some(Session {
                stop,
                audio,
                render,
            });
            is_running.store(true, Ordering::Relaxed);
        }
    };

    let stop_fn = {
        let active = active.clone();
        let is_running = is_running.clone();
        let shared_falloff = shared_falloff.clone();
        move || {
            if let Some(session) = active.borrow_mut().take() {
                session.stop();
            }
            if let Ok(mut shared) = shared_falloff.lock() {
                shared.falloff.fill(0);
                shared.peaks.fill(0);
            }
            is_running.store(false, Ordering::Relaxed);
        }
    };

    // Auto-start
    start();

    // Run UI on main thread (message loop)
    ui::run_ui(
        settings.clone(),
        is_running.clone(),
        Box::new(start),
        Box::new(stop_fn),
        shared_falloff,
    );

    // Cleanup
    if let Some(session) = active.borrow_mut().take() {
        session.stop();
    }
    log::info!("Spectrum3K exiting");
}
