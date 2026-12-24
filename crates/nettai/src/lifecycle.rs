//! The app coming back after its system stopped it: a phone's app made active again (from the background, the app
//! switcher, a call's screen), or its sound given back after something else took it (a call, an alarm, Siri). Either
//! stops the sound's device, which the app then starts again (`audial::Output::resume`). Polled: [`resumed`] says it
//! once each time. On the desktop and in a browser it never happens.
//!
//! (The app kept going while a battle runs is `tayne::device::Awake`.)

#[cfg(target_os = "ios")]
mod ios;

use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the app came back since [`resumed`] last said so.
static CAME: AtomicBool = AtomicBool::new(false);

/// Whether the app came back since this was last asked. (On iOS the first call starts watching: from the main
/// thread, the window's.)
pub fn resumed() -> bool {
    #[cfg(target_os = "ios")]
    ios::watch();
    CAME.swap(false, Ordering::Relaxed)
}

/// The app came back: as iOS's notifications say, and Android's window in front again.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn came() {
    CAME.store(true, Ordering::Relaxed);
}
