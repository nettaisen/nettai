//! Before version 1.0 the app says as it starts that it is experimental and may change: once, and again on each new
//! minor version, the ones that may end what was kept (replays, builds) or part players online. From 1.0 on it says
//! nothing.

use crate::shell::{Dialog, Shell, button};
use nettai_ui::ButtonKind;
use slint::ComponentHandle;

pub const DIALOG: &str = "experimental";

/// Where the settings remember the version it was last read on.
const READ: &str = "experimental";

/// `version`'s major and minor, where it is to be warned of; none: it is 1.0 or later.
fn line(version: &str) -> Option<&str> {
    let (line, _patch) = version.rsplit_once('.')?;
    line.starts_with("0.").then_some(line)
}

/// Whether the player is yet to read the warning on this version.
pub fn unread(shell: &Shell) -> bool {
    line(env!("CARGO_PKG_VERSION")).is_some_and(|line| shell.settings.remembered.get(READ).is_none_or(|read| read != line))
}

pub fn ask(shell: &mut Shell) {
    let ui = shell.ui();
    let words = ui.global::<nettai_ui::ExperimentalWords>();
    let message = format!("{}\n\n{}", words.get_changes(), words.get_breaks());
    let buttons = vec![button(&words.get_go_on(), ButtonKind::Main)];
    shell.open_dialog(Dialog { tag: DIALOG, title: words.get_title().into(), message, buttons, focus: 0, cancel: 0 }, None, false);
}

/// The player read it.
pub fn read(shell: &mut Shell) {
    if let Some(line) = line(env!("CARGO_PKG_VERSION")) {
        shell.settings.remembered.insert(READ.into(), line.into());
        shell.save_settings();
    }
}

#[cfg(test)]
mod tests {
    use super::line;

    /// A patch is the same version to the warning, a minor another, and 1.0 has none.
    #[test]
    fn it_is_for_each_minor_before_one() {
        assert_eq!(line("0.34.11"), Some("0.34"));
        assert_eq!(line("0.35.0"), Some("0.35"));
        assert_eq!(line("1.0.0"), None);
        assert_eq!(line("10.2.3"), None);
    }
}
