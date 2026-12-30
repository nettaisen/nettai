//! What a control ([`Control`], `ui/nav.slint`'s) belongs to: the group its kind opens over a screen in (a menu,
//! a library, a sheet: [`Part`]), and the scrolling page it is on.

use nettai_ui::Control;

/// A group of controls: what opens over a screen and holds the keys while it is open ([`crate::nav::Nav::open`]),
/// and the parts of a screen its module asks about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Boxes,
    Builds,
    Change,
    Dialog,
    Direct,
    Export,
    Lib,
    Lobby,
    Menu,
    Name,
    Pad,
    Pick,
    Places,
    Programs,
    Result,
    Rules,
    Set,
    Sheet,
    Source,
    Upnext,
    View,
    Wait,
}

/// What a control belongs to.
pub trait ControlExt {
    /// Its group, if it is in one.
    fn part(self) -> Option<Part>;
    /// The scrolling page it is on, if it is on one (and there is that page now: [`crate::nav::Registry`]).
    fn page(self) -> Option<Control>;
    /// Which of the code's boxes it is.
    fn code_box(self) -> Option<usize>;
    /// The control of the list's row a phone's sheet stands for (`SheetWatch`: `Watch`); itself, if it is no
    /// sheet's.
    fn off_sheet(self) -> Control;
    /// The lobby's control one of the practice menu's stands for, while the other player is waited for; itself, if
    /// it stands for none.
    fn off_wait(self) -> Control;
    /// The Settings screen's control one of a battle's menu's stands for (`ui/screens/settings.slint`'s `SettingsRows`);
    /// itself, if it stands for none.
    fn off_menu(self) -> Control;
    /// Whether it is the wait's own over its practice battle, on the banner or in the menu.
    fn of_wait(self) -> bool;
}

impl ControlExt for Control {
    fn part(self) -> Option<Part> {
        use Control as C;
        Some(match self {
            C::Boxes0 | C::Boxes1 | C::Boxes2 | C::Boxes3 | C::Boxes4 | C::Boxes5 | C::BoxesCancel | C::BoxesJoin => Part::Boxes,
            C::BuildsPage | C::BuildsSheet => Part::Builds,
            C::ChangeBuilds | C::ChangeCancel => Part::Change,
            C::DialogButton => Part::Dialog,
            C::DirectAddress | C::DirectCancel | C::DirectConnect | C::DirectCopy | C::DirectHost => Part::Direct,
            C::ExportCancel | C::ExportEndHere | C::ExportGo | C::ExportHandle | C::ExportHandleDone | C::ExportPart | C::ExportPath | C::ExportSides | C::ExportSize | C::ExportStartHere | C::ExportView => Part::Export,
            C::LibClose | C::LibDirection | C::LibDown | C::LibJump | C::LibNavis | C::LibRegular | C::LibRemove | C::LibRows | C::LibSearch | C::LibSort | C::LibTag | C::LibUp => Part::Lib,
            C::LobbyChange | C::LobbyCustomTime | C::LobbyDelay | C::LobbyFirstTo | C::LobbyLeave | C::LobbyOpen | C::LobbyReady | C::LobbyRules | C::LobbyRuleset | C::LobbyView => Part::Lobby,
            C::MenuBack | C::MenuControls | C::MenuExit | C::MenuKeysPage | C::MenuKeysBinding | C::MenuLeave | C::MenuRedeal | C::MenuReset | C::MenuRestart | C::MenuResume | C::MenuRows | C::MenuRowsAdded | C::MenuRowsOption | C::MenuRowsSecond | C::MenuSetPage | C::MenuSetName | C::MenuSetUpdates | C::MenuSetUiScale | C::MenuSetMotion | C::MenuSetDeck | C::MenuSetDsMusic | C::MenuSetChips | C::MenuSetDelay | C::MenuSetEffects | C::MenuSetFill | C::MenuSetFullscreen | C::MenuSetHud | C::MenuSetLanguage | C::MenuSetMusic | C::MenuSetPerspective | C::MenuSetPicture | C::MenuSetSmooth | C::MenuSetText | C::MenuSetPointer | C::MenuSettings | C::MenuTab | C::MenuWaitCopy | C::MenuWaitCustomTime | C::MenuWaitDelay | C::MenuWaitFirstTo | C::MenuWaitOpen | C::MenuWaitRules | C::MenuWaitRuleset => Part::Menu,
            C::NameCancel | C::NameConfirm | C::NameName | C::NameSave | C::NameVersion => Part::Name,
            C::PadMenu => Part::Pad,
            C::PickClose | C::PickGrid | C::PickGridCell | C::PickOption => Part::Pick,
            C::PlacesPage | C::PlacesPlace => Part::Places,
            C::Programs | C::ProgramsClose | C::ProgramsDirection | C::ProgramsSearch | C::ProgramsSort => Part::Programs,
            C::ResultGo => Part::Result,
            C::RulesAll | C::RulesCategories | C::RulesCategory | C::RulesDelete | C::RulesDuplicate | C::RulesExport | C::RulesImport | C::RulesItems | C::RulesItemsAll | C::RulesItemsNone | C::RulesLimits | C::RulesLimitsKind | C::RulesLimitsNumber | C::RulesLimitsReset | C::RulesName | C::RulesNone | C::RulesPair | C::RulesPairKeys | C::RulesPairPrograms | C::RulesSearch | C::RulesSet | C::RulesTab | C::RulesVersions => Part::Rules,
            C::SetPage | C::SetAbout | C::SetBinding | C::SetChips | C::SetDeck | C::SetDelay | C::SetDsMusic | C::SetEffects | C::SetFill | C::SetFolder | C::SetFullscreen | C::SetHud | C::SetLanguage | C::SetMotion | C::SetMusic | C::SetName | C::SetPerspective | C::SetPicture | C::SetPointer | C::SetReset | C::SetSmooth | C::SetText | C::SetUiScale | C::SetUpdates => Part::Set,
            C::SheetClose | C::SheetDelete | C::SheetExport | C::SheetFile | C::SheetMoveDown | C::SheetMoveUp | C::SheetNavi | C::SheetRemove | C::SheetText | C::SheetWatch | C::SheetWatchFrom | C::SheetWatchMore => Part::Sheet,
            C::SourceChoose => Part::Source,
            C::UpnextAutoplay | C::UpnextClose | C::UpnextNext | C::UpnextRow => Part::Upnext,
            C::ViewClose => Part::View,
            C::WaitCancel | C::WaitCopy | C::WaitTrain => Part::Wait,
            _ => return None,
        })
    }

    fn page(self) -> Option<Control> {
        use Control as C;
        Some(match self {
            C::BuildsPage | C::BuildsSheet => C::BuildsPage,
            C::Form | C::FormsAll | C::FormsNone => C::Form,
            C::MenuKeysPage | C::MenuKeysBinding | C::MenuSetPointer => C::MenuKeysPage,
            C::MenuRows | C::MenuRowsAdded | C::MenuRowsOption | C::MenuRowsSecond => C::MenuRows,
            C::MenuSetPage | C::MenuSetName | C::MenuSetUpdates | C::MenuSetUiScale | C::MenuSetMotion | C::MenuSetDeck | C::MenuSetDsMusic | C::MenuSetChips | C::MenuSetDelay | C::MenuSetEffects | C::MenuSetFill | C::MenuSetFullscreen | C::MenuSetHud | C::MenuSetLanguage | C::MenuSetMusic | C::MenuSetPerspective | C::MenuSetPicture | C::MenuSetSmooth | C::MenuSetText => C::MenuSetPage,
            C::Navi | C::NaviPick => C::Navi,
            C::PickGrid | C::PickGridCell => C::PickGrid,
            C::PlacesPage | C::PlacesPlace => C::PlacesPage,
            C::RulesItems | C::RulesItemsAll | C::RulesItemsNone => C::RulesItems,
            C::RulesLimits | C::RulesLimitsKind | C::RulesLimitsNumber | C::RulesLimitsReset => C::RulesLimits,
            C::RulesPair | C::RulesPairKeys | C::RulesPairPrograms => C::RulesPair,
            C::SetPage | C::SetAbout | C::SetBinding | C::SetChips | C::SetDeck | C::SetDelay | C::SetDsMusic | C::SetEffects | C::SetFill | C::SetFolder | C::SetFullscreen | C::SetHud | C::SetLanguage | C::SetMotion | C::SetMusic | C::SetName | C::SetPerspective | C::SetPicture | C::SetPointer | C::SetReset | C::SetSmooth | C::SetText | C::SetUiScale | C::SetUpdates => C::SetPage,
            C::SheetNavi => C::SheetNavi,
            C::Slots => C::Slots,
            _ => return None,
        })
    }

    fn code_box(self) -> Option<usize> {
        CODE_BOXES.iter().position(|c| *c == self)
    }

    fn off_sheet(self) -> Control {
        use Control as C;
        match self {
            C::SheetDelete => C::Delete,
            C::SheetExport => C::Export,
            C::SheetFile => C::File,
            C::SheetMoveDown => C::MoveDown,
            C::SheetMoveUp => C::MoveUp,
            C::SheetNavi => C::Navi,
            C::SheetRemove => C::Remove,
            C::SheetText => C::Text,
            C::SheetWatch => C::Watch,
            C::SheetWatchFrom => C::WatchFrom,
            C::SheetWatchMore => C::WatchMore,
            other => other,
        }
    }

    fn off_wait(self) -> Control {
        use Control as C;
        match self {
            C::MenuWaitCopy => C::WaitCopy,
            C::MenuWaitCustomTime => C::LobbyCustomTime,
            C::MenuWaitDelay => C::LobbyDelay,
            C::MenuWaitFirstTo => C::LobbyFirstTo,
            C::MenuWaitOpen => C::LobbyOpen,
            C::MenuWaitRules => C::LobbyRules,
            C::MenuWaitRuleset => C::LobbyRuleset,
            other => other,
        }
    }

    fn off_menu(self) -> Control {
        use Control as C;
        match self {
            C::MenuSetChips => C::SetChips,
            C::MenuSetDeck => C::SetDeck,
            C::MenuSetDelay => C::SetDelay,
            C::MenuSetDsMusic => C::SetDsMusic,
            C::MenuSetEffects => C::SetEffects,
            C::MenuSetFill => C::SetFill,
            C::MenuSetFullscreen => C::SetFullscreen,
            C::MenuSetHud => C::SetHud,
            C::MenuSetLanguage => C::SetLanguage,
            C::MenuSetMotion => C::SetMotion,
            C::MenuSetMusic => C::SetMusic,
            C::MenuSetName => C::SetName,
            C::MenuSetPerspective => C::SetPerspective,
            C::MenuSetPicture => C::SetPicture,
            C::MenuSetPointer => C::SetPointer,
            C::MenuSetSmooth => C::SetSmooth,
            C::MenuSetText => C::SetText,
            C::MenuSetUiScale => C::SetUiScale,
            C::MenuSetUpdates => C::SetUpdates,
            other => other,
        }
    }

    fn of_wait(self) -> bool {
        self.off_wait() != self || self.part() == Some(Part::Wait)
    }
}

/// The code's boxes, in order.
pub const CODE_BOXES: [Control; 6] = [
    Control::Boxes0,
    Control::Boxes1,
    Control::Boxes2,
    Control::Boxes3,
    Control::Boxes4,
    Control::Boxes5,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The wait's controls in the practice menu are the menu's to the keys and stand for the lobby's own; they and the
    /// banner's are the wait's, and the menu's others and the lobby's are not.
    #[test]
    fn the_waits_controls() {
        for id in [Control::MenuWaitCopy, Control::MenuWaitCustomTime, Control::MenuWaitDelay, Control::MenuWaitFirstTo, Control::MenuWaitOpen, Control::MenuWaitRules, Control::MenuWaitRuleset] {
            assert_eq!(id.part(), Some(Part::Menu), "{id:?}");
            assert!(matches!(id.off_wait().part(), Some(Part::Lobby | Part::Wait)), "{id:?}");
            assert!(id.of_wait(), "{id:?}");
        }
        assert!(Control::WaitCopy.of_wait());
        for id in [Control::MenuExit, Control::MenuRows, Control::MenuResume, Control::LobbyReady] {
            assert!(!id.of_wait() && id.off_wait() == id, "{id:?}");
        }
    }
}
