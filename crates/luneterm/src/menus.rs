//! The app's menus (plan M10 step 6): the `⋯` app menu, the terminal's context menu and the tab's
//! context menu, as plain data (what rows, which action each picks, which shortcut hint it shows)
//! that the renderer turns into the toolkit's menu. The tab strip owns no menu since luneui-rs
//! 0.3.0: it reports the right-click and the app opens [`MenuKind::Tab`], whose picks act on the
//! tab it was opened on ([`tab_op`]). The toolkit has no submenu: the tab menu's `Add Tab to
//! Group` row is picked like any other, and the app draws [`MenuKind::AddToGroup`] over the tab
//! menu, which stays open, beside it ([`submenu_place`]). What a frame's reports of the two come
//! to is [`menu_step`].

use lune_ui::color::Rgba;
use lune_ui::icon;
use lune_ui::paint::Rect;
use lune_ui::strings::StringTable;
use lune_ui::widgets::menu::{
    MenuItem, MenuItemExtras, MenuLine, MenuMark, MenuPlace, MenuResponse, MenuRow,
};
use lune_ui::widgets::popover::{PlaceAlign, Side};

use crate::groups::GroupId;
use crate::input::{AppCommand, AppShortcuts};
use crate::pane;
use crate::profiles::{MARK_INK, Profiles, mark_letter};
use crate::tabs::TabId;

/// What a picked row asks of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    NewTab,
    /// A new shell tab in a new group (the group editor asks for its name and colour).
    NewTabGroup,
    Close,
    CloseOthers,
    CloseAll,
    Rename,
    Duplicate,
    CopyCwd,
    /// The tab menu's row that opens the submenu of groups the tab can join.
    AddToGroupMenu,
    /// Put the menu's tab into a new group (through the group editor).
    AddToNewGroup,
    /// Put the menu's tab into this open group.
    AddToGroup(GroupId),
    RemoveFromGroup,
    /// Rename or recolour the menu's group.
    EditGroup,
    /// Close every tab of the menu's group, after asking.
    CloseGroup,
    NewTabInGroup,
    /// The app menu's row that opens the submenu of profiles.
    NewTabInProfileMenu,
    /// Open the New Profile dialog.
    NewProfile,
    /// Open Settings on the Profiles page.
    ManageProfiles,
    /// A new tab in the profile at this position (1 is Default, the list follows; D14, D15).
    NewTabIn(usize),
    CollapseGroup,
    ExpandGroup,
    /// Drop the group and keep its tabs.
    Ungroup,
    /// Show the side pane (the saved choice).
    ShowSidePane,
    /// Hide the side pane: the top bar.
    HideSidePane,
    Settings,
    About,
    Copy,
    Paste,
    SelectAll,
    Clear,
}

impl MenuAction {
    /// The app shortcut bound to this action, when one is (D13 and M9's): the hint shows only
    /// for these.
    pub fn shortcut(self) -> Option<AppCommand> {
        match self {
            MenuAction::NewTab => Some(AppCommand::NewTab),
            MenuAction::Close => Some(AppCommand::CloseTab),
            MenuAction::Settings => Some(AppCommand::Settings),
            MenuAction::ShowSidePane | MenuAction::HideSidePane => Some(AppCommand::TogglePane),
            MenuAction::Copy => Some(AppCommand::Copy),
            MenuAction::Paste => Some(AppCommand::Paste),
            MenuAction::NewTabIn(n) => Some(AppCommand::NewTabInProfile(n)),
            _ => None,
        }
    }

    /// The string of the row's text; `None` for a row that shows a group's name.
    fn key(self) -> Option<&'static str> {
        Some(match self {
            MenuAction::NewTab => "menu.newTab",
            MenuAction::NewTabGroup => "menu.newTabGroup",
            MenuAction::AddToGroupMenu => "menu.addToGroupMenu",
            MenuAction::AddToNewGroup => "menu.newGroup",
            MenuAction::AddToGroup(_) | MenuAction::NewTabIn(_) => return None,
            MenuAction::NewTabInProfileMenu => "menu.newTabInProfile",
            MenuAction::NewProfile => "menu.newProfile",
            MenuAction::ManageProfiles => "menu.manageProfiles",
            MenuAction::RemoveFromGroup => "menu.removeFromGroup",
            MenuAction::EditGroup => "menu.editGroup",
            MenuAction::CloseGroup => "menu.closeGroup",
            MenuAction::NewTabInGroup => "menu.newTabInGroup",
            MenuAction::CollapseGroup => "menu.collapseGroup",
            MenuAction::ExpandGroup => "menu.expandGroup",
            MenuAction::Ungroup => "menu.ungroup",
            MenuAction::Close => "menu.close",
            MenuAction::CloseOthers => "menu.closeOthers",
            MenuAction::CloseAll => "menu.closeAll",
            MenuAction::Rename => "menu.rename",
            MenuAction::Duplicate => "menu.duplicate",
            MenuAction::CopyCwd => "menu.copyCwd",
            MenuAction::ShowSidePane => "menu.showSidePane",
            MenuAction::HideSidePane => "menu.hideSidePane",
            MenuAction::Settings => "menu.settings",
            MenuAction::About => "menu.about",
            MenuAction::Copy => "menu.copy",
            MenuAction::Paste => "menu.paste",
            MenuAction::SelectAll => "menu.selectAll",
            MenuAction::Clear => "menu.clear",
        })
    }

    /// The row's icon. Within one menu no two rows show the same icon (a test checks it); the
    /// codicon names are those of the Nerd icons in RznMono, the mono font the toolkit draws icons with.
    /// The rows that join a tab to a named group have none: there is one per group.
    fn glyph(self) -> Option<&'static str> {
        match self {
            MenuAction::NewTab | MenuAction::NewTabInGroup => Some(icon::ADD),
            MenuAction::NewTabGroup | MenuAction::AddToGroupMenu | MenuAction::AddToNewGroup => {
                Some(ICON_GROUP)
            }
            MenuAction::AddToGroup(_)
            | MenuAction::NewTabIn(_)
            | MenuAction::NewProfile
            | MenuAction::ManageProfiles => None,
            MenuAction::NewTabInProfileMenu => Some(icon::ACCOUNT),
            MenuAction::RemoveFromGroup | MenuAction::Ungroup => Some(ICON_UNGROUP),
            MenuAction::EditGroup => Some(ICON_SYMBOL_COLOR),
            MenuAction::CloseGroup => Some(ICON_TRASH),
            MenuAction::CollapseGroup => Some(ICON_COLLAPSE_ALL),
            MenuAction::ExpandGroup => Some(ICON_EXPAND_ALL),
            MenuAction::Close => Some(icon::CLOSE),
            MenuAction::CloseOthers => Some(icon::CLOSE_ALL),
            MenuAction::CloseAll | MenuAction::Clear => Some(icon::CLEAR_ALL),
            MenuAction::Rename => Some(icon::EDIT),
            MenuAction::Duplicate => Some(ICON_TERMINAL),
            MenuAction::CopyCwd | MenuAction::Copy => Some(icon::COPY),
            MenuAction::ShowSidePane | MenuAction::HideSidePane => Some(pane::TOGGLE_GLYPH),
            MenuAction::Settings => Some(icon::GEAR),
            MenuAction::About => Some(icon::INFO),
            MenuAction::Paste => Some(ICON_CLIPPY),
            MenuAction::SelectAll => Some(ICON_LIST_SELECTION),
        }
    }
}

/// Where the submenu of the row at `row` in a menu's `panel` (logical px) opens: flush against
/// the panel's right edge, its top `pad` (the menu's top padding) over the row's, so its first
/// row is level with that row. The toolkit puts it against the panel's left edge where the window
/// has no room on the right, and shifts it up where it would cross the window's bottom.
pub fn submenu_place(panel: Rect, row: Rect, pad: f32) -> MenuPlace {
    MenuPlace::Anchor {
        rect: Rect::new(panel.x, row.y - pad, panel.w, 0.0),
        side: Side::Right,
        align: PlaceAlign::Start,
        gap: 0.0,
    }
}

/// What the open menus come to after a frame ([`menu_step`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuStep {
    /// Nothing changes.
    Stay,
    /// The tab menu stays and its submenu opens: its `Add Tab to Group` row was picked.
    OpenSubmenu,
    /// The submenu closes and the tab menu stays.
    CloseSubmenu,
    /// Every menu closes, and the picked action, if any, runs.
    Close(Option<MenuAction>),
}

/// What a frame's reports of the open menu, and of its submenu while that is open, come to. A
/// dismissal of the submenu (Escape, or a press on the menu under it) leaves the menu open;
/// `outside` says the press that dismissed it was on neither panel, which closes both.
pub fn menu_step(
    menu: (&MenuModel, &MenuResponse),
    submenu: Option<(&MenuModel, &MenuResponse)>,
    outside: bool,
) -> MenuStep {
    if let Some((model, report)) = submenu
        && let Some(i) = report.picked
    {
        return MenuStep::Close(model.action_at(i));
    }
    let (model, report) = menu;
    if let Some(i) = report.picked {
        return match model.action_at(i) {
            Some(MenuAction::AddToGroupMenu | MenuAction::NewTabInProfileMenu) => {
                MenuStep::OpenSubmenu
            }
            action => MenuStep::Close(action),
        };
    }
    if report.dismissed {
        return MenuStep::Close(None);
    }
    match submenu {
        Some((_, report)) if report.dismissed && outside => MenuStep::Close(None),
        Some((_, report)) if report.dismissed => MenuStep::CloseSubmenu,
        _ => MenuStep::Stay,
    }
}

/// The codicon `terminal` (the toolkit's icon list has no app glyphs).
const ICON_TERMINAL: &str = "\u{ea85}";
/// The codicon `clippy`.
const ICON_CLIPPY: &str = "\u{eac0}";
/// The codicon `list-selection`.
const ICON_LIST_SELECTION: &str = "\u{eb85}";
/// The codicon `group-by-ref-type`.
const ICON_GROUP: &str = "\u{eb97}";
/// The codicon `ungroup-by-ref-type`.
const ICON_UNGROUP: &str = "\u{eb98}";
/// The codicon `symbol-color`.
const ICON_SYMBOL_COLOR: &str = "\u{eb5c}";
/// The codicon `trash`.
const ICON_TRASH: &str = "\u{ea81}";
/// The codicon `collapse-all`.
const ICON_COLLAPSE_ALL: &str = "\u{eac5}";
/// The codicon `expand-all`.
const ICON_EXPAND_ALL: &str = "\u{eb95}";

/// The most chars of a group's name a menu row shows, the `\u{2026}` of a cut one included.
pub const MENU_NAME_CHARS: usize = 40;

/// `name` as a menu row shows it: whole, or cut to [`MENU_NAME_CHARS`] chars ending in `\u{2026}`.
fn menu_name(name: &str) -> String {
    if name.chars().nth(MENU_NAME_CHARS).is_none() {
        return name.to_owned();
    }
    let cut: String = name.chars().take(MENU_NAME_CHARS - 1).collect();
    format!("{}\u{2026}", cut.trim_end())
}

/// The shortcut hint of `action` on this OS, empty when it has no shortcut. The text is the chord
/// as the table binds it (D13).
pub fn hint(action: MenuAction, macos: bool) -> &'static str {
    use MenuAction::{Close, Copy, HideSidePane, NewTab, Paste, Settings, ShowSidePane};
    match (action, macos) {
        (NewTab, true) => "\u{2318}T",
        (Close, true) => "\u{2318}W",
        (Settings, true) => "\u{2318},",
        (ShowSidePane | HideSidePane, true) => "\u{2318}B",
        (Copy, true) => "\u{2318}C",
        (Paste, true) => "\u{2318}V",
        (NewTab, false) => "Ctrl+Shift+T",
        (Close, false) => "Ctrl+Shift+W",
        (Settings, false) => "Ctrl+,",
        (ShowSidePane | HideSidePane, false) => "Ctrl+Shift+B",
        (Copy, false) => "Ctrl+Shift+C",
        (Paste, false) => "Ctrl+Shift+V",
        _ => "",
    }
}

/// The hint of a new tab in the profile at position `n`: Ctrl+Cmd+n on macOS, Ctrl+Shift+n
/// elsewhere (D14). Written by hand as [`hint`] is: `Chord::hint` would print the matched
/// character, which with Shift held is not the digit.
pub fn position_hint(n: usize, macos: bool) -> String {
    if macos {
        format!("\u{2303}\u{2318}{n}")
    } else {
        format!("Ctrl+Shift+{n}")
    }
}

/// The hint of the new-tab picker: Option+Cmd+T on macOS, Ctrl+Shift+Space elsewhere (D14).
pub fn profile_menu_hint(macos: bool) -> &'static str {
    if macos {
        "\u{2325}\u{2318}T"
    } else {
        "Ctrl+Shift+Space"
    }
}

/// The shortcut text a row of `action` shows: [`hint`], or for a profile row the plain new
/// tab's hint on the profile a new tab opens in (`new_tab`, its position) and the position key's
/// on the others.
fn shortcut_text(action: MenuAction, new_tab: usize, macos: bool) -> String {
    match action {
        MenuAction::NewTabIn(n) if n == new_tab => hint(MenuAction::NewTab, macos).to_owned(),
        // Only the first nine positions have a key.
        MenuAction::NewTabIn(n) if n <= 9 => position_hint(n, macos),
        MenuAction::NewTabIn(_) => String::new(),
        _ => hint(action, macos).to_owned(),
    }
}

/// Which menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    /// The `⋯` menu at the strip's right end, or the pane's footer; `pane` is whether the saved
    /// view is the side pane (the row hides it, else shows it).
    App { pane: bool },
    /// The terminal's context menu; `selection` is whether text is selected (Copy needs it).
    Terminal { selection: bool },
    /// A tab's context menu; `closable` is whether the tab can be closed (Close is only for a
    /// closable tab). It has no shortcut hints.
    Tab { closable: bool },
    /// The submenu of a tab menu's `Add Tab to Group` row, open beside the tab menu: the groups
    /// its tab can join, and a new one. It has no shortcut hints.
    AddToGroup,
    /// The submenu of the app menu's `New Tab in Profile` row: Default, each profile, `New
    /// Profile...` and `Manage Profiles...`. Its rows carry the profiles' marks and their keys.
    NewTabInProfile,
    /// The New Tab picker the split New Tab buttons open: a section line, the same profile rows as
    /// [`MenuKind::NewTabInProfile`], `New Profile...` and `Manage Profiles...`. `pane` is the side
    /// pane's variant, opened from its footer or a card's `+`: `Manage Profiles...` only.
    NewTabPicker { pane: bool },
    /// A group's own menu (the side pane's card header); `collapsed` picks Collapse or Expand.
    Group { collapsed: bool },
}

/// The groups a menu is about, as they were when it opened: its rows do not move under the
/// pointer when a program regroups tabs meanwhile.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MenuGroups {
    /// The group of the tab a tab menu is for, or the group a group menu is for.
    pub own: Option<GroupId>,
    /// The open groups, in tab order, with their names.
    pub open: Vec<(GroupId, String)>,
}

impl std::fmt::Debug for MenuGroups {
    /// Counts only: a program can choose a name, and program text is kept out of a `Debug`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuGroups")
            .field("own", &self.own)
            .field("open", &self.open.len())
            .finish()
    }
}

/// One row of a menu.
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    /// `None` is a separator, or a section label ([`Entry::section`]).
    pub action: Option<MenuAction>,
    /// The row is a label over the rows under it: never lit or picked.
    pub section: bool,
    pub glyph: Option<&'static str>,
    pub text: String,
    pub shortcut: String,
    pub disabled: bool,
    /// The row leads to a submenu.
    pub chevron: bool,
    /// A profile's mark in place of the icon.
    pub mark: Option<EntryMark>,
}

/// A profile's mark on a menu row (D21): the colour and the letter, or the dashed outline of
/// Default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryMark {
    /// `None` draws the dashed outline.
    pub fill: Option<[u8; 3]>,
    /// The letter, empty for none.
    pub letter: String,
}

/// A profile's filled mark as the toolkit draws it, on a menu row and on a tab of the top bar
/// (D21): `fill` with `letter` in [`MARK_INK`].
pub fn swatch_mark(fill: Rgba, letter: &str) -> MenuMark<'_> {
    let [r, g, b] = MARK_INK;
    MenuMark::swatch(fill)
        .with_ink([r, g, b, 0xFF])
        .with_letter(letter)
}

/// The profiles a menu about them offers, as they were when it opened.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MenuProfiles {
    /// Each profile a tab may start in, in the list's order (one being deleted is left out).
    pub list: Vec<MenuProfile>,
    /// The position of the profile a plain new tab opens in; `None` is Default.
    pub new_tab: Option<usize>,
}

/// A profile as a menu shows it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MenuProfile {
    /// Where it is for the position keys: Default is 1, the list follows.
    pub position: usize,
    pub name: String,
    pub color: [u8; 3],
    /// The mark's letter, empty for none.
    pub letter: String,
}

impl MenuProfiles {
    /// The list of `profiles`.
    pub fn of(profiles: &Profiles) -> MenuProfiles {
        MenuProfiles {
            list: profiles
                .list
                .iter()
                .filter(|p| profiles.usable(&p.id).is_some())
                .filter_map(|p| {
                    Some(MenuProfile {
                        position: profiles.position(&p.id)?,
                        name: p.name.clone(),
                        color: p.color.rgb(),
                        letter: mark_letter(&p.name).map(String::from).unwrap_or_default(),
                    })
                })
                .collect(),
            new_tab: profiles
                .new_tab_profile()
                .and_then(|id| profiles.position(&id)),
        }
    }

    /// The position of the profile a plain new tab opens in: Default is 1.
    fn new_tab_position(&self) -> usize {
        self.new_tab.unwrap_or(1)
    }

    /// The profile at `position`.
    fn at(&self, position: usize) -> Option<&MenuProfile> {
        self.list.iter().find(|p| p.position == position)
    }
}

impl std::fmt::Debug for MenuProfile {
    /// The position only: a name is the user's text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuProfile")
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for MenuProfiles {
    /// A count only: a name is the user's text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuProfiles")
            .field("list", &self.list.len())
            .finish()
    }
}

impl std::fmt::Debug for Entry {
    /// The text's length only: a group's name may be in it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry")
            .field("action", &self.action)
            .field("text_chars", &self.text.chars().count())
            .field("disabled", &self.disabled)
            .field("marked", &self.mark.is_some())
            .finish()
    }
}

/// A menu's rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuModel {
    pub kind: MenuKind,
    pub entries: Vec<Entry>,
}

const SEPARATOR: Option<MenuAction> = None;

fn actions(kind: MenuKind, groups: &MenuGroups) -> Vec<Option<MenuAction>> {
    use MenuAction::*;
    match kind {
        MenuKind::App { pane } => vec![
            Some(NewTab),
            Some(NewTabInProfileMenu),
            Some(NewTabGroup),
            SEPARATOR,
            Some(Close),
            Some(CloseOthers),
            Some(CloseAll),
            SEPARATOR,
            Some(Rename),
            Some(Duplicate),
            Some(CopyCwd),
            SEPARATOR,
            Some(if pane { HideSidePane } else { ShowSidePane }),
            SEPARATOR,
            Some(Settings),
            Some(About),
        ],
        MenuKind::Terminal { .. } => vec![
            Some(Copy),
            Some(Paste),
            SEPARATOR,
            Some(SelectAll),
            Some(Clear),
            SEPARATOR,
            Some(NewTab),
        ],
        MenuKind::Tab { closable } => {
            let mut rows: Vec<Option<MenuAction>> = closable
                .then_some(Some(Close))
                .into_iter()
                .chain([
                    Some(CloseOthers),
                    Some(CloseAll),
                    Some(Rename),
                    Some(Duplicate),
                    Some(CopyCwd),
                    SEPARATOR,
                    Some(AddToGroupMenu),
                ])
                .collect();
            // The group's own entries are here too, so the top bar needs no side pane.
            if groups.own.is_some() {
                rows.extend([
                    Some(RemoveFromGroup),
                    SEPARATOR,
                    Some(EditGroup),
                    Some(CloseGroup),
                ]);
            }
            rows
        }
        MenuKind::AddToGroup => {
            let mut rows: Vec<Option<MenuAction>> = groups
                .open
                .iter()
                .filter(|(g, _)| Some(*g) != groups.own)
                .map(|(g, _)| Some(AddToGroup(*g)))
                .collect();
            if !rows.is_empty() {
                rows.push(SEPARATOR);
            }
            rows.push(Some(AddToNewGroup));
            rows
        }
        // Built by `profile_actions`: they depend on the profiles.
        MenuKind::NewTabInProfile | MenuKind::NewTabPicker { .. } => Vec::new(),
        MenuKind::Group { collapsed } => vec![
            Some(EditGroup),
            Some(if collapsed {
                ExpandGroup
            } else {
                CollapseGroup
            }),
            Some(NewTabInGroup),
            Some(Ungroup),
            SEPARATOR,
            Some(CloseGroup),
        ],
    }
}

/// The rows of a menu about profiles: Default (position 1) and each profile, a separator,
/// `New Profile...` (not in the picker's pane variant) and `Manage Profiles...`.
fn profile_actions(profiles: &MenuProfiles, pane: bool) -> Vec<Option<MenuAction>> {
    std::iter::once(1)
        .chain(profiles.list.iter().map(|p| p.position))
        .map(|n| Some(MenuAction::NewTabIn(n)))
        .chain([SEPARATOR])
        .chain((!pane).then_some(Some(MenuAction::NewProfile)))
        .chain([Some(MenuAction::ManageProfiles)])
        .collect()
}

impl MenuModel {
    /// The rows of `kind` with their texts from `strings` and the hints of this OS, with no open
    /// group.
    pub fn new(kind: MenuKind, strings: &StringTable, macos: bool) -> MenuModel {
        MenuModel::with_groups(kind, &MenuGroups::default(), strings, macos)
    }

    /// [`MenuModel::new`] about `groups`: the groups submenu offers every open group but its
    /// tab's own.
    pub fn with_groups(
        kind: MenuKind,
        groups: &MenuGroups,
        strings: &StringTable,
        macos: bool,
    ) -> MenuModel {
        MenuModel::for_menu(kind, groups, &MenuProfiles::default(), strings, macos)
    }

    /// [`MenuModel::with_groups`] with the `profiles` a profiles submenu lists.
    pub fn for_menu(
        kind: MenuKind,
        groups: &MenuGroups,
        profiles: &MenuProfiles,
        strings: &StringTable,
        macos: bool,
    ) -> MenuModel {
        let hinted = matches!(
            kind,
            MenuKind::App { .. }
                | MenuKind::Terminal { .. }
                | MenuKind::NewTabInProfile
                | MenuKind::NewTabPicker { .. }
        );
        let acts = match kind {
            MenuKind::NewTabInProfile => profile_actions(profiles, false),
            MenuKind::NewTabPicker { pane } => profile_actions(profiles, pane),
            _ => actions(kind, groups),
        };
        let blank = |section: bool, text: String| Entry {
            action: None,
            section,
            glyph: None,
            text,
            shortcut: String::new(),
            disabled: false,
            chevron: false,
            mark: None,
        };
        let label = matches!(kind, MenuKind::NewTabPicker { .. })
            .then(|| blank(true, strings.tr("menu.newTabIn").to_owned()));
        let rows = acts.into_iter().map(|action| match action {
            None => blank(false, String::new()),
            Some(a) => Entry {
                action,
                section: false,
                glyph: a.glyph(),
                text: match a {
                    MenuAction::AddToGroup(g) => groups
                        .open
                        .iter()
                        .find(|(id, _)| *id == g)
                        .map_or_else(String::new, |(_, n)| menu_name(n)),
                    MenuAction::NewTabIn(1) => strings.tr("profile.default").to_owned(),
                    MenuAction::NewTabIn(n) => profiles
                        .at(n)
                        .map_or_else(String::new, |p| menu_name(&p.name)),
                    _ => a
                        .key()
                        .map_or_else(String::new, |k| strings.tr(k).to_owned()),
                },
                shortcut: if hinted {
                    shortcut_text(a, profiles.new_tab_position(), macos)
                } else {
                    String::new()
                },
                disabled: a == MenuAction::Copy
                    && kind == (MenuKind::Terminal { selection: false }),
                chevron: matches!(
                    a,
                    MenuAction::AddToGroupMenu | MenuAction::NewTabInProfileMenu
                ),
                mark: match a {
                    MenuAction::NewTabIn(1) => Some(EntryMark {
                        fill: None,
                        letter: String::new(),
                    }),
                    MenuAction::NewTabIn(n) => profiles.at(n).map(|p| EntryMark {
                        fill: Some(p.color),
                        letter: p.letter.clone(),
                    }),
                    _ => None,
                },
            },
        });
        let entries = label.into_iter().chain(rows).collect();
        MenuModel { kind, entries }
    }

    /// The toolkit's rows, in the order of `entries` (a pick's index is an index into both). A
    /// section label has no row of its own and stands as a separator here: a menu with one is
    /// drawn from [`MenuModel::lines`], and these rows then only give a submenu its place, which
    /// no menu with a section has.
    pub fn rows(&self) -> Vec<MenuRow<'_>> {
        self.entries
            .iter()
            .map(|e| match e.action {
                None => MenuRow::Separator,
                Some(_) => MenuRow::Entry(MenuItem {
                    glyph: e.glyph,
                    text: &e.text,
                    shortcut: &e.shortcut,
                    disabled: e.disabled,
                    chevron: e.chevron,
                    ..MenuItem::default()
                }),
            })
            .collect()
    }

    /// The toolkit's lines, one per entry in the same order: the rows, with the section label and
    /// the profiles' marks on those that have one. A pick's index is an index into `entries` too.
    pub fn lines(&self) -> Vec<MenuLine<'_>> {
        self.rows()
            .into_iter()
            .zip(&self.entries)
            .map(|(row, entry)| match (row, &entry.mark) {
                _ if entry.section => MenuLine::Section(&entry.text),
                (MenuRow::Entry(item), Some(mark)) => {
                    let drawn = match mark.fill {
                        Some([r, g, b]) => swatch_mark([r, g, b, 0xFF], &mark.letter),
                        None => MenuMark::empty().with_letter(&mark.letter),
                    };
                    MenuLine::Entry(item, MenuItemExtras::new().with_mark(drawn))
                }
                (row, _) => MenuLine::Row(row),
            })
            .collect()
    }

    /// Whether the menu is drawn from [`MenuModel::lines`]: a row carries a mark, or a line is a
    /// section label. Every other menu is drawn from [`MenuModel::rows`].
    pub fn needs_lines(&self) -> bool {
        self.entries.iter().any(|e| e.section || e.mark.is_some())
    }

    /// The action of the row picked at `index`; `None` for a separator or a disabled row.
    pub fn action_at(&self, index: usize) -> Option<MenuAction> {
        self.entries
            .get(index)
            .filter(|e| !e.disabled)
            .and_then(|e| e.action)
    }

    /// The accessible name of the menu.
    pub fn name_key(&self) -> &'static str {
        match self.kind {
            MenuKind::App { .. } => "menu.app.name",
            MenuKind::Terminal { .. } => "menu.terminal.name",
            MenuKind::Tab { .. } => "menu.tab.name",
            // The row it opens from names it.
            MenuKind::AddToGroup => "menu.addToGroupMenu",
            MenuKind::NewTabInProfile | MenuKind::NewTabPicker { .. } => "menu.newTabInProfile",
            MenuKind::Group { .. } => "menu.group.name",
        }
    }

    /// Whether a pick in another menu opens this one ([`submenu_place`]).
    pub fn is_submenu(&self) -> bool {
        matches!(self.kind, MenuKind::AddToGroup | MenuKind::NewTabInProfile)
    }

    /// Whether the key that opened the menu may still be held, so that its repeats must pick
    /// nothing: a submenu (a pick opens it) and the picker (its arrow or its shortcut does).
    pub fn ignores_held_keys(&self) -> bool {
        self.is_submenu() || matches!(self.kind, MenuKind::NewTabPicker { .. })
    }

    /// The toolkit's key of the menu's overlay: a submenu has its own, so it is a second overlay
    /// over the menu it came from.
    pub fn overlay_key(&self) -> &'static str {
        match self.kind {
            MenuKind::NewTabPicker { .. } => "new-tab-menu",
            _ if self.is_submenu() => "app-submenu",
            _ => "app-menu",
        }
    }
}

/// What a pick of the tab menu does, to the tab the menu was opened on (not the active one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabOp {
    /// Close this tab.
    Close(TabId),
    /// Close every tab but this one.
    CloseOthers(TabId),
    CloseAll,
    /// Rename this tab.
    Rename(TabId),
    /// Make this tab the active one, then run the action as if picked from the `⋯` menu (it acts
    /// on the active tab).
    ActivateThen(TabId, MenuAction),
    /// Put this tab into a new group, through the group editor.
    AddToNewGroup(TabId),
    /// Put this tab into this group.
    AddToGroup(TabId, GroupId),
    RemoveFromGroup(TabId),
}

/// What a pick of a group's menu, or a group row of a tab menu, does to that group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupOp {
    Edit(GroupId),
    /// Close the group's tabs, after asking.
    Close(GroupId),
    NewTab(GroupId),
    /// A new tab in the group, in the profile at this position (the picker's pick).
    NewTabIn(GroupId, usize),
    SetCollapsed(GroupId, bool),
    Ungroup(GroupId),
}

/// The effect of `action` on the group `own` (the menu's); `None` for an action that is no group's.
pub fn group_op(action: MenuAction, own: GroupId) -> Option<GroupOp> {
    match action {
        MenuAction::EditGroup => Some(GroupOp::Edit(own)),
        MenuAction::CloseGroup => Some(GroupOp::Close(own)),
        MenuAction::NewTabInGroup => Some(GroupOp::NewTab(own)),
        MenuAction::NewTabIn(n) => Some(GroupOp::NewTabIn(own, n)),
        MenuAction::CollapseGroup => Some(GroupOp::SetCollapsed(own, true)),
        MenuAction::ExpandGroup => Some(GroupOp::SetCollapsed(own, false)),
        MenuAction::Ungroup => Some(GroupOp::Ungroup(own)),
        _ => None,
    }
}

/// The effect of `action` picked from the tab menu opened on `target`, or from its submenu;
/// `None` for an action neither has a row for, for the rows about the tab's group ([`group_op`])
/// and for the row that opens the submenu ([`menu_step`]).
pub fn tab_op(action: MenuAction, target: TabId) -> Option<TabOp> {
    match action {
        MenuAction::Close => Some(TabOp::Close(target)),
        MenuAction::CloseOthers => Some(TabOp::CloseOthers(target)),
        MenuAction::CloseAll => Some(TabOp::CloseAll),
        MenuAction::Rename => Some(TabOp::Rename(target)),
        MenuAction::Duplicate | MenuAction::CopyCwd => Some(TabOp::ActivateThen(target, action)),
        MenuAction::AddToNewGroup => Some(TabOp::AddToNewGroup(target)),
        MenuAction::AddToGroup(g) => Some(TabOp::AddToGroup(target, g)),
        MenuAction::RemoveFromGroup => Some(TabOp::RemoveFromGroup(target)),
        _ => None,
    }
}

/// Every string key the menus ask for.
pub fn required_keys() -> Vec<String> {
    let mut keys: Vec<String> = [
        "menu.app.name",
        "menu.terminal.name",
        "menu.tab.name",
        "menu.group.name",
        "menu.more",
        "menu.manageProfiles",
        "menu.newTabIn",
        "menu.newTabInProfile",
    ]
    .iter()
    .map(|k| (*k).to_owned())
    .collect();
    // Two groups, the tab in one: every row a tab menu can have.
    let groups = MenuGroups {
        own: Some(GroupId(1)),
        open: vec![(GroupId(1), String::new()), (GroupId(2), String::new())],
    };
    for kind in [
        MenuKind::App { pane: false },
        MenuKind::App { pane: true },
        MenuKind::Terminal { selection: true },
        MenuKind::Tab { closable: true },
        MenuKind::AddToGroup,
        MenuKind::Group { collapsed: true },
        MenuKind::Group { collapsed: false },
    ] {
        for a in actions(kind, &groups).into_iter().flatten() {
            keys.extend(a.key().map(str::to_owned));
        }
    }
    // The profiles submenu has no fixed rows: one profile shows each of its kinds.
    let one = MenuProfiles {
        list: vec![MenuProfile {
            position: 2,
            ..MenuProfile::default()
        }],
        new_tab: None,
    };
    for a in profile_actions(&one, false).into_iter().flatten() {
        keys.extend(a.key().map(str::to_owned));
    }
    keys.push("profile.default".to_owned());
    keys
}

/// Whether `shortcuts` binds the command a hint advertises.
pub fn hint_is_bound(action: MenuAction, shortcuts: &AppShortcuts) -> bool {
    action.shortcut().is_none_or(|cmd| shortcuts.binds(cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(kind: MenuKind, macos: bool) -> MenuModel {
        MenuModel::new(kind, &crate::strings::english(), macos)
    }

    #[test]
    fn the_app_menu_has_the_rows_and_separators_of_the_spec_in_order() {
        let m = model(MenuKind::App { pane: true }, true);
        let texts: Vec<&str> = m.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "New Tab",
                "New Tab in Profile",
                "New Tab Group\u{2026}",
                "",
                "Close",
                "Close Others",
                "Close All",
                "",
                "Rename\u{2026}",
                "Duplicate Tab",
                "Copy Working Directory",
                "",
                "Hide Side Pane",
                "",
                "Settings\u{2026}",
                "About Luneterm"
            ]
        );
        assert_eq!(m.rows().len(), 16);
        // A pick maps to its action; a separator picks nothing.
        assert_eq!(m.action_at(0), Some(MenuAction::NewTab));
        assert_eq!(m.action_at(1), Some(MenuAction::NewTabInProfileMenu));
        assert_eq!(m.action_at(2), Some(MenuAction::NewTabGroup));
        assert_eq!(m.action_at(3), None);
        assert_eq!(m.action_at(12), Some(MenuAction::HideSidePane));
        assert_eq!(m.action_at(14), Some(MenuAction::Settings));
        assert_eq!(m.action_at(15), Some(MenuAction::About));
        assert_eq!(m.entries[2].shortcut, "", "New Tab Group has no shortcut");
        assert_eq!(m.entries[12].shortcut, "\u{2318}B");
        assert_eq!(m.action_at(99), None);
        // The profiles row opens a submenu: a chevron, and no other row has one.
        assert!(m.entries[1].chevron);
        assert_eq!(m.entries.iter().filter(|e| e.chevron).count(), 1);
        assert_eq!(
            m.entries[1].shortcut, "",
            "the picker's key is bound only with profiles"
        );
        // With the top bar the row shows the pane.
        let bar = model(MenuKind::App { pane: false }, false);
        assert_eq!(bar.entries[12].text, "Show Side Pane");
        assert_eq!(bar.entries[12].shortcut, "Ctrl+Shift+B");
        assert_eq!(bar.action_at(12), Some(MenuAction::ShowSidePane));
        assert_eq!(bar.entries.len(), 16);
    }

    #[test]
    fn the_terminal_menu_disables_copy_only_without_a_selection() {
        let with = model(MenuKind::Terminal { selection: true }, false);
        let without = model(MenuKind::Terminal { selection: false }, false);
        let texts: Vec<&str> = with.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(
            texts,
            ["Copy", "Paste", "", "Select All", "Clear", "", "New Tab"]
        );
        assert!(!with.entries[0].disabled);
        assert!(without.entries[0].disabled);
        assert_eq!(without.entries.iter().filter(|e| e.disabled).count(), 1);
        assert_eq!(with.action_at(0), Some(MenuAction::Copy));
        assert_eq!(without.action_at(0), None, "a disabled row picks nothing");
        assert_eq!(without.action_at(1), Some(MenuAction::Paste));
        assert_eq!(without.action_at(3), Some(MenuAction::SelectAll));
        assert_eq!(without.action_at(4), Some(MenuAction::Clear));
        assert_eq!(without.action_at(6), Some(MenuAction::NewTab));
    }

    /// A hint shows only for an action whose shortcut the table binds, and the text is the chord.
    #[test]
    fn hints_exist_exactly_for_bound_shortcuts_on_each_os() {
        use MenuAction::*;
        let all = [
            NewTab,
            NewTabGroup,
            AddToGroupMenu,
            AddToNewGroup,
            AddToGroup(GroupId(1)),
            RemoveFromGroup,
            EditGroup,
            CloseGroup,
            NewTabInGroup,
            NewTabInProfileMenu,
            NewProfile,
            ManageProfiles,
            CollapseGroup,
            ExpandGroup,
            Ungroup,
            Close,
            CloseOthers,
            CloseAll,
            Rename,
            Duplicate,
            CopyCwd,
            ShowSidePane,
            HideSidePane,
            Settings,
            About,
            Copy,
            Paste,
            SelectAll,
            Clear,
        ];
        for macos in [true, false] {
            let table = AppShortcuts::standard(macos);
            for a in all {
                let shown = !hint(a, macos).is_empty();
                assert_eq!(shown, a.shortcut().is_some(), "{a:?} macos={macos}");
                assert!(hint_is_bound(a, &table), "{a:?} macos={macos}");
            }
        }
        assert_eq!(hint(NewTab, true), "\u{2318}T");
        assert_eq!(hint(Settings, true), "\u{2318},");
        assert_eq!(hint(NewTab, false), "Ctrl+Shift+T");
        assert_eq!(hint(Settings, false), "Ctrl+,");
        assert_eq!(hint(Copy, false), "Ctrl+Shift+C");
        assert_eq!(hint(Paste, false), "Ctrl+Shift+V");
        assert_eq!(hint(Clear, true), "");
        let m = model(MenuKind::App { pane: true }, true);
        assert_eq!(m.entries[0].shortcut, "\u{2318}T");
        assert_eq!(m.entries[5].text, "Close Others");
        assert_eq!(m.entries[5].shortcut, "", "Close Others has no shortcut");
    }

    /// The profile hints are shown only for what a table built for the profile count binds.
    #[test]
    fn the_profile_hints_are_the_chords_and_each_is_bound_for_its_count() {
        use crate::input::AppCommand;
        use lune_ui::input::Modifiers;
        assert_eq!(position_hint(1, true), "\u{2303}\u{2318}1");
        assert_eq!(position_hint(9, true), "\u{2303}\u{2318}9");
        assert_eq!(position_hint(3, false), "Ctrl+Shift+3");
        assert_eq!(profile_menu_hint(true), "\u{2325}\u{2318}T");
        assert_eq!(profile_menu_hint(false), "Ctrl+Shift+Space");
        for macos in [true, false] {
            // The modifiers the hint names: Ctrl+Cmd on macOS, Ctrl+Shift elsewhere.
            let held = Modifiers {
                shift: !macos,
                control: true,
                alt: false,
                logo: macos,
            };
            for count in [0usize, 1, 9] {
                let table = AppShortcuts::standard(macos).with_profiles(count);
                let positions = if count == 0 { 0 } else { (count + 1).min(9) };
                for n in 1..=9usize {
                    let row = MenuAction::NewTabIn(n);
                    assert_eq!(
                        hint_is_bound(row, &table),
                        n <= positions,
                        "position {n}, {count} profiles, macos={macos}"
                    );
                    // The hint advertises the key `position` really answers to.
                    assert_eq!(
                        table.position(n as u8, held),
                        (n <= positions).then_some(AppCommand::NewTabInProfile(n)),
                        "position {n}, {count} profiles, macos={macos}"
                    );
                }
                assert_eq!(
                    table.binds(AppCommand::ProfileMenu),
                    macos || count > 0,
                    "the picker, {count} profiles, macos={macos}"
                );
            }
        }
    }

    /// A row for a position shows that position's key, but for the profile a new tab opens in,
    /// which shows the plain new tab's.
    #[test]
    fn a_profile_row_shows_its_position_key_or_new_tabs() {
        assert_eq!(
            shortcut_text(MenuAction::NewTabIn(2), 1, true),
            "\u{2303}\u{2318}2"
        );
        assert_eq!(
            shortcut_text(MenuAction::NewTabIn(2), 1, false),
            "Ctrl+Shift+2"
        );
        assert_eq!(shortcut_text(MenuAction::NewTabIn(2), 2, true), "\u{2318}T");
        assert_eq!(
            shortcut_text(MenuAction::NewTabIn(1), 2, false),
            "Ctrl+Shift+1"
        );
        assert_eq!(shortcut_text(MenuAction::NewTab, 1, false), "Ctrl+Shift+T");
        assert_eq!(
            MenuAction::NewTabIn(2).shortcut(),
            Some(AppCommand::NewTabInProfile(2))
        );
    }

    fn two_profiles() -> MenuProfiles {
        use crate::profiles::{ProfileColor, ProfileId, Share};
        let mut profiles = Profiles::default();
        for (id, name, color) in [
            ("aaaaa", "Work", ProfileColor::Teal),
            ("bbbbb", "client B", ProfileColor::Orange),
        ] {
            profiles
                .create(
                    ProfileId::parse(id).expect("an id"),
                    name,
                    color,
                    Share::default(),
                )
                .expect("a profile");
        }
        MenuProfiles::of(&profiles)
    }

    fn picker(profiles: &MenuProfiles, pane: bool, macos: bool) -> MenuModel {
        MenuModel::for_menu(
            MenuKind::NewTabPicker { pane },
            &MenuGroups::default(),
            profiles,
            &crate::strings::english(),
            macos,
        )
    }

    #[test]
    fn the_picker_has_a_section_each_choice_marked_and_the_variants_last_rows() {
        let m = picker(&two_profiles(), false, true);
        assert_eq!(
            texts(&m),
            [
                "NEW TAB IN",
                "Default",
                "Work",
                "client B",
                "",
                "New Profile\u{2026}",
                "Manage Profiles\u{2026}"
            ]
        );
        assert_eq!(
            actions_of(&m),
            [
                None,
                Some(MenuAction::NewTabIn(1)),
                Some(MenuAction::NewTabIn(2)),
                Some(MenuAction::NewTabIn(3)),
                None,
                Some(MenuAction::NewProfile),
                Some(MenuAction::ManageProfiles),
            ]
        );
        let hints: Vec<&str> = m.entries.iter().map(|e| e.shortcut.as_str()).collect();
        assert_eq!(
            hints,
            [
                "",
                "\u{2318}T",
                "\u{2303}\u{2318}2",
                "\u{2303}\u{2318}3",
                "",
                "",
                ""
            ]
        );
        // The section is a label over the rows, not a separator and not pickable.
        assert!(m.entries[0].section && !m.entries[4].section);
        assert_eq!((m.action_at(0), m.action_at(4)), (None, None));
        assert!(m.needs_lines() && m.ignores_held_keys() && !m.is_submenu());
        assert_eq!(m.overlay_key(), "new-tab-menu");
        assert_eq!(m.name_key(), "menu.newTabInProfile");
        let lines = m.lines();
        assert_eq!(lines.len(), m.entries.len());
        assert!(matches!(lines[0], MenuLine::Section("NEW TAB IN")));
        assert!(matches!(lines[1], MenuLine::Entry(..)));
        assert!(matches!(lines[4], MenuLine::Row(MenuRow::Separator)));
        assert!(matches!(lines[5], MenuLine::Row(MenuRow::Entry(_))));
        let marks: Vec<_> = m
            .entries
            .iter()
            .map(|e| e.mark.as_ref().map(|k| (k.fill, k.letter.as_str())))
            .collect();
        assert_eq!(
            marks,
            [
                None,
                Some((None, "")),
                Some((Some([0x4f, 0xb8, 0xb0]), "W")),
                Some((Some([0xe0, 0x97, 0x5a]), "C")),
                None,
                None,
                None,
            ]
        );
        // No icons on the last two rows (their text lines up with the names).
        assert!(m.entries.iter().all(|e| e.glyph.is_none()));
        // The pane's variant has `Manage Profiles...` only.
        let pane = picker(&two_profiles(), true, true);
        assert_eq!(
            texts(&pane),
            [
                "NEW TAB IN",
                "Default",
                "Work",
                "client B",
                "",
                "Manage Profiles\u{2026}"
            ]
        );
        assert_eq!(pane.action_at(5), Some(MenuAction::ManageProfiles));
        // With no profile (the footer's right-click, the macOS chord): Default alone.
        let none = picker(&MenuProfiles::default(), true, false);
        assert_eq!(
            texts(&none),
            ["NEW TAB IN", "Default", "", "Manage Profiles\u{2026}"]
        );
        assert_eq!(none.entries[1].shortcut, "Ctrl+Shift+T");
    }

    /// Whichever profile a new tab opens in shows New Tab's hint, every other its position's, and
    /// each hint shown is bound in the table for that count.
    #[test]
    fn the_pickers_hints_follow_the_new_tab_profile_and_are_all_bound() {
        use crate::input::AppCommand;
        use crate::profiles::ProfileId;
        let mut profiles = Profiles::default();
        for (id, name, color) in two_staged() {
            let id = ProfileId::parse(id).expect("an id");
            profiles
                .create(id, name, color, crate::profiles::Share::default())
                .expect("a profile");
        }
        let work = profiles.list[0].id.clone();
        profiles.set_new_tab(Some(&work));
        let m = picker(&MenuProfiles::of(&profiles), false, true);
        assert_eq!(m.entries[1].shortcut, "\u{2303}\u{2318}1", "Default");
        assert_eq!(m.entries[2].shortcut, "\u{2318}T", "Work");
        assert_eq!(m.entries[3].shortcut, "\u{2303}\u{2318}3");
        for macos in [true, false] {
            let table = AppShortcuts::standard(macos).with_profiles(profiles.list.len());
            let m = picker(&MenuProfiles::of(&profiles), false, macos);
            for e in m.entries.iter().filter(|e| !e.shortcut.is_empty()) {
                let Some(MenuAction::NewTabIn(n)) = e.action else {
                    panic!("{e:?} shows a hint");
                };
                let bound = if e.shortcut == hint(MenuAction::NewTab, macos) {
                    table.binds(AppCommand::NewTab)
                } else {
                    assert_eq!(e.shortcut, position_hint(n, macos));
                    table.binds(AppCommand::NewTabInProfile(n))
                };
                assert!(bound, "position {n}, macos={macos}");
            }
        }
    }

    #[test]
    fn a_profile_being_deleted_is_left_out_and_the_others_keep_their_positions() {
        use crate::profiles::ProfileId;
        let mut profiles = Profiles::default();
        for (id, name, color) in two_staged() {
            let id = ProfileId::parse(id).expect("an id");
            profiles
                .create(id, name, color, crate::profiles::Share::default())
                .expect("a profile");
        }
        let work = profiles.list[0].id.clone();
        profiles.set_new_tab(Some(&work));
        assert!(profiles.mark_deleting(&work));
        let m = picker(&MenuProfiles::of(&profiles), false, false);
        assert_eq!(
            texts(&m),
            [
                "NEW TAB IN",
                "Default",
                "client B",
                "",
                "New Profile\u{2026}",
                "Manage Profiles\u{2026}"
            ]
        );
        assert_eq!(m.action_at(2), Some(MenuAction::NewTabIn(3)));
        // The mark on the one being deleted does not count: Default is where new tabs open.
        assert_eq!(m.entries[1].shortcut, "Ctrl+Shift+T");
        assert_eq!(m.entries[2].shortcut, "Ctrl+Shift+3");
    }

    #[test]
    fn a_card_pickers_pick_opens_a_tab_in_that_group_and_profile() {
        let g = GroupId(4);
        assert_eq!(
            group_op(MenuAction::NewTabIn(2), g),
            Some(GroupOp::NewTabIn(g, 2))
        );
        // Its other rows are no group's: they run as the app menu's do.
        for action in [MenuAction::NewProfile, MenuAction::ManageProfiles] {
            assert_eq!(group_op(action, g), None);
        }
    }

    fn two_staged() -> [(&'static str, &'static str, crate::profiles::ProfileColor); 2] {
        use crate::profiles::ProfileColor;
        [
            ("aaaaa", "Work", ProfileColor::Teal),
            ("bbbbb", "client B", ProfileColor::Orange),
        ]
    }

    fn profile_submenu(profiles: &MenuProfiles, macos: bool) -> MenuModel {
        MenuModel::for_menu(
            MenuKind::NewTabInProfile,
            &MenuGroups::default(),
            profiles,
            &crate::strings::english(),
            macos,
        )
    }

    #[test]
    fn the_profiles_submenu_lists_default_each_profile_a_separator_and_new_profile() {
        let m = profile_submenu(&two_profiles(), true);
        assert_eq!(
            texts(&m),
            [
                "Default",
                "Work",
                "client B",
                "",
                "New Profile\u{2026}",
                "Manage Profiles\u{2026}"
            ]
        );
        assert_eq!(
            actions_of(&m),
            [
                Some(MenuAction::NewTabIn(1)),
                Some(MenuAction::NewTabIn(2)),
                Some(MenuAction::NewTabIn(3)),
                None,
                Some(MenuAction::NewProfile),
                Some(MenuAction::ManageProfiles),
            ]
        );
        let hints: Vec<&str> = m.entries.iter().map(|e| e.shortcut.as_str()).collect();
        assert_eq!(
            hints,
            [
                "\u{2318}T",
                "\u{2303}\u{2318}2",
                "\u{2303}\u{2318}3",
                "",
                "",
                ""
            ]
        );
        // Default has the dashed mark, a profile its colour and letter, `New Profile` none.
        let marks: Vec<_> = m
            .entries
            .iter()
            .map(|e| e.mark.as_ref().map(|k| (k.fill, k.letter.as_str())))
            .collect();
        assert_eq!(
            marks,
            [
                Some((None, "")),
                Some((Some([0x4f, 0xb8, 0xb0]), "W")),
                Some((Some([0xe0, 0x97, 0x5a]), "C")),
                None,
                None,
                None,
            ]
        );
        assert!(m.needs_lines());
        assert_eq!(m.lines().len(), m.entries.len());
        assert_eq!(m.rows().len(), m.entries.len());
        assert!(m.is_submenu());
        assert_eq!(m.overlay_key(), "app-submenu");
        assert_eq!(m.name_key(), "menu.newTabInProfile");
        assert_eq!(m.action_at(1), Some(MenuAction::NewTabIn(2)));
        assert_eq!(m.action_at(3), None);
        // Without a profile: Default and the new one, there all the same.
        let none = profile_submenu(&MenuProfiles::default(), false);
        assert_eq!(
            texts(&none),
            [
                "Default",
                "",
                "New Profile\u{2026}",
                "Manage Profiles\u{2026}"
            ]
        );
        assert_eq!(none.action_at(3), Some(MenuAction::ManageProfiles));
        assert_eq!(none.entries[0].shortcut, "Ctrl+Shift+T");
    }

    #[test]
    fn a_position_past_nine_shows_no_key_and_a_long_name_is_cut() {
        let long = "x".repeat(MENU_NAME_CHARS + 5);
        let mut profiles = MenuProfiles::default();
        for i in 0..10 {
            let name = if i == 9 {
                long.clone()
            } else {
                format!("P{i}")
            };
            profiles.list.push(MenuProfile {
                position: i + 2,
                name,
                color: [1, 2, 3],
                letter: "P".to_owned(),
            });
        }
        let m = profile_submenu(&profiles, false);
        // Default is 1, so the ninth profile is position 10.
        assert_eq!(m.entries[8].shortcut, "Ctrl+Shift+9");
        assert_eq!(m.entries[9].shortcut, "");
        assert_eq!(m.entries[10].shortcut, "");
        assert_eq!(m.entries[10].text.chars().count(), MENU_NAME_CHARS);
        assert_eq!(m.action_at(10), Some(MenuAction::NewTabIn(11)));
    }

    #[test]
    fn the_profiles_row_opens_its_submenu_and_a_menus_debug_hides_the_names() {
        let app = model(MenuKind::App { pane: true }, true);
        let sub = profile_submenu(&two_profiles(), true);
        let row = (0..app.entries.len())
            .find(|i| app.action_at(*i) == Some(MenuAction::NewTabInProfileMenu))
            .expect("the row");
        let picked = MenuResponse {
            picked: Some(row),
            dismissed: false,
        };
        assert_eq!(
            menu_step((&app, &picked), None, false),
            MenuStep::OpenSubmenu
        );
        // A pick of the submenu is that action.
        let pick = MenuResponse {
            picked: Some(2),
            dismissed: false,
        };
        assert_eq!(
            menu_step((&app, &MenuResponse::default()), Some((&sub, &pick)), false),
            MenuStep::Close(Some(MenuAction::NewTabIn(3)))
        );
        for shown in [format!("{:?}", two_profiles()), format!("{sub:?}")] {
            assert!(!shown.contains("client"), "{shown}");
            assert!(!shown.contains("Work"), "{shown}");
        }
    }

    /// Open groups `api` (1) and `orch: shop` (2), the menu's tab or group being `own`.
    fn groups(own: Option<u64>) -> MenuGroups {
        MenuGroups {
            own: own.map(GroupId),
            open: vec![
                (GroupId(1), "api".to_owned()),
                (GroupId(2), "orch: shop".to_owned()),
            ],
        }
    }

    fn texts(m: &MenuModel) -> Vec<&str> {
        m.entries.iter().map(|e| e.text.as_str()).collect()
    }

    fn tab_menu(closable: bool, groups: &MenuGroups) -> MenuModel {
        MenuModel::with_groups(
            MenuKind::Tab { closable },
            groups,
            &crate::strings::english(),
            true,
        )
    }

    #[test]
    fn the_tab_menu_rows_for_a_closable_tab_and_for_one_that_is_not() {
        let closable = model(MenuKind::Tab { closable: true }, true);
        assert_eq!(
            texts(&closable),
            [
                "Close",
                "Close Others",
                "Close All",
                "Rename\u{2026}",
                "Duplicate Tab",
                "Copy Working Directory",
                "",
                "Add Tab to Group",
            ]
        );
        let fixed = model(MenuKind::Tab { closable: false }, true);
        assert_eq!(
            texts(&fixed),
            [
                "Close Others",
                "Close All",
                "Rename\u{2026}",
                "Duplicate Tab",
                "Copy Working Directory",
                "",
                "Add Tab to Group",
            ]
        );
        for m in [&closable, &fixed] {
            assert!(m.entries.iter().all(|e| e.shortcut.is_empty()), "no hints");
            assert!(
                m.entries
                    .iter()
                    .all(|e| e.action.is_none() || e.glyph.is_some()),
                "every row has an icon"
            );
            assert!(m.entries.iter().all(|e| !e.disabled));
            assert_eq!(m.rows().len(), m.entries.len());
            assert_eq!(m.name_key(), "menu.tab.name");
        }
        assert_eq!(closable.action_at(0), Some(MenuAction::Close));
        assert_eq!(fixed.action_at(0), Some(MenuAction::CloseOthers));
        assert_eq!(closable.action_at(5), Some(MenuAction::CopyCwd));
        assert_eq!(closable.action_at(6), None);
        assert_eq!(closable.action_at(7), Some(MenuAction::AddToGroupMenu));
        assert_eq!(closable.action_at(8), None);
    }

    fn submenu(groups: &MenuGroups) -> MenuModel {
        MenuModel::with_groups(
            MenuKind::AddToGroup,
            groups,
            &crate::strings::english(),
            true,
        )
    }

    fn actions_of(m: &MenuModel) -> Vec<Option<MenuAction>> {
        m.entries.iter().map(|e| e.action).collect()
    }

    /// One row leads to the groups, with a chevron, wherever the tab is and however many groups
    /// are open; no other row has one.
    #[test]
    fn the_tab_menu_has_one_row_for_the_groups() {
        let none = MenuGroups::default();
        for g in [none, groups(None), groups(Some(1))] {
            for closable in [true, false] {
                let m = tab_menu(closable, &g);
                let at = if closable { 7 } else { 6 };
                assert_eq!(m.action_at(at), Some(MenuAction::AddToGroupMenu), "{g:?}");
                assert_eq!(m.entries[at].text, "Add Tab to Group");
                let chevrons: Vec<usize> = (0..m.entries.len())
                    .filter(|i| m.entries[*i].chevron)
                    .collect();
                assert_eq!(chevrons, [at]);
                // The toolkit's row has it too.
                assert!(matches!(m.rows()[at], MenuRow::Entry(item) if item.chevron));
                assert!(!m.entries.iter().any(|e| matches!(
                    e.action,
                    Some(MenuAction::AddToGroup(_) | MenuAction::AddToNewGroup)
                )));
            }
        }
    }

    #[test]
    fn a_grouped_tabs_menu_has_its_own_groups_entries_under_the_group_row() {
        let m = tab_menu(true, &groups(Some(1)));
        assert_eq!(
            &texts(&m)[6..],
            [
                "",
                "Add Tab to Group",
                "Remove from Group",
                "",
                "Edit Group\u{2026}",
                "Close Group\u{2026}",
            ]
        );
        let at: Vec<_> = (6..12).filter_map(|i| m.action_at(i)).collect();
        assert_eq!(
            at,
            [
                MenuAction::AddToGroupMenu,
                MenuAction::RemoveFromGroup,
                MenuAction::EditGroup,
                MenuAction::CloseGroup,
            ]
        );
    }

    #[test]
    fn the_submenu_offers_every_group_but_the_tabs_own_then_a_new_one() {
        let m = submenu(&groups(None));
        assert_eq!(texts(&m), ["api", "orch: shop", "", "New Group\u{2026}"]);
        assert_eq!(
            actions_of(&m),
            [
                Some(MenuAction::AddToGroup(GroupId(1))),
                Some(MenuAction::AddToGroup(GroupId(2))),
                None,
                Some(MenuAction::AddToNewGroup),
            ]
        );
        // Group rows have no icon (there is one per group); the new one has the group's.
        let icons: Vec<_> = m.entries.iter().map(|e| e.glyph).collect();
        assert_eq!(icons, [None, None, None, Some(ICON_GROUP)]);
        assert!(m.entries.iter().all(|e| e.shortcut.is_empty()), "no hints");
        assert!(m.entries.iter().all(|e| !e.chevron && !e.disabled));
        assert_eq!(m.rows().len(), m.entries.len());
        assert_eq!(m.name_key(), "menu.addToGroupMenu");
        assert_eq!(m.overlay_key(), "app-submenu");
        assert!(m.is_submenu() && !tab_menu(true, &groups(None)).is_submenu());
        assert_ne!(m.overlay_key(), tab_menu(true, &groups(None)).overlay_key());
        // The tab's own group is left out.
        assert_eq!(
            texts(&submenu(&groups(Some(1)))),
            ["orch: shop", "", "New Group\u{2026}"]
        );
        // With no group to join: the new one alone, with no separator above it.
        let only = MenuGroups {
            own: Some(GroupId(1)),
            open: vec![(GroupId(1), "api".to_owned())],
        };
        for g in [only, MenuGroups::default()] {
            let m = submenu(&g);
            assert_eq!(texts(&m), ["New Group\u{2026}"], "{g:?}");
            assert_eq!(m.action_at(0), Some(MenuAction::AddToNewGroup));
        }
    }

    #[test]
    fn a_submenu_hangs_flush_off_the_menus_panel_a_padding_over_the_row() {
        let panel = Rect::new(100.0, 100.0, 220.0, 219.0);
        let row = Rect::new(106.0, 285.0, 208.0, 28.0);
        assert_eq!(
            submenu_place(panel, row, 6.0),
            MenuPlace::Anchor {
                rect: Rect::new(100.0, 279.0, 220.0, 0.0),
                side: Side::Right,
                align: PlaceAlign::Start,
                gap: 0.0,
            }
        );
    }

    #[test]
    fn the_open_menus_answer_picks_and_dismissals_one_level_at_a_time() {
        let g = groups(None);
        let (tab, sub) = (tab_menu(true, &g), submenu(&g));
        let at = |m: &MenuModel, a| {
            (0..m.entries.len())
                .find(|i| m.action_at(*i) == Some(a))
                .expect("a row")
        };
        let none = MenuResponse::default();
        let picked = |i| MenuResponse {
            picked: Some(i),
            dismissed: false,
        };
        let dismissed = MenuResponse {
            picked: None,
            dismissed: true,
        };
        let group_row = at(&tab, MenuAction::AddToGroupMenu);
        let step = |menu: &MenuResponse, under: Option<&MenuResponse>, outside| {
            menu_step((&tab, menu), under.map(|r| (&sub, r)), outside)
        };
        // The tab menu alone.
        assert_eq!(step(&none, None, false), MenuStep::Stay);
        assert_eq!(step(&picked(group_row), None, false), MenuStep::OpenSubmenu);
        let rename = at(&tab, MenuAction::Rename);
        assert_eq!(
            step(&picked(rename), None, false),
            MenuStep::Close(Some(MenuAction::Rename))
        );
        assert_eq!(step(&dismissed, None, false), MenuStep::Close(None));
        // With the submenu open: a held key's pick of the same row changes nothing, a dismissal
        // of the submenu closes it alone, one by a press outside both closes both.
        assert_eq!(
            step(&picked(group_row), Some(&none), false),
            MenuStep::OpenSubmenu
        );
        assert_eq!(step(&none, Some(&none), false), MenuStep::Stay);
        assert_eq!(step(&none, Some(&dismissed), false), MenuStep::CloseSubmenu);
        assert_eq!(step(&none, Some(&dismissed), true), MenuStep::Close(None));
        assert_eq!(step(&dismissed, Some(&none), false), MenuStep::Close(None));
        // A pick of the submenu is that action, and closes both.
        let api = at(&sub, MenuAction::AddToGroup(GroupId(1)));
        assert_eq!(
            step(&none, Some(&picked(api)), false),
            MenuStep::Close(Some(MenuAction::AddToGroup(GroupId(1))))
        );
        let new = at(&sub, MenuAction::AddToNewGroup);
        assert_eq!(
            step(&none, Some(&picked(new)), false),
            MenuStep::Close(Some(MenuAction::AddToNewGroup))
        );
    }

    #[test]
    fn the_group_menu_offers_collapse_or_expand_and_close_last() {
        for (collapsed, middle) in [(false, "Collapse Group"), (true, "Expand Group")] {
            let m = MenuModel::with_groups(
                MenuKind::Group { collapsed },
                &groups(Some(1)),
                &crate::strings::english(),
                true,
            );
            assert_eq!(
                texts(&m),
                [
                    "Edit Group\u{2026}",
                    middle,
                    "New Tab in Group",
                    "Ungroup",
                    "",
                    "Close Group\u{2026}",
                ]
            );
            assert!(m.entries.iter().all(|e| e.shortcut.is_empty()), "no hints");
            assert_eq!(m.name_key(), "menu.group.name");
            let own = GroupId(1);
            let ops: Vec<_> = (0..6)
                .filter_map(|i| m.action_at(i))
                .map(|a| group_op(a, own).expect("every row is the group's"))
                .collect();
            assert_eq!(
                ops,
                [
                    GroupOp::Edit(own),
                    GroupOp::SetCollapsed(own, !collapsed),
                    GroupOp::NewTab(own),
                    GroupOp::Ungroup(own),
                    GroupOp::Close(own),
                ]
            );
        }
    }

    #[test]
    fn a_long_group_name_is_cut_in_its_row_and_the_action_keeps_the_group() {
        let long = "x".repeat(MENU_NAME_CHARS + 1);
        let exact = "y".repeat(MENU_NAME_CHARS);
        let g = MenuGroups {
            own: None,
            open: vec![(GroupId(1), long), (GroupId(2), exact.clone())],
        };
        let m = submenu(&g);
        let cut = format!("{}\u{2026}", "x".repeat(MENU_NAME_CHARS - 1));
        assert_eq!(cut.chars().count(), MENU_NAME_CHARS);
        assert_eq!(texts(&m)[..2], [cut, exact]);
        assert_eq!(m.action_at(0), Some(MenuAction::AddToGroup(GroupId(1))));
        // A name with a brace is text, not a placeholder.
        let braces = MenuGroups {
            own: None,
            open: vec![(GroupId(1), "{0} {1}".to_owned())],
        };
        assert_eq!(texts(&submenu(&braces))[0], "{0} {1}");
    }

    #[test]
    fn a_menus_debug_shows_no_group_name() {
        let g = MenuGroups {
            own: None,
            open: vec![(GroupId(1), "hunter2".to_owned())],
        };
        for shown in [
            format!("{g:?}"),
            format!("{:?}", tab_menu(true, &g)),
            format!("{:?}", submenu(&g)),
        ] {
            assert!(!shown.contains("hunter2"), "{shown}");
        }
    }

    #[test]
    fn the_tab_menu_name_is_a_string_and_every_required_key_resolves() {
        let strings = crate::strings::english();
        assert_eq!(strings.tr("menu.tab.name"), "Tab menu");
        for key in required_keys() {
            assert_ne!(strings.tr(&key), key, "{key} has no text");
        }
    }

    /// Icons that draw the same shape count as one (the toolkit's `CLOSE` and `CHROME_CLOSE` are both
    /// an X).
    fn visible_icon(glyph: &str) -> &str {
        if glyph == icon::CHROME_CLOSE {
            icon::CLOSE
        } else {
            glyph
        }
    }

    /// No two rows of one menu show the same icon (an empty slot, `None`, may repeat).
    #[test]
    fn no_menu_shows_the_same_icon_twice() {
        let kinds = [
            MenuKind::App { pane: false },
            MenuKind::App { pane: true },
            MenuKind::Terminal { selection: true },
            MenuKind::Terminal { selection: false },
            MenuKind::Tab { closable: true },
            MenuKind::Tab { closable: false },
        ];
        let with_groups = [
            (MenuKind::Tab { closable: true }, groups(None)),
            (MenuKind::Tab { closable: true }, groups(Some(1))),
            (MenuKind::AddToGroup, groups(None)),
            (MenuKind::AddToGroup, groups(Some(1))),
            (MenuKind::Group { collapsed: true }, groups(Some(1))),
            (MenuKind::Group { collapsed: false }, groups(Some(1))),
        ];
        let kinds = kinds
            .into_iter()
            .map(|k| (k, MenuGroups::default()))
            .chain(with_groups);
        for (kind, g) in kinds {
            let m = MenuModel::with_groups(kind, &g, &crate::strings::english(), true);
            let icons: Vec<&str> = m
                .entries
                .iter()
                .filter_map(|e| e.glyph)
                .map(visible_icon)
                .collect();
            for (i, a) in icons.iter().enumerate() {
                assert!(!icons[..i].contains(a), "{kind:?}: {a:?} appears twice");
            }
        }
        // the equivalence the test relies on: the two X glyphs fold to one
        assert_eq!(visible_icon(icon::CHROME_CLOSE), visible_icon(icon::CLOSE));
    }

    /// A tab-menu pick acts on the tab the menu was opened on (here 7), whichever is active.
    #[test]
    fn a_tab_menu_pick_acts_on_its_target_tab() {
        use MenuAction::*;
        assert_eq!(tab_op(Close, 7), Some(TabOp::Close(7)));
        assert_eq!(tab_op(CloseOthers, 7), Some(TabOp::CloseOthers(7)));
        assert_eq!(tab_op(CloseAll, 7), Some(TabOp::CloseAll));
        assert_eq!(tab_op(Rename, 7), Some(TabOp::Rename(7)));
        assert_eq!(
            tab_op(Duplicate, 7),
            Some(TabOp::ActivateThen(7, Duplicate))
        );
        assert_eq!(tab_op(CopyCwd, 7), Some(TabOp::ActivateThen(7, CopyCwd)));
        assert_eq!(tab_op(AddToNewGroup, 7), Some(TabOp::AddToNewGroup(7)));
        assert_eq!(
            tab_op(AddToGroup(GroupId(3)), 7),
            Some(TabOp::AddToGroup(7, GroupId(3)))
        );
        assert_eq!(tab_op(RemoveFromGroup, 7), Some(TabOp::RemoveFromGroup(7)));
        for other in [
            NewTab,
            NewTabGroup,
            NewTabInProfileMenu,
            NewProfile,
            ManageProfiles,
            NewTabIn(2),
            AddToGroupMenu,
            EditGroup,
            CloseGroup,
            ShowSidePane,
            HideSidePane,
            Settings,
            About,
            Copy,
            Paste,
            SelectAll,
            Clear,
        ] {
            assert_eq!(
                tab_op(other, 7),
                None,
                "{other:?} is no row of the tab menu"
            );
        }
        // every row of the menu and its submenu maps: to the tab, or to the tab's group; the
        // row that opens the submenu is the app's
        for kind in [
            MenuKind::Tab { closable: true },
            MenuKind::Tab { closable: false },
            MenuKind::AddToGroup,
        ] {
            for g in [groups(None), groups(Some(2))] {
                for a in actions(kind, &g).into_iter().flatten() {
                    if a == AddToGroupMenu {
                        continue;
                    }
                    let own = g.own.unwrap_or(GroupId::NONE);
                    assert!(
                        tab_op(a, 7).is_some() != group_op(a, own).is_some(),
                        "{a:?} maps to one of the two"
                    );
                }
            }
        }
    }
}
