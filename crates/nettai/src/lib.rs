//! nettai: the app (docs/app.md). A main menu, Play (with the builds and Practice), Replays and Settings around a battle
//! played through nettai-frontend, in a Slint window whose UI is the nettai-ui crate.
//!
//! The window's rendering is the clock: before each frame is drawn the app runs (`App::frame`: the battle's
//! ticks due, its picture presented for that frame, the sound), and after it asks for the next frame, so it
//! runs at the display's rate. The keys come from the window's events before Slint sees them: the battle's by
//! where they are on the keyboard, timestamped; the menus' as the same few actions a gamepad's buttons are.
//!
//! `NETTAI_PLAY_STATS` prints what the battle's picture costs and how late it is, every two seconds;
//! `NETTAI_KEY_PROBE` presses the right arrow now and then to measure it; `NETTAI_WINDOW_PROBE` minimizes or
//! hides the window for a while; `NETTAI_TOUR=<folder>` walks every
//! screen and writes each to a PNG (`tour`: a build with the `tour` feature's alone).

#[cfg(target_os = "android")]
mod activity;
mod backgrounds;
mod battle;
mod builds;
mod control;
mod contents;
mod errors;
mod experimental;
mod games;
mod given;
mod http;
mod input;
mod lang;
mod lifecycle;
mod look;
mod music;
mod nav;
mod nearby;
// (Only a browser opens, places and closes the input over a field (shell.rs): elsewhere those no-ops go unused.)
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod page;
mod paths;
mod quit;
mod remix;
mod replays;
mod rulesets;
mod screens;
mod settings;
mod shell;
mod sound;
mod stage;
// (The screenshot pass is the `tour` feature's: a player's build has none of it. The tests compile it all the
// same, so that it keeps compiling.)
#[cfg(any(test, feature = "tour"))]
#[cfg_attr(not(feature = "tour"), allow(dead_code, unused_imports))]
mod tour;

use nav::{App as _, Rect};
use nettai_ui::AppWindow;
use shell::{App, NavInput};
use i_slint_backend_winit::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, RenderingState};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

thread_local! {
    /// The app's state, on the window's thread (work done on other threads comes back to it through the event
    /// loop: [`with_app`]).
    static APP: std::cell::OnceCell<Rc<RefCell<App>>> = const { std::cell::OnceCell::new() };
    /// What the UI said while the app was busy (a callback that came in the middle of one of the app's own
    /// calls): taken up at the next frame.
    static WAITING: RefCell<Vec<NavInput>> = const { RefCell::new(Vec::new()) };
    /// The files dropped on the window that the app hasn't been told of yet.
    static DROPPED: RefCell<Vec<std::path::PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Run `f` on the app's state, on the window's thread (from a closure given to
/// `slint::invoke_from_event_loop`).
pub(crate) fn with_app(f: impl FnOnce(&mut App)) {
    if let Some(app) = APP.with(|a| a.get().cloned()) {
        f(&mut app.borrow_mut());
    }
}

/// Once `work` is done (one of the system's dialogs, answered), `then` hears of it, on the window's thread.
pub(crate) fn when<T: 'static>(work: impl Future<Output = T> + 'static, then: impl FnOnce(&mut App, T) + 'static) {
    let started = slint::spawn_local(async move {
        let done = work.await;
        with_app(|app| then(app, done));
    });
    if let Err(why) = started {
        errors::log("waiting for a dialog", &why);
    }
}

/// Slint on winit, everywhere: the app hears winit's events before Slint does (`wire`), the same on every system.
/// The renderer is the build's femtovg (on OpenGL; on iOS on wgpu, with `unstable-wgpu-30`: nettai-ui's
/// Cargo.toml), which tells the app when it draws, its clock; Slint's software renderer doesn't, and the window says
/// so. On iOS femtovg is named: Slint's winit backend builds Skia there too and picks it first, and Skia panics when
/// the UI drops a component in its rendering notifier, where the app's frame runs. (`tour`: the screenshot pass's
/// window is never on the screen, and on macOS the pass has no icon in the Dock.)
#[cfg(not(target_os = "android"))]
fn select_backend(tour: bool) -> Result<(), slint::PlatformError> {
    let mut backend = slint::BackendSelector::new().backend_name("winit".into());
    #[cfg(target_os = "ios")]
    {
        backend = backend.renderer_name("femtovg-wgpu".into());
    }
    if tour {
        backend = backend.with_winit_window_attributes_hook(|a| a.with_active(false));
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            let mut events = winit::event_loop::EventLoop::with_user_event();
            events.with_activation_policy(ActivationPolicy::Accessory).with_activate_ignoring_other_apps(false);
            backend = backend.with_winit_event_loop_builder(events);
        }
    }
    backend.select()
}

/// The app: its window opened and its loop run (on the desktop till it ends; in the browser the page's loop runs
/// it, and this returns once it is started).
pub fn run() -> Result<(), slint::PlatformError> {
    let ran = open();
    // (A release build on Windows has no console: what stopped the app is told in the log.)
    if let Err(e) = &ran {
        errors::log("running the app", e);
    }
    ran
}

fn open() -> Result<(), slint::PlatformError> {
    // (Run by the installer or the updater, Velopack's hook does its part and the process ends here.)
    kickup::Startup::default().run();
    // (Before the engine's hook, which hands on every panic but the engine's.)
    errors::log_panics();
    // (An engine stop is the session's to report, as a value: kept out of the log and off stderr.)
    nettai_frontend::session::quiet_engine_panics();
    errors::catch_library_logs();
    errors::log("starting", &format_args!("nettai {} on {} {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH));
    let tour = std::env::var_os("NETTAI_TOUR").map(std::path::PathBuf::from);
    if cfg!(not(feature = "tour")) && tour.is_some() {
        eprintln!("nettai: this build has no screenshot pass (NETTAI_TOUR): build it with `--features tour`");
        std::process::exit(2);
    }
    #[cfg(not(target_os = "android"))]
    select_backend(tour.is_some())?;
    #[cfg(target_os = "android")]
    tayne::device::set_platform()?;
    lang::register_fonts();
    let ui = AppWindow::new()?;
    #[cfg(target_arch = "wasm32")]
    ui.global::<nettai_ui::Theme>().set_web(true);
    ui.global::<nettai_ui::Theme>().set_phone_app(cfg!(any(target_os = "ios", target_os = "android")));
    let app = Rc::new(RefCell::new(App::new(&ui, tour.is_some())));
    APP.with(|a| a.set(app.clone())).unwrap_or_else(|_| unreachable!("the app starts once"));
    wire(&ui, &app);
    // (In a browser the window is the page's whole, and follows it: the desktop's player sizes theirs.)
    let window = ui.as_weak();
    page::follow(move |width, height| {
        if let Some(ui) = window.upgrade() {
            ui.window().set_size(slint::LogicalSize::new(width, height));
        }
    });
    // (The browser's page hears files and folders dropped on it, the Legacy Collection's archives read out of a
    // folder; the desktop's window has its own events for them.)
    #[cfg(target_arch = "wasm32")]
    tayne::files::on_drop(&nettai_extract::source::ARCHIVES, |dropped| {
        for dropped in dropped {
            let kept = async move {
                match dropped {
                    tayne::files::Dropped::File(file) => given::files(vec![file]).await,
                    tayne::files::Dropped::Folder(folder) => given::folder(folder).await.map(|path| vec![path]),
                }
            };
            when(kept, |app, paths| match paths {
                Ok(paths) => app.dropped(&paths),
                Err(why) => errors::log("reading what was dropped", &why),
            });
        }
    });
    app.borrow_mut().start();
    quit::watch();

    // The clock: before each frame is drawn, the app's frame; after it, the next frame asked for.
    let (weak, state) = (ui.as_weak(), app.clone());
    ui.window()
        .set_rendering_notifier(move |s, _| match s {
            // (The app is busy only while one of the system's dialogs is up, which a screen opened and which
            // runs the window's loop itself: those frames are drawn as the last was.)
            RenderingState::BeforeRendering => {
                if let Ok(mut app) = state.try_borrow_mut() {
                    for input in WAITING.with(|w| std::mem::take(&mut *w.borrow_mut())) {
                        app.input(input);
                    }
                    app.frame(Instant::now());
                }
            }
            RenderingState::AfterRendering => {
                if let Ok(mut app) = state.try_borrow_mut() {
                    app.drawn();
                }
                if let Some(ui) = weak.upgrade() {
                    ui.window().request_redraw();
                }
            }
            _ => {}
        })
        .map_err(|e| slint::PlatformError::Other(format!("the window can't tell the app when it draws: {e:?}")))?;

    // The keys, before Slint's focus; what says the pointer was used.
    let state = app.clone();
    ui.window().on_winit_window_event(move |_, event| {
        use winit::event::WindowEvent;
        // (The browser starts the page's sound on a click or a key, and on nothing else.)
        #[cfg(target_arch = "wasm32")]
        if matches!(event, WindowEvent::KeyboardInput { .. } | WindowEvent::MouseInput { .. } | WindowEvent::Touch(_))
            && let Ok(app) = state.try_borrow()
        {
            app.shell.sound.resume();
        }
        match event {
            WindowEvent::KeyboardInput { event, .. } => {
                // (The app is busy only inside a call of its own that reached the window: the key is Slint's.)
                let Ok(mut app) = state.try_borrow_mut() else { return EventResult::Propagate };
                if app.key(event) { EventResult::PreventDefault } else { EventResult::Propagate }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                let held = modifiers.state();
                if let Ok(mut app) = state.try_borrow_mut() {
                    app.modifiers(held.shift_key(), held.control_key() || held.alt_key() || held.super_key());
                }
                EventResult::Propagate
            }
            WindowEvent::Ime(ime) => {
                let composing = match ime {
                    winit::event::Ime::Preedit(text, _) => Some(!text.is_empty()),
                    winit::event::Ime::Commit(_) | winit::event::Ime::Disabled => Some(false),
                    winit::event::Ime::Enabled => None,
                };
                if let (Some(composing), Ok(mut app)) = (composing, state.try_borrow_mut()) {
                    app.composing(composing);
                }
                EventResult::Propagate
            }
            // A finger: the on-screen pad's if it is on one of its buttons (each finger by itself, where Slint
            // follows one pointer), else Slint's, as a pointer.
            WindowEvent::Touch(touch) => {
                let Ok(mut app) = state.try_borrow_mut() else { return EventResult::Propagate };
                if app.touched(touch.id, touch.phase, touch.location.x, touch.location.y) {
                    EventResult::PreventDefault
                } else if app.pointer() {
                    EventResult::Propagate
                } else {
                    EventResult::PreventDefault
                }
            }
            WindowEvent::CursorMoved { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } => {
                let taken = state.try_borrow_mut().map_or(true, |mut app| app.pointer());
                if taken { EventResult::Propagate } else { EventResult::PreventDefault }
            }
            // (After Slint has taken the new size: the layout's scale is set from it.)
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                let state = state.clone();
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Ok(mut app) = state.try_borrow_mut() {
                        app.resized();
                    }
                });
                EventResult::Propagate
            }
            WindowEvent::Focused(false) => {
                if let Ok(mut app) = state.try_borrow_mut() {
                    app.unfocused();
                    // (An Android app's sound plays on in the background: it stops till the app is back.)
                    #[cfg(target_os = "android")]
                    app.shell.sound.pause();
                }
                EventResult::Propagate
            }
            // (Android's app back in front: its sound starts again, as the sound hears from `lifecycle`.)
            #[cfg(target_os = "android")]
            WindowEvent::Focused(true) => {
                lifecycle::came();
                EventResult::Propagate
            }
            // (`NETTAI_PLAY_STATS`: whether the system says the window is covered, for the clock's figures.)
            WindowEvent::Occluded(covered) => {
                if std::env::var_os("NETTAI_PLAY_STATS").is_some() {
                    eprintln!("window: the system says it is {}", if *covered { "covered" } else { "in view" });
                }
                EventResult::Propagate
            }
            // (Files dropped on the window are the screen's: builds' and saves, for a build of each, or replays. Each
            // comes as an event of its own: the screen hears them all at once.)
            WindowEvent::DroppedFile(path) => {
                let first = DROPPED.with(|d| {
                    let mut dropped = d.borrow_mut();
                    dropped.push(path.clone());
                    dropped.len() == 1
                });
                if first {
                    let state = state.clone();
                    // (After these events: the screen may open one of the system's windows.)
                    slint::Timer::single_shot(Duration::ZERO, move || {
                        let paths = DROPPED.with(|d| std::mem::take(&mut *d.borrow_mut()));
                        state.borrow_mut().dropped(&paths);
                    });
                }
                EventResult::Propagate
            }
            _ => EventResult::Propagate,
        }
    });

    // The clock when the window isn't drawn (minimized, hidden, covered): a timer runs the app's frame while a
    // battle or a link must go on, and asks for a redraw so the window's frames take over again when it shows.
    // (`NETTAI_NO_TIMER_CLOCK` leaves it out, to see what the window does alone.)
    let idle = slint::Timer::default();
    if std::env::var_os("NETTAI_NO_TIMER_CLOCK").is_none() {
        let (weak, state) = (ui.as_weak(), app.clone());
        idle.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || {
            let ran = state.try_borrow_mut().is_ok_and(|mut app| app.idle(Instant::now()));
            if ran && let Some(ui) = weak.upgrade() {
                ui.window().request_redraw();
            }
        });
    }
    if std::env::var_os("NETTAI_KEY_PROBE").is_some() {
        key_probe();
    }
    if let Ok(probe) = std::env::var("NETTAI_WINDOW_PROBE") {
        window_probe(&ui, &probe);
    }
    #[cfg(feature = "tour")]
    let pass = tour.map(|dir| tour::start(&ui, &app, dir));
    #[cfg(not(feature = "tour"))]
    let pass: Option<slint::Timer> = None;
    // (The pass draws its window itself, unseen: the loop runs without showing it.)
    #[cfg(not(target_os = "android"))]
    match pass {
        Some(_) => slint::run_event_loop_until_quit()?,
        None => ui.run()?,
    }
    #[cfg(target_os = "android")]
    activity::run(&ui)?;
    // (The screenshot pass found something cut or moved, or was ended before its walk was done.)
    #[cfg(feature = "tour")]
    tour::ended(quit::asked());
    #[cfg(feature = "tour")]
    if tour::failed() {
        std::process::exit(1);
    }
    Ok(())
}

/// `NETTAI_WINDOW_PROBE=<minimize|hide>:<after>:<for>`: the window minimized or hidden `after` seconds from the
/// start, and brought back `for` seconds later, each said on the terminal: with `NETTAI_PLAY_STATS`, what the
/// battle's clock does meanwhile.
fn window_probe(ui: &AppWindow, probe: &str) {
    let mut parts = probe.split(':');
    let what = parts.next().unwrap_or_default().to_string();
    let mut seconds = || parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(5);
    let (after, long) = (seconds(), seconds());
    let set = move |ui: &AppWindow, away: bool| {
        eprintln!("window probe: {}", if away { format!("{what} now") } else { "back".to_string() });
        i_slint_backend_winit::WinitWindowAccessor::with_winit_window(ui.window(), |w| match what.as_str() {
            "minimize" => w.set_minimized(away),
            _ => w.set_visible(!away),
        });
    };
    let (weak, away) = (ui.as_weak(), set.clone());
    slint::Timer::single_shot(Duration::from_secs(after), move || {
        if let Some(ui) = weak.upgrade() {
            away(&ui, true);
        }
    });
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_secs(after + long), move || {
        if let Some(ui) = weak.upgrade() {
            set(&ui, false);
        }
    });
}

/// `NETTAI_KEY_PROBE`: the right arrow pressed every 300 to 400 ms (at no particular point between two frames,
/// through the event loop as a key's event comes) and let go 100 ms later.
fn key_probe() {
    std::thread::spawn(|| {
        for i in 0u64.. {
            std::thread::sleep(Duration::from_micros(300_000 + i * 7_919 % 100_000));
            if slint::invoke_from_event_loop(|| with_app(|app| app.probe(true))).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
            if slint::invoke_from_event_loop(|| with_app(|app| app.probe(false))).is_err() {
                return;
            }
        }
    });
}

/// What the UI tells the app: where its controls are (the focus's registry), and what was clicked, stepped and
/// typed.
fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    nav::Nettai::connect(ui, app.borrow().shell.nav.registry());
    let nav = ui.global::<nettai_ui::Nav>();
    nav.on_scrolled(|| {});

    // What happened, to the app now, or at the next frame if it is in the middle of something.
    fn tell(app: &Rc<RefCell<App>>, input: NavInput) {
        match app.try_borrow_mut() {
            Ok(mut app) => app.input(input),
            Err(_) => WAITING.with(|w| w.borrow_mut().push(input)),
        }
    }
    let a = app.clone();
    nav.on_activate(move |id, index| tell(&a, NavInput::Activate(id, index)));
    let a = app.clone();
    nav.on_step(move |id, index, by| tell(&a, NavInput::Step(id, index, by)));
    let a = app.clone();
    nav.on_choose(move |id, index, choice| tell(&a, NavInput::Choose(id, index, choice)));
    let a = app.clone();
    ui.global::<nettai_ui::Switches>().on_chosen(move |id, index, choice| tell(&a, NavInput::Switch(id, index, choice)));
    screens::builds::folder::lay_out(&ui);
    // (A row dragged, or taken out: a choice of the screen's, the pointer's place in the window as x * 65536 + y.)
    let drag = ui.global::<nettai_ui::Drag>();
    let at = |x: f32, y: f32| x.max(0.0).round() as i32 * 65536 + y.max(0.0).round() as i32;
    let a = app.clone();
    drag.on_moved(move |_, from, x, y| tell(&a, NavInput::Choose(nettai_ui::Control::DragOver, from, at(x, y))));
    let a = app.clone();
    drag.on_dropped(move |_, from, x, y| tell(&a, NavInput::Choose(nettai_ui::Control::DragDrop, from, at(x, y))));
    let a = app.clone();
    drag.on_remove(move |_, row| tell(&a, NavInput::Choose(nettai_ui::Control::Remove, row, 0)));
    let a = app.clone();
    nav.on_point(move |id, index| tell(&a, NavInput::Point(id, index)));
    let a = app.clone();
    nav.on_hover(move |id, index, on| tell(&a, NavInput::Hover(id, index, on)));
    let a = app.clone();
    nav.on_edit_began(move |_, _, text| tell(&a, NavInput::EditBegan(text.into())));
    nav.on_edit_kept(|text| page::text_entry::keep(&text));
    let a = app.clone();
    nav.on_edited(move |_, _, text| tell(&a, NavInput::Edited(text.into())));
    let a = app.clone();
    nav.on_edit_done(move |_, _, text| tell(&a, NavInput::EditDone(text.into())));
    let a = app.clone();
    ui.global::<nettai_ui::Shell>().on_touch(move |bit, down| tell(&a, NavInput::Touch(bit, down)));
    let a = app.clone();
    ui.global::<nettai_ui::Shell>().on_pad_key(move |bit, x, y, w, h| tell(&a, NavInput::PadKey(bit, Rect { x, y, w, h })));
    let a = app.clone();
    ui.global::<nettai_ui::DeckView>().on_pointer(move |kind, button, x, y| tell(&a, NavInput::Deck { kind, button, x, y }));
    let a = app.clone();
    ui.global::<nettai_ui::Shell>().on_picture_pointer(move |kind, button, x, y| tell(&a, NavInput::Picture { kind, button, x, y }));
}
