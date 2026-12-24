//! The app on Android (docs/app.md §7): the library the APK's activity loads (`libnettai.so`, this crate's library
//! built as one: packaging/android/package.sh; the manifest's `android.app.lib_name`; the activity is tayne's, made the
//! app's: android/nettai/app/NettaiActivity.kt), whose [`android_main`] android-activity calls on a thread of its own
//! once the activity is made; and the safe area it hands over. The window on it, and what its keyboard types, is
//! `tayne::device`. android-activity puts what the app writes to stdout and stderr on logcat (tagged
//! RustStdoutStderr), and a panic of this thread too (RustPanic).

use nettai_ui::AppWindow;
use slint::ComponentHandle;
use tayne::device::{AndroidApp, Insets};

/// The app, under tokio as the desktop's `main` runs it (main.rs), on this thread, which runs the activity's event
/// loop (winit's, through Slint) till the activity is gone. First the activity is kept (the window's loop is made on
/// it, and the calls into Java go through it), and the certificate verifier given it.
#[unsafe(no_mangle)]
fn android_main(activity: AndroidApp) {
    tayne::device::attach(activity);
    let verifier = tayne::device::java(|env, activity| {
        let context = env.new_local_ref(activity)?;
        rustls_platform_verifier::android::init_with_env(env, context)
    });
    if let Err(why) = verifier {
        eprintln!("nettai: setting up the certificate verifier: {why}");
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build() {
        Ok(runtime) => runtime,
        Err(why) => return eprintln!("nettai: starting tokio: {why}"),
    };
    if let Err(why) = runtime.block_on(async { tokio::task::block_in_place(crate::run) }) {
        eprintln!("nettai: the app stopped: {why}");
    }
}

/// The app's window shown and its loop run, till the app quits (`slint::quit_event_loop`): the window hidden while
/// the app is in the background doesn't end it.
pub(crate) fn run(ui: &AppWindow) -> Result<(), slint::PlatformError> {
    tayne::device::set_window(ui);
    ui.show()?;
    slint::run_event_loop_until_quit()?;
    ui.hide()
}

/// The safe area's insets into the UI (`safe-left` and the rest, Slint's `safe-area-insets` on the other systems,
/// which Slint's winit backend leaves empty on Android): how far the system bars and cutouts reach into the window,
/// which the activity hands over. The window is the whole screen, under the bars (GameActivity's content rect is all
/// of it). Android changes them without a word from winit (as the phone turns, a little after the window's new size),
/// so they are read at each frame; they are nothing till Android first says.
pub(crate) fn safe_area(ui: &AppWindow) {
    let Some(Insets { left, top, right, bottom, .. }) = tayne::device::insets() else { return };
    // (In the UI's units as they are now: Slint's scale is the system's times the unit.)
    let factor = ui.window().scale_factor();
    let edge = |pixels: i32| pixels.max(0) as f32 / factor;
    ui.set_safe_left(edge(left));
    ui.set_safe_top(edge(top));
    ui.set_safe_right(edge(right));
    ui.set_safe_bottom(edge(bottom));
}
