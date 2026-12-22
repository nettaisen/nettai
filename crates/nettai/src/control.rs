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
            C::LibClose | C::LibDirection | C::LibDown | C::LibRegular | C::LibRemove | C::LibRows | C::LibSearch | C::LibSort | C::LibTag | C::LibUp => Part::Lib,
            C::LobbyChange | C::LobbyCustomTime | C::LobbyDelay | C::LobbyFirstTo | C::LobbyLeave | C::LobbyOpen | C::LobbyReady | C::LobbyRules | C::LobbyRuleset => Part::Lobby,
            C::MenuBack | C::MenuControls | C::MenuExit | C::MenuKeysPage | C::MenuKeysButton | C::MenuKeysKey | C::MenuLeave | C::MenuReset | C::MenuRestart | C::MenuResume | C::MenuRows | C::MenuRowsAdded | C::MenuRowsDummys | C::MenuRowsOption | C::MenuSetPage | C::MenuSetArena | C::MenuSetDelay | C::MenuSetEffects | C::MenuSetFill | C::MenuSetFullscreen | C::MenuSetHud | C::MenuSetLanguage | C::MenuSetMusic | C::MenuSetPicture | C::MenuSetSmooth | C::MenuSetText | C::MenuSettings => Part::Menu,
            C::NameCancel | C::NameConfirm | C::NameName | C::NameSave | C::NameVersion => Part::Name,
            C::PadMenu => Part::Pad,
            C::PickClose | C::PickGrid | C::PickGridCell | C::PickOption => Part::Pick,
            C::PlacesPage | C::PlacesPlace => Part::Places,
            C::ProgramsClose | C::ProgramsSearch => Part::Programs,
            C::ResultGo => Part::Result,
            C::RulesAll | C::RulesCategories | C::RulesCategory | C::RulesDelete | C::RulesDuplicate | C::RulesExport | C::RulesImport | C::RulesItems | C::RulesItemsAll | C::RulesItemsNone | C::RulesLimits | C::RulesLimitsKind | C::RulesLimitsNumber | C::RulesLimitsReset | C::RulesName | C::RulesNone | C::RulesPair | C::RulesPairKeys | C::RulesPairPrograms | C::RulesSearch | C::RulesSet | C::RulesTab | C::RulesVersions => Part::Rules,
            C::SetPage | C::SetAbout | C::SetArena | C::SetButton | C::SetDelay | C::SetEffects | C::SetFill | C::SetFolder | C::SetFullscreen | C::SetHud | C::SetKey | C::SetLanguage | C::SetMotion | C::SetMusic | C::SetName | C::SetPicture | C::SetReset | C::SetSmooth | C::SetText | C::SetUiScale | C::SetUpdates => Part::Set,
            C::SheetClose | C::SheetDelete | C::SheetExport | C::SheetFile | C::SheetMoveDown | C::SheetMoveUp | C::SheetNavi | C::SheetRemove | C::SheetText | C::SheetWatch | C::SheetWatchFrom | C::SheetWatchMore => Part::Sheet,
            C::SourceChoose => Part::Source,
            C::UpnextAutoplay | C::UpnextClose | C::UpnextNext | C::UpnextRow => Part::Upnext,
            C::WaitCancel | C::WaitCopy | C::WaitTrain => Part::Wait,
            _ => return None,
        })
    }

    fn page(self) -> Option<Control> {
        use Control as C;
        Some(match self {
            C::BuildsPage | C::BuildsSheet => C::BuildsPage,
            C::Form | C::FormsAll | C::FormsNone => C::Form,
            C::MenuKeysPage | C::MenuKeysButton | C::MenuKeysKey => C::MenuKeysPage,
            C::MenuRows | C::MenuRowsAdded | C::MenuRowsDummys | C::MenuRowsOption => C::MenuRows,
            C::MenuSetPage | C::MenuSetArena | C::MenuSetDelay | C::MenuSetEffects | C::MenuSetFill | C::MenuSetFullscreen | C::MenuSetHud | C::MenuSetLanguage | C::MenuSetMusic | C::MenuSetPicture | C::MenuSetSmooth | C::MenuSetText => C::MenuSetPage,
            C::Navi | C::NaviPick => C::Navi,
            C::PickGrid | C::PickGridCell => C::PickGrid,
            C::PlacesPage | C::PlacesPlace => C::PlacesPage,
            C::RulesItems | C::RulesItemsAll | C::RulesItemsNone => C::RulesItems,
            C::RulesLimits | C::RulesLimitsKind | C::RulesLimitsNumber | C::RulesLimitsReset => C::RulesLimits,
            C::RulesPair | C::RulesPairKeys | C::RulesPairPrograms => C::RulesPair,
            C::SetPage | C::SetAbout | C::SetArena | C::SetButton | C::SetDelay | C::SetEffects | C::SetFill | C::SetFolder | C::SetFullscreen | C::SetHud | C::SetKey | C::SetLanguage | C::SetMotion | C::SetMusic | C::SetName | C::SetPicture | C::SetReset | C::SetSmooth | C::SetText | C::SetUiScale | C::SetUpdates => C::SetPage,
            C::SheetNavi => C::SheetNavi,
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
