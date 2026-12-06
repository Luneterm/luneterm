//! The settings page (plan M10 step 6): a nav column (Back, the five sections) on the card and the
//! toolkit's `Ui::settings_page` for the content column (which scrolls it). The page replaces the
//! whole card while it is open. Every [`Settings`] field has a row here; the row's [`SettingId`]
//! says what changing it does (`settings::Effect`), and the app applies that, not this module.
//! The Profiles section (plan "profiles", step 11) is not settings: it edits the profile list
//! through [`ProfileAsk`]s the app applies, and does no file work of its own.
//!
//! The model (sections, groups, rows, option lists, how a stepper steps) is plain data and
//! functions, tested without a window; [`draw`] is the one function that touches the `Ui`.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use lune_ui::access::{Action, Node, Role, State};
use lune_ui::color::Rgba;
use lune_ui::icon;
use lune_ui::input::NamedKey;
use lune_ui::paint::Rect;
use lune_ui::scene::LayerId;
use lune_ui::strings::{DisplayFormat, StringTable};
use lune_ui::text::{Spec, Style};
use lune_ui::theme::Theme as UiTheme;
use lune_ui::ui::{RoveAxis, Sense, Ui, WidgetId};
use lune_ui::widgets::button::{ButtonKind, ButtonOptions, button_width, button_width_with};
use lune_ui::widgets::field::FieldOptions;
use lune_ui::widgets::nav_item::{NavEntry, NavLook, NavState};
use lune_ui::widgets::settings_page::SettingsPage;
use lune_ui::widgets::stepper::StepRange;

use crate::fonts;
use crate::menus::{self, MenuAction};
use crate::palettes::PALETTES;
use crate::profile_form;
use crate::profiles::blocks::{self, Item};
use crate::profiles::create;
use crate::profiles::home::{Outcome, RealPaths, Why};
use crate::profiles::{
    self, Choice, MARK_INK, NameError, Profile, ProfileColor, ProfileId, Profiles, Share, ShareRow,
    mark_letter,
};
use crate::session::MAX_SCROLLBACK;
use crate::settings::{
    BlurLevel, GlassStyle, MAX_FONT_SIZE, MAX_NAME_BYTES, MAX_SHELL_BYTES, MIN_FONT_SIZE, Motion,
    OutlineAnim, SettingId, Settings, Theme, WindowOpacity, text_ok,
};
use crate::shell::{HOST_GLASS, SWATCH};
use crate::spawn::{Os, Outcomes};
use crate::update::{Unavailable, UpdateState};

/// The card's corner radius.
const CARD_RADIUS: f32 = 8.0;
/// The nav column's width, and the control widths (the spike's).
const NAV_W: f32 = 190.0;
const TOGGLE_W: f32 = 40.0;
const TOGGLE_H: f32 = 20.0;
const COMBO_W: f32 = 230.0;
const STEPPER_W: f32 = 130.0;
const FIELD_W: f32 = 240.0;
const CONTROL_H: f32 = 32.0;
/// The section title's size.
const TITLE_SIZE: f32 = 18.0;
/// The most rows a dropdown shows before it scrolls.
const MAX_LIST_ROWS: usize = 8;
/// How far one stepper click moves the scrollback.
const SCROLLBACK_STEP: u32 = 1000;

/// The OS the glass descriptions and options are written for.
#[cfg(target_os = "macos")]
const OS: &str = "macos";
#[cfg(target_os = "windows")]
const OS: &str = "windows";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const OS: &str = "linux";

// ----------------------------------------------------------------------------------- the model

/// A page of the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    General,
    Appearance,
    Terminal,
    Profiles,
    About,
}

impl Section {
    pub const ALL: [Section; 5] = [
        Section::General,
        Section::Appearance,
        Section::Terminal,
        Section::Profiles,
        Section::About,
    ];

    fn key(self) -> &'static str {
        match self {
            Section::General => "settings.section.general",
            Section::Appearance => "settings.section.appearance",
            Section::Terminal => "settings.section.terminal",
            Section::Profiles => "settings.section.profiles",
            Section::About => "settings.section.about",
        }
    }
}

/// The control a row has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Toggle,
    Combo,
    Stepper,
    Field,
}

impl Control {
    fn width(self) -> f32 {
        match self {
            Control::Toggle => TOGGLE_W,
            Control::Combo => COMBO_W,
            Control::Stepper => STEPPER_W,
            Control::Field => FIELD_W,
        }
    }

    fn height(self) -> f32 {
        if self == Control::Toggle {
            TOGGLE_H
        } else {
            CONTROL_H
        }
    }
}

/// One row: a setting, its control and the key its strings start with (`<key>.title`,
/// `<key>.desc`, and `<key>.placeholder` for a field).
#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub id: SettingId,
    pub control: Control,
    pub key: &'static str,
}

/// A bordered group of rows under a header.
#[derive(Debug, Clone, Copy)]
pub struct Group {
    pub header: &'static str,
    pub rows: &'static [Row],
}

const fn row(id: SettingId, control: Control, key: &'static str) -> Row {
    Row { id, control, key }
}

static APPEARANCE: [Group; 2] = [
    Group {
        header: "settings.appearance.window.header",
        rows: &[
            row(
                SettingId::Theme,
                Control::Combo,
                "settings.appearance.theme",
            ),
            row(
                SettingId::Glass,
                Control::Combo,
                "settings.appearance.glass",
            ),
            row(
                SettingId::WindowOpacity,
                Control::Combo,
                "settings.appearance.windowOpacity",
            ),
            row(
                SettingId::MenuBlur,
                Control::Combo,
                "settings.appearance.menuBlur",
            ),
        ],
    },
    Group {
        header: "settings.appearance.animations.header",
        rows: &[row(
            SettingId::Motion,
            Control::Combo,
            "settings.appearance.motion",
        )],
    },
];

static TERMINAL: [Group; 3] = [
    Group {
        header: "settings.terminal.appearance.header",
        rows: &[
            row(
                SettingId::Font,
                Control::Combo,
                "settings.terminal.appearance.font",
            ),
            row(
                SettingId::FontSize,
                Control::Stepper,
                "settings.terminal.appearance.fontSize",
            ),
            row(
                SettingId::FontSmoothing,
                Control::Toggle,
                "settings.terminal.appearance.fontSmoothing",
            ),
            row(
                SettingId::Ligatures,
                Control::Toggle,
                "settings.terminal.appearance.ligatures",
            ),
            row(
                SettingId::SelectionHugsText,
                Control::Toggle,
                "settings.terminal.appearance.selectionHugsText",
            ),
            row(
                SettingId::AutoHideScrollbar,
                Control::Toggle,
                "settings.terminal.appearance.autoHideScrollbar",
            ),
            row(
                SettingId::Palette,
                Control::Combo,
                "settings.terminal.appearance.colorTheme",
            ),
            row(
                SettingId::GlassyBackgrounds,
                Control::Toggle,
                "settings.terminal.appearance.glassyBackgrounds",
            ),
            row(
                SettingId::AnimateOutline,
                Control::Toggle,
                "settings.terminal.appearance.runningOutline",
            ),
            row(
                SettingId::Outline,
                Control::Combo,
                "settings.terminal.appearance.runningOutlineStyle",
            ),
            row(
                SettingId::OutlineFullScreen,
                Control::Toggle,
                "settings.terminal.appearance.runningOutlineFullScreen",
            ),
        ],
    },
    Group {
        header: "settings.terminal.session.header",
        rows: &[
            row(
                SettingId::Scrollback,
                Control::Stepper,
                "settings.terminal.session.scrollback",
            ),
            row(
                SettingId::DefaultCwd,
                Control::Field,
                "settings.terminal.session.defaultCwd",
            ),
            row(
                SettingId::Shell,
                Control::Field,
                "settings.terminal.session.shell",
            ),
            row(
                SettingId::ShellArgs,
                Control::Field,
                "settings.terminal.session.shellArgs",
            ),
            row(
                SettingId::ReportIterm2,
                Control::Toggle,
                "settings.terminal.session.iterm2Compat",
            ),
            row(
                SettingId::ShellIntegration,
                Control::Toggle,
                "settings.terminal.session.shellIntegration",
            ),
        ],
    },
    Group {
        header: "settings.terminal.behavior.header",
        rows: &[
            row(
                SettingId::CopyOnSelect,
                Control::Toggle,
                "settings.terminal.behavior.copyOnSelect",
            ),
            row(
                SettingId::ConfirmClose,
                Control::Toggle,
                "settings.terminal.behavior.confirmClose",
            ),
            row(
                SettingId::OscClipboard,
                Control::Toggle,
                "settings.terminal.behavior.oscClipboard",
            ),
            row(
                SettingId::OscNotifications,
                Control::Toggle,
                "settings.terminal.behavior.oscNotifications",
            ),
            row(
                SettingId::TabControl,
                Control::Toggle,
                "settings.terminal.behavior.tabControl",
            ),
            row(
                SettingId::OptionAsMeta,
                Control::Toggle,
                "settings.terminal.behavior.optionAsMeta",
            ),
        ],
    },
];

/// The General section: what is about the app as a whole, not about a terminal or the look. The
/// rows keep their string keys from where they were (the updates toggle was on About, efficiency
/// mode on Terminal > Behavior).
static GENERAL: [Group; 2] = [
    Group {
        header: "settings.general.updates.header",
        rows: &[row(
            SettingId::AutoUpdateCheck,
            Control::Toggle,
            "settings.about.updates.auto",
        )],
    },
    Group {
        header: "settings.general.background.header",
        rows: &[row(
            SettingId::EfficiencyMode,
            Control::Toggle,
            "settings.terminal.behavior.efficiencyMode",
        )],
    },
];

/// The About section has no setting rows: the app, its version with the update check, the notices
/// (drawn by [`about`]).
static ABOUT: [Group; 0] = [];

/// The groups of a section (About has none: it is text and the update check; Profiles has none:
/// it draws the profile list and the selected one's detail).
pub fn groups(section: Section) -> &'static [Group] {
    match section {
        Section::General => &GENERAL,
        Section::Appearance => &APPEARANCE,
        Section::Terminal => &TERMINAL,
        Section::About | Section::Profiles => &ABOUT,
    }
}

/// The notices of the About section: `(name key, licence key)`. Only what this build carries.
const NOTICES: [(&str, &str); 7] = [
    (
        "settings.about.notice.xtermjs",
        "settings.about.notice.xtermjs.license",
    ),
    (
        "settings.about.notice.avalonia",
        "settings.about.notice.avalonia.license",
    ),
    (
        "settings.about.notice.xtermnet",
        "settings.about.notice.xtermnet.license",
    ),
    (
        "settings.about.notice.rznmono",
        "settings.about.notice.rznmono.license",
    ),
    (
        "settings.about.notice.nerdicons",
        "settings.about.notice.nerdicons.license",
    ),
    (
        "settings.about.notice.rznsans",
        "settings.about.notice.rznsans.license",
    ),
    (
        "settings.about.notice.platform",
        "settings.about.notice.platform.license",
    ),
];

/// The key of the description of `row`: the glass, glassy backgrounds and efficiency rows' depend on the OS.
fn desc_key(row: &Row) -> String {
    if row.id == SettingId::Glass
        || row.id == SettingId::GlassyBackgrounds
        || row.id == SettingId::EfficiencyMode
    {
        format!("{}.desc.{OS}", row.key)
    } else {
        format!("{}.desc", row.key)
    }
}

/// The keys of the option list of a combo row, in the order of [`selected`] and [`choose`].
fn option_keys(id: SettingId) -> Vec<String> {
    let numbered = |base: &str, n: usize| (0..n).map(|i| format!("{base}.{i}")).collect();
    match id {
        SettingId::Theme => numbered("settings.appearance.theme.option", Theme::ALL.len()),
        SettingId::Glass if !HOST_GLASS => vec![format!(
            "settings.appearance.glass.option.{OS}.{}",
            GlassStyle::ALL.len() - 1
        )],
        SettingId::Glass => numbered(
            &format!("settings.appearance.glass.option.{OS}"),
            GlassStyle::ALL.len(),
        ),
        SettingId::MenuBlur => {
            numbered("settings.appearance.menuBlur.option", BlurLevel::ALL.len())
        }
        SettingId::WindowOpacity => numbered(
            "settings.appearance.windowOpacity.option",
            WindowOpacity::ALL.len(),
        ),
        SettingId::Motion => numbered("settings.appearance.motion.option", Motion::ALL.len()),
        SettingId::Outline => numbered(
            "settings.terminal.appearance.runningOutlineStyle.option",
            OutlineAnim::ALL.len(),
        ),
        _ => Vec::new(),
    }
}

/// The labels of a combo row's options.
pub fn options(strings: &StringTable, id: SettingId) -> Vec<String> {
    match id {
        SettingId::Palette => PALETTES.iter().map(|p| p.name.to_owned()).collect(),
        // The built-in font only: the font row's real list has the headings and the installed
        // system fonts, see [`font_rows`].
        SettingId::Font => vec![fonts::MONO_FONT.to_owned()],
        _ => option_keys(id)
            .iter()
            .map(|k| strings.tr(k).to_owned())
            .collect(),
    }
}

/// The index in [`options`] of the value `settings` holds for `id`.
pub fn selected(settings: &Settings, id: SettingId) -> usize {
    let pos = |all: &[&str], name: &str| all.iter().position(|n| *n == name).unwrap_or(0);
    match id {
        SettingId::Theme => Theme::ALL
            .iter()
            .position(|t| *t == settings.theme)
            .unwrap_or(0),
        // Linux has the one option, Off.
        SettingId::Glass if !HOST_GLASS => 0,
        SettingId::Glass => GlassStyle::ALL
            .iter()
            .position(|g| *g == settings.glass)
            .unwrap_or(0),
        SettingId::MenuBlur => BlurLevel::ALL
            .iter()
            .position(|b| *b == settings.menu_blur)
            .unwrap_or(0),
        SettingId::WindowOpacity => WindowOpacity::ALL
            .iter()
            .position(|w| *w == settings.window_opacity)
            .unwrap_or(0),
        SettingId::Motion => Motion::ALL
            .iter()
            .position(|m| *m == settings.motion)
            .unwrap_or(0),
        SettingId::Outline => OutlineAnim::ALL
            .iter()
            .position(|o| *o == settings.outline)
            .unwrap_or(0),
        SettingId::Palette => {
            let names: Vec<&str> = PALETTES.iter().map(|p| p.name).collect();
            pos(&names, &settings.palette)
        }
        SettingId::Font => 0,
        _ => 0,
    }
}

/// Sets the value of option `i` of `id`; an index past the list changes nothing.
pub fn choose(settings: &mut Settings, id: SettingId, i: usize) {
    match id {
        SettingId::Theme => {
            if let Some(t) = Theme::ALL.get(i) {
                settings.theme = *t;
            }
        }
        SettingId::Glass if !HOST_GLASS => {}
        SettingId::Glass => {
            if let Some(g) = GlassStyle::ALL.get(i) {
                settings.glass = *g;
            }
        }
        SettingId::MenuBlur => {
            if let Some(b) = BlurLevel::ALL.get(i) {
                settings.menu_blur = *b;
            }
        }
        SettingId::WindowOpacity => {
            if let Some(w) = WindowOpacity::ALL.get(i) {
                settings.window_opacity = *w;
            }
        }
        SettingId::Motion => {
            if let Some(m) = Motion::ALL.get(i) {
                settings.motion = *m;
            }
        }
        SettingId::Outline => {
            if let Some(o) = OutlineAnim::ALL.get(i) {
                settings.outline = *o;
            }
        }
        SettingId::Palette => {
            if let Some(p) = PALETTES.get(i) {
                settings.palette = p.name.to_owned();
            }
        }
        // RznMono, the default, is saved as the empty name.
        SettingId::Font => {
            if i == 0 {
                settings.font = String::new();
            }
        }
        _ => {}
    }
}

/// One row of the font combo: a heading or a font that can be picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontRow {
    /// A disabled label ("BUILT-IN", "SYSTEM"): never picked, skipped by the keys.
    Heading(String),
    /// A font: the family shown, and the name saved when it is picked (RznMono saves `""`).
    Pick { family: &'static str, saved: String },
}

impl FontRow {
    /// The text the combo draws for the row.
    pub fn label(&self) -> &str {
        match self {
            FontRow::Heading(t) => t,
            FontRow::Pick { family, .. } => family,
        }
    }
}

/// The font combo's rows: `Built-in`, RznMono, then, when `system` (the installed curated fonts,
/// [`fonts::system_fonts`]) is not empty, `System` and each of them.
pub fn font_rows(strings: &StringTable, system: &[&'static str]) -> Vec<FontRow> {
    let mut rows = vec![
        FontRow::Heading(
            strings
                .tr("settings.terminal.appearance.font.group.builtin")
                .to_owned(),
        ),
        FontRow::Pick {
            family: fonts::MONO_FONT,
            saved: String::new(),
        },
    ];
    if !system.is_empty() {
        rows.push(FontRow::Heading(
            strings
                .tr("settings.terminal.appearance.font.group.system")
                .to_owned(),
        ));
        rows.extend(system.iter().map(|f| FontRow::Pick {
            family: f,
            saved: (*f).to_owned(),
        }));
    }
    rows
}

/// The index in [`font_rows`] of the font the terminal draws with: a saved name that is not
/// available (uninstalled, not curated, from an older build) shows RznMono.
pub fn font_selected(settings: &Settings, rows: &[FontRow], system: &[&str]) -> usize {
    let family = fonts::terminal_family(&settings.font, system);
    rows.iter()
        .position(|r| matches!(r, FontRow::Pick { family: f, .. } if *f == family))
        .unwrap_or(1)
}

/// Picks row `i` of [`font_rows`]: a heading or an index past the list changes nothing.
pub fn font_choose(settings: &mut Settings, rows: &[FontRow], i: usize) {
    if let Some(FontRow::Pick { saved, .. }) = rows.get(i) {
        settings.font.clone_from(saved);
    }
}

/// The flag a toggle row shows.
pub fn flag(settings: &Settings, id: SettingId) -> Option<bool> {
    Some(match id {
        SettingId::FontSmoothing => settings.font_smoothing,
        SettingId::Ligatures => settings.ligatures,
        SettingId::SelectionHugsText => settings.selection_hugs_text,
        SettingId::GlassyBackgrounds => settings.glassy_backgrounds,
        SettingId::AutoHideScrollbar => settings.auto_hide_scrollbar,
        SettingId::AnimateOutline => settings.animate_outline,
        SettingId::OutlineFullScreen => settings.outline_full_screen,
        SettingId::ReportIterm2 => settings.report_iterm2,
        SettingId::ShellIntegration => settings.shell_integration,
        SettingId::ConfirmClose => settings.confirm_close,
        SettingId::OscClipboard => settings.osc_clipboard,
        SettingId::OptionAsMeta => settings.option_as_meta,
        SettingId::CopyOnSelect => settings.copy_on_select,
        SettingId::OscNotifications => settings.osc_notifications,
        SettingId::TabControl => settings.tab_control,
        SettingId::EfficiencyMode => settings.efficiency_mode,
        SettingId::AutoUpdateCheck => settings.auto_update_check,
        _ => return None,
    })
}

/// Sets the flag of a toggle row; any other id changes nothing.
pub fn set_flag(settings: &mut Settings, id: SettingId, on: bool) {
    match id {
        SettingId::FontSmoothing => settings.font_smoothing = on,
        SettingId::Ligatures => settings.ligatures = on,
        SettingId::SelectionHugsText => settings.selection_hugs_text = on,
        SettingId::GlassyBackgrounds => settings.glassy_backgrounds = on,
        SettingId::AutoHideScrollbar => settings.auto_hide_scrollbar = on,
        SettingId::AnimateOutline => settings.animate_outline = on,
        SettingId::OutlineFullScreen => settings.outline_full_screen = on,
        SettingId::ReportIterm2 => settings.report_iterm2 = on,
        SettingId::ShellIntegration => settings.shell_integration = on,
        SettingId::ConfirmClose => settings.confirm_close = on,
        SettingId::OscClipboard => settings.osc_clipboard = on,
        SettingId::OptionAsMeta => settings.option_as_meta = on,
        SettingId::CopyOnSelect => settings.copy_on_select = on,
        SettingId::OscNotifications => settings.osc_notifications = on,
        SettingId::TabControl => settings.tab_control = on,
        SettingId::EfficiencyMode => settings.efficiency_mode = on,
        SettingId::AutoUpdateCheck => settings.auto_update_check = on,
        _ => {}
    }
}

/// The number a stepper row shows and its range.
pub fn number(settings: &Settings, id: SettingId) -> Option<(u32, StepRange)> {
    let range = |min: u32, max: u32, step: u32| StepRange {
        min: f64::from(min),
        max: f64::from(max),
        step: f64::from(step),
    };
    let max_scrollback = u32::try_from(MAX_SCROLLBACK).unwrap_or(u32::MAX);
    match id {
        SettingId::FontSize => Some((settings.font_size, range(MIN_FONT_SIZE, MAX_FONT_SIZE, 1))),
        SettingId::Scrollback => Some((
            settings.scrollback,
            range(0, max_scrollback, SCROLLBACK_STEP),
        )),
        _ => None,
    }
}

/// The value after `steps` clicks on a stepper row (negative is minus), kept in its range.
pub fn step_number(id: SettingId, value: u32, steps: i32) -> u32 {
    let max_scrollback = u32::try_from(MAX_SCROLLBACK).unwrap_or(u32::MAX);
    let (min, max, by) = match id {
        SettingId::FontSize => (MIN_FONT_SIZE, MAX_FONT_SIZE, 1),
        SettingId::Scrollback => (0, max_scrollback, SCROLLBACK_STEP),
        _ => return value,
    };
    let moved = i64::from(value) + i64::from(steps) * i64::from(by);
    u32::try_from(moved.clamp(i64::from(min), i64::from(max))).unwrap_or(min)
}

/// Sets the number of a stepper row, kept in its range.
pub fn set_number(settings: &mut Settings, id: SettingId, value: u32) {
    let Some((_, range)) = number(settings, id) else {
        return;
    };
    let value = value.clamp(range.min as u32, range.max as u32);
    match id {
        SettingId::FontSize => settings.font_size = value,
        SettingId::Scrollback => settings.scrollback = value,
        _ => {}
    }
}

/// The longest a text row may be, in bytes.
fn text_max(id: SettingId) -> usize {
    match id {
        SettingId::DefaultCwd => crate::cwd::MAX_CWD_BYTES,
        SettingId::Shell | SettingId::ShellArgs => MAX_SHELL_BYTES,
        _ => MAX_NAME_BYTES,
    }
}

/// Which text buffer a field row edits.
fn text_slot(id: SettingId) -> Option<usize> {
    match id {
        SettingId::DefaultCwd => Some(0),
        SettingId::Shell => Some(1),
        SettingId::ShellArgs => Some(2),
        _ => None,
    }
}

/// The text a field row holds.
pub fn text(settings: &Settings, id: SettingId) -> Option<&str> {
    match id {
        SettingId::DefaultCwd => Some(&settings.default_cwd),
        SettingId::Shell => Some(&settings.shell),
        SettingId::ShellArgs => Some(&settings.shell_args),
        _ => None,
    }
}

/// Sets the text of a field row when it is acceptable (length and no control character); returns
/// whether it was taken. A refused text leaves the setting as it was.
pub fn set_text(settings: &mut Settings, id: SettingId, value: &str) -> bool {
    if !text_ok(value, text_max(id)) {
        return false;
    }
    match id {
        SettingId::DefaultCwd => settings.default_cwd = value.to_owned(),
        SettingId::Shell => settings.shell = value.to_owned(),
        SettingId::ShellArgs => settings.shell_args = value.to_owned(),
        _ => return false,
    }
    true
}

/// Every string key the page asks for (the strings test checks each is present).
pub fn required_keys() -> Vec<String> {
    let mut keys: Vec<String> = [
        "settings.nav.back",
        "settings.nav.heading",
        "settings.nav.name",
        "settings.page.name",
        "settings.about.name",
        "settings.about.version",
        "settings.about.blurb",
        "settings.about.notices",
        "settings.about.updates.check",
        "settings.about.updates.download",
        "settings.about.updates.restart",
        "settings.about.updates.status.idle",
        "settings.about.updates.status.checking",
        "settings.about.updates.status.upToDate",
        "settings.about.updates.status.available",
        "settings.about.updates.status.downloading",
        "settings.about.updates.status.ready",
        "settings.about.updates.status.failed",
        "settings.about.updates.status.notInstalled",
        "settings.about.updates.status.broken",
        "luneui.settings-page.restart-message",
        "luneui.settings-page.restart-action",
        "settings.terminal.appearance.font.group.builtin",
        "settings.terminal.appearance.font.group.system",
    ]
    .iter()
    .map(|k| (*k).to_owned())
    .collect();
    for s in Section::ALL {
        keys.push(s.key().to_owned());
        for g in groups(s) {
            keys.push(g.header.to_owned());
            for r in g.rows {
                keys.push(format!("{}.title", r.key));
                keys.push(desc_key(r));
                if r.control == Control::Field {
                    keys.push(format!("{}.placeholder", r.key));
                }
                keys.extend(option_keys(r.id));
            }
        }
    }
    for (name, license) in NOTICES {
        keys.push(name.to_owned());
        keys.push(license.to_owned());
    }
    keys.extend(profile_keys());
    keys
}

// ----------------------------------------------------------------------------------- the layout

/// Where the page puts things inside the card (logical px). At 1040x660 the card is
/// (10, 34, 1020, 616).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageLayout {
    pub card: Rect,
    /// The `Back to terminal` row.
    pub back: Rect,
    /// Where the `SETTINGS` heading's text starts.
    pub heading: (f32, f32),
    /// The section list's top left and width.
    pub nav: Rect,
    pub divider: Rect,
    /// The toolkit page's rect: 4 px inside the card's top, right and bottom, because its right
    /// corners are square and only its top left is rounded.
    pub page: Rect,
}

impl PageLayout {
    pub fn new(card: Rect) -> PageLayout {
        let back = Rect::new(card.x + 10.0, card.y + 12.0, NAV_W, CONTROL_H);
        let nav = Rect::new(back.x, back.bottom() + 40.0, NAV_W, 0.0);
        let divider = Rect::new(
            nav.right() + 10.0,
            card.y + 12.0,
            1.0,
            (card.h - 24.0).max(0.0),
        );
        let page_x = divider.right() + 4.0;
        PageLayout {
            card,
            back,
            heading: (card.x + 18.0, back.bottom() + 16.0),
            nav,
            divider,
            page: Rect::new(
                page_x,
                card.y + 4.0,
                (card.right() - 4.0 - page_x).max(0.0),
                (card.h - 8.0).max(0.0),
            ),
        }
    }

    /// The toolkit page's content viewport: its host inset.
    pub fn viewport(&self) -> Rect {
        let pad = lune_ui::widgets::settings_page::HOST_PAD;
        Rect::new(
            self.page.x + pad,
            self.page.y + pad,
            (self.page.w - 2.0 * pad).max(0.0),
            (self.page.h - 2.0 * pad).max(0.0),
        )
    }
}

// ------------------------------------------------------------------------------ the Profiles model

/// What the Profiles section is drawn from; the app lends it, the page reads it only.
#[derive(Clone, Copy)]
pub struct ProfilesView<'a> {
    pub list: &'a Profiles,
    /// What the last `reconcile` did to each target of a profile's dotfiles.
    pub outcomes: &'a HashMap<ProfileId, Outcomes>,
    /// The app's config directory (the profile homes are under it); `None` without one.
    pub config_dir: Option<&'a Path>,
    /// The real home (D23); `None` when it could not be told.
    pub real: Option<&'a RealPaths>,
    pub os: Os,
}

impl std::fmt::Debug for ProfilesView<'_> {
    /// A count only: names and paths are the user's.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfilesView")
            .field("profiles", &self.list.list.len())
            .finish_non_exhaustive()
    }
}

/// What the Profiles section asks of the app (11.4). The page does no file work: the app applies
/// each ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileAsk {
    /// A row of the list was chosen.
    Select(Choice),
    /// "New Profile…".
    New,
    /// The name field was saved: a name the rules accept, other than the saved one.
    Rename(ProfileId, String),
    Recolour(ProfileId, ProfileColor),
    /// A sharing toggle: the row and its new state.
    SetShare(ProfileId, ShareRow, bool),
    /// "Use for new tabs": the profile, or `None` for Default.
    SetNewTab(Option<ProfileId>),
    /// Show the profile's home folder in the system's file manager.
    Reveal(ProfileId),
    /// "Delete Profile…".
    Delete(ProfileId),
}

/// What the Profiles section remembers between frames.
#[derive(Debug, Clone)]
pub struct ProfilesState {
    /// The selected row.
    pub selected: Choice,
    /// The name field of the selected profile.
    name: Option<NameEdit>,
}

impl Default for ProfilesState {
    fn default() -> ProfilesState {
        ProfilesState {
            selected: Choice::Default,
            name: None,
        }
    }
}

/// The name field's text, and what it started from.
#[derive(Clone)]
struct NameEdit {
    id: ProfileId,
    /// The saved name the text started from, or the one last asked for.
    source: String,
    text: String,
    /// The field had the keyboard in the last frame it was drawn.
    focused: bool,
}

impl std::fmt::Debug for NameEdit {
    /// The text is what the user types: not printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NameEdit").finish_non_exhaustive()
    }
}

impl ProfilesState {
    /// The name field of profile `p`, holding its saved name unless an edit of it is under way.
    fn name_edit(&mut self, p: &Profile) -> &mut NameEdit {
        let current = matches!(&self.name, Some(e) if e.id == p.id && e.source == p.name);
        if !current {
            self.name = None;
        }
        self.name.get_or_insert_with(|| NameEdit {
            id: p.id.clone(),
            source: p.name.clone(),
            text: p.name.clone(),
            focused: false,
        })
    }

    /// The page is left: what the name field holds is asked for, and the field forgets the
    /// keyboard.
    pub fn leave(&mut self, list: &Profiles) -> Option<ProfileAsk> {
        let ask = self.flush_name(list);
        self.name = None;
        ask
    }

    /// The rename the name field's edit asks for, if it is one the rules accept and differs from
    /// the saved name. Called on Enter, when the field loses the keyboard, and before the edit is
    /// dropped (another row, another section, the page closing). A name the rules refuse asks
    /// nothing and stays in the field, marked.
    pub fn flush_name(&mut self, list: &Profiles) -> Option<ProfileAsk> {
        let edit = self.name.as_mut()?;
        let saved = list.usable(&edit.id)?;
        if edit.text == saved.name {
            return None;
        }
        let name = list.valid_name(&edit.text, Some(&edit.id)).ok()?;
        edit.source.clone_from(&name);
        edit.text.clone_from(&name);
        (name != saved.name).then(|| ProfileAsk::Rename(edit.id.clone(), name))
    }
}

/// The rows of the list, in order: Default, then each profile.
fn list_choices(list: &Profiles) -> Vec<Choice> {
    std::iter::once(Choice::Default)
        .chain(list.list.iter().map(|p| Choice::Profile(p.id.clone())))
        .collect()
}

/// The selection `step` rows from `from` (Up is -1, Down 1), kept inside the list.
fn selection_step(list: &Profiles, from: &Choice, step: isize) -> Choice {
    let rows = list_choices(list);
    let at = rows.iter().position(|c| c == from).unwrap_or(0);
    let to = at.saturating_add_signed(step).min(rows.len() - 1);
    rows[to].clone()
}

/// Where the selection goes when profile `removed` leaves the list (11.3a): the row above it.
/// Called with the list as it was before the removal.
pub fn selection_after_removal(list: &Profiles, removed: &ProfileId) -> Choice {
    selection_step(list, &Choice::Profile(removed.clone()), -1)
}

/// What a profile's list row says about its sharing: the rows of this system that are on (11.2).
fn share_summary(strings: &StringTable, share: Share, os: Os) -> String {
    let rows = ShareRow::shown(os);
    let on = rows.iter().filter(|r| share.get(**r)).count();
    if on == 0 {
        strings.tr("profile.page.sharesNone").to_owned()
    } else {
        strings.tr_fmt("profile.page.shares", &[&on, &rows.len()], &DisplayFormat)
    }
}

/// The file item a sharing row writes blocks for; the cloud row has none (D5).
fn row_item(row: ShareRow) -> Option<Item> {
    match row {
        ShareRow::Shell => Some(Item::Shell),
        ShareRow::Powershell => Some(Item::Powershell),
        ShareRow::Git => Some(Item::Git),
        ShareRow::Cloud => None,
    }
}

/// A target's path in the profile home, as the system writes it.
fn file_name(rel: &[&str], os: Os) -> String {
    rel.join(if os == Os::Windows { "\\" } else { "/" })
}

/// A line under a sharing row: its words, and the file named in them (drawn in the mono face).
#[derive(Debug, Clone, PartialEq, Eq)]
struct StatusLine {
    text: String,
    file: Option<String>,
}

/// The line under a sharing row (11.5): why its file was left alone, for the first skipped target
/// of the row's item; from a Luneterm started inside a profile (D23), that sharing cannot be
/// changed. `None` for the cloud row and when nothing was skipped.
fn row_status(
    strings: &StringTable,
    row: ShareRow,
    outcomes: Option<&Outcomes>,
    nested: bool,
    os: Os,
) -> Option<StatusLine> {
    let item = row_item(row)?;
    let nested_line = || StatusLine {
        text: strings.tr("profile.page.status.nested").to_owned(),
        file: None,
    };
    if nested {
        return Some(nested_line());
    }
    let (target, why) = outcomes?.iter().find_map(|(t, o)| match o {
        Outcome::Skipped(why) if t.item == item => Some((t, *why)),
        _ => None,
    })?;
    let key = match why {
        Why::Nested => return Some(nested_line()),
        Why::Link => "profile.page.status.link",
        Why::NotAFile => "profile.page.status.notFile",
        Why::TooLarge => "profile.page.status.tooLarge",
        Why::Damaged => "profile.page.status.damaged",
        Why::Utf16 => "profile.page.status.utf16",
        Why::NotOwned | Why::BadPath | Why::Io(_) => "profile.page.status.failed",
    };
    let file = file_name(target.rel, os);
    Some(StatusLine {
        text: strings.tr_fmt(key, &[&file], &DisplayFormat),
        file: Some(file),
    })
}

/// The title of a sharing row (the New Profile dialog's).
fn share_title_key(row: ShareRow) -> &'static str {
    match row {
        ShareRow::Shell => "profile.share.shell",
        ShareRow::Powershell => "profile.share.powershell",
        ShareRow::Git => "profile.share.git",
        ShareRow::Cloud => "profile.share.cloud",
    }
}

/// The string of the button that shows a home folder.
fn reveal_key(os: Os) -> &'static str {
    match os {
        Os::Macos => "profile.page.reveal.macos",
        Os::Windows => "profile.page.reveal.windows",
        Os::Linux => "profile.page.reveal.linux",
    }
}

/// Every string key the Profiles section asks for.
fn profile_keys() -> Vec<String> {
    let mut keys: Vec<String> = [
        "profile.page.intro",
        "profile.page.list",
        "profile.page.defaultHome",
        "profile.page.sharesNone",
        "profile.page.shares",
        "profile.page.deleting",
        "profile.page.defaultText",
        "profile.page.name.title",
        "profile.page.name.desc",
        "profile.page.name.empty",
        "profile.page.color.title",
        "profile.page.color.desc",
        "profile.page.home.title",
        "profile.page.revealFailed",
        "profile.page.newTab.title",
        "profile.page.newTab.desc",
        "profile.page.shared.title",
        "profile.page.shared.desc",
        "profile.page.cloud.desc",
        "profile.page.git.note",
        "profile.page.ssh",
        "profile.page.delete",
        "profile.page.status.link",
        "profile.page.status.notFile",
        "profile.page.status.tooLarge",
        "profile.page.status.damaged",
        "profile.page.status.utf16",
        "profile.page.status.failed",
        "profile.page.status.nested",
    ]
    .iter()
    .map(|k| (*k).to_owned())
    .collect();
    keys.extend(
        [Os::Macos, Os::Windows, Os::Linux]
            .into_iter()
            .map(|os| reveal_key(os).to_owned()),
    );
    keys
}

// ------------------------------------------------------------------------- the Profiles drawing

/// Where the intro starts under the page's title; between two cards, and over the delete button.
const INTRO_Y: f32 = 32.0;
const PROFILE_CARD_GAP: f32 = 16.0;
/// A detail card: the heading's top, where its content starts, the side inset of its text, and
/// under the last row.
const HEADING_Y: f32 = 14.0;
const BODY_Y: f32 = 44.0;
const BODY_X: f32 = 16.0;
const BODY_END: f32 = 6.0;
/// The list card's padding, a row's height, radius and side padding.
const LIST_PAD: f32 = 6.0;
const LIST_ROW_H: f32 = 52.0;
const LIST_ROW_RADIUS: f32 = 7.0;
const LIST_ROW_PAD: f32 = 10.0;
/// A list row's mark, its radius and the gap to the text; between the name and the path; the gap
/// the path keeps from the summary.
const LIST_MARK: f32 = 22.0;
const LIST_MARK_RADIUS: f32 = 6.0;
const LIST_MARK_GAP: f32 = 12.0;
const PATH_GAP: f32 = 3.0;
const SUMMARY_GAP: f32 = 16.0;
/// The mono face's line height.
const MONO_LINE: f32 = 16.0;
/// Between a description and its status line, and between the field and its error.
const UNDER_GAP: f32 = 4.0;

/// The style of the pages' descriptions (the setting rows' text).
fn desc_style(theme: &UiTheme) -> Style {
    Style::ui(theme.font_s + 0.5, theme.fg_secondary)
}

/// The mono face in the quiet colour: paths and file names.
fn mono_style(theme: &UiTheme) -> Style {
    Style::mono(theme.font_s, MONO_LINE, theme.fg_tertiary)
}

/// A profile's home as shown: the real home as `~` (empty without a config directory).
fn profile_home_text(view: ProfilesView<'_>, id: &ProfileId) -> String {
    let Some(config) = view.config_dir else {
        return String::new();
    };
    let config = std::path::absolute(config).unwrap_or_else(|_| config.to_path_buf());
    let real = view.real.map(|r| r.home.as_path());
    create::tilde(&profiles::home_dir(&config, id), real)
}

/// The files a file item writes, by their own names, once each.
fn files_text(item: Item, os: Os) -> String {
    let mut names: Vec<&str> = Vec::new();
    for target in blocks::targets(item, os) {
        if let Some(name) = target.rel.last()
            && !names.contains(name)
        {
            names.push(name);
        }
    }
    names.join(" ")
}

/// One row of the list.
struct ListRow {
    choice: Choice,
    name: String,
    path: String,
    /// What it shares, or that it is being deleted; Default says nothing.
    summary: String,
    /// The mark's colour and letter; Default has neither (a dashed outline).
    color: Option<[u8; 3]>,
    letter: Option<char>,
}

fn list_rows(strings: &StringTable, view: ProfilesView<'_>) -> Vec<ListRow> {
    let home = view
        .real
        .map_or_else(|| "~".to_owned(), |r| r.home.display().to_string());
    let default = ListRow {
        choice: Choice::Default,
        name: strings.tr("profile.default").to_owned(),
        path: strings.tr_fmt("profile.page.defaultHome", &[&home], &DisplayFormat),
        summary: String::new(),
        color: None,
        letter: None,
    };
    std::iter::once(default)
        .chain(view.list.list.iter().map(|p| ListRow {
            choice: Choice::Profile(p.id.clone()),
            name: p.name.clone(),
            path: profile_home_text(view, &p.id),
            summary: if view.list.is_deleting(&p.id) {
                strings.tr("profile.page.deleting").to_owned()
            } else {
                share_summary(strings, p.share, view.os)
            },
            color: Some(p.color.rgb()),
            letter: mark_letter(&p.name),
        }))
        .collect()
}

/// The points of a rounded square's outline, four chords to a corner (the dashed mark's path).
fn rounded_points(r: Rect, radius: f32) -> Vec<[f32; 2]> {
    const CHORDS: usize = 4;
    let k = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let corners = [
        (r.right() - k, r.y + k, -std::f32::consts::FRAC_PI_2),
        (r.right() - k, r.bottom() - k, 0.0),
        (r.x + k, r.bottom() - k, std::f32::consts::FRAC_PI_2),
        (r.x + k, r.y + k, std::f32::consts::PI),
    ];
    corners
        .into_iter()
        .flat_map(|(cx, cy, start)| {
            (0..=CHORDS).map(move |i| {
                let a = start + std::f32::consts::FRAC_PI_2 * i as f32 / CHORDS as f32;
                [cx + k * a.cos(), cy + k * a.sin()]
            })
        })
        .collect()
}

/// A list row's mark in `r`: the menus' at the list's size, filled with its letter, or the dashed
/// outline of Default.
fn list_mark(ui: &mut Ui<'_>, r: Rect, color: Option<[u8; 3]>, letter: Option<char>) {
    let theme = *ui.theme();
    let Some([red, green, blue]) = color else {
        // The stroke is centred on its path, so the outline sits half a pixel inside.
        let path = Rect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0);
        ui.painter().dash(
            &rounded_points(path, LIST_MARK_RADIUS - 0.5),
            true,
            1.0,
            2.0,
            2.0,
            theme.menu_text_quaternary,
        );
        return;
    };
    ui.painter()
        .fill(r, LIST_MARK_RADIUS, [red, green, blue, 0xFF]);
    if let Some(letter) = letter {
        let [r_, g_, b_] = MARK_INK;
        let spec = Spec::plain(
            letter.to_string(),
            Style::ui(theme.font_s, [r_, g_, b_, 0xFF]).medium(),
        );
        ui.painter().text_centered(&spec, r);
    }
}

/// A card's ring over `x`, from `y` to `bottom` (a group's look).
fn card_ring(ui: &mut Ui<'_>, x: f32, y: f32, w: f32, bottom: f32) {
    let theme = *ui.theme();
    ui.painter().ring(
        Rect::new(x, y, w, bottom - y),
        CARD_RADIUS,
        1.0,
        theme.border,
        false,
    );
}

/// A card's heading, as a group's header (a long profile name is cut).
fn card_heading(ui: &mut Ui<'_>, text: &str, x: f32, y: f32, w: f32) {
    let theme = *ui.theme();
    let spec = Spec::plain(text, Style::ui(theme.font_m, theme.fg_primary).medium());
    let p = ui.painter();
    let spec = p.elide(&spec, (w - 2.0 * BODY_X).max(0.0));
    p.text(&spec, x + BODY_X, y + HEADING_Y);
}

/// A paragraph at `(x, y)` wrapped to `w`; returns its height.
fn paragraph(ui: &mut Ui<'_>, text: &str, x: f32, y: f32, w: f32) -> f32 {
    let theme = *ui.theme();
    let spec = Spec::plain(text, desc_style(&theme)).wrapped(w);
    ui.painter().text(&spec, x, y).1
}

/// The list card at `(x, y)`: Default, the profiles and "New Profile…". Returns its bottom.
#[allow(clippy::too_many_arguments)]
fn profile_list(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    view: ProfilesView<'_>,
    selected: &Choice,
    x: f32,
    y: f32,
    w: f32,
    out: &mut PageOut,
) -> f32 {
    let theme = *ui.theme();
    let rows = list_rows(strings, view);
    let rects: Vec<Rect> = (0..rows.len())
        .map(|i| {
            Rect::new(
                x + LIST_PAD,
                y + LIST_PAD + i as f32 * LIST_ROW_H,
                w - 2.0 * LIST_PAD,
                LIST_ROW_H,
            )
        })
        .collect();
    let items: Vec<(WidgetId, bool)> = rows
        .iter()
        .map(|r| {
            let id = match &r.choice {
                Choice::Default => ui.id(("profile-row", "")),
                Choice::Profile(p) => ui.id(("profile-row", p.as_str())),
            };
            (id, true)
        })
        .collect();
    // One tab stop: the selected row, moved by Up and Down.
    let active = rows.iter().position(|r| &r.choice == selected);
    let stop = ui.rove_stop(&items, active);
    let mut looks = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let sense = if stop == Some(i) {
            Sense::CLICK_FOCUS
        } else {
            Sense::CLICK_ROVE
        };
        let r = ui.interact(items[i].0, rects[i], sense);
        let space = ui.consume_key(items[i].0, NamedKey::Space);
        let enter = ui.consume_key(items[i].0, NamedKey::Enter);
        if r.clicked || space || enter {
            out.profiles.push(ProfileAsk::Select(row.choice.clone()));
        }
        looks.push(r);
    }
    if let Some(i) = ui.rove_keys(&items, RoveAxis::Vertical, false) {
        out.profiles
            .push(ProfileAsk::Select(rows[i].choice.clone()));
    }
    let new_y = y + LIST_PAD + rows.len() as f32 * LIST_ROW_H + LIST_PAD;
    let name = strings.tr("profile.page.list");
    let list = Rect::new(x, y, w, new_y - y);
    let node = Node::new(ui.id("profile-list"), Role::List, name, list);
    ui.node_container(node, |ui| {
        for (i, row) in rows.iter().enumerate() {
            let on = active == Some(i);
            let r = &looks[i];
            let rect = rects[i];
            let look = NavLook::of(
                &theme,
                NavState {
                    active: on,
                    hovered: r.hovered,
                    pressed: r.pressed,
                    focus_visible: r.focus_visible,
                },
            );
            if look.fill[3] > 0 {
                ui.painter().fill(rect, LIST_ROW_RADIUS, look.fill);
            }
            if r.focus_visible {
                ui.painter()
                    .ring(rect, LIST_ROW_RADIUS, 1.5, theme.accent, false);
            }
            let mark = Rect::new(
                rect.x + LIST_ROW_PAD,
                rect.y + (rect.h - LIST_MARK) / 2.0,
                LIST_MARK,
                LIST_MARK,
            );
            list_mark(ui, mark, row.color, row.letter);
            let tx = mark.right() + LIST_MARK_GAP;
            let p = ui.painter();
            let summary = Spec::plain(&row.summary, Style::ui(theme.font_s, theme.fg_tertiary));
            let (sw, sh) = p.measure(&summary);
            let sx = rect.right() - LIST_ROW_PAD - sw;
            if !row.summary.is_empty() {
                p.text(&summary, sx, rect.y + (rect.h - sh) / 2.0);
            }
            let right = if row.summary.is_empty() {
                rect.right() - LIST_ROW_PAD
            } else {
                sx - SUMMARY_GAP
            };
            let room = (right - tx).max(0.0);
            let title = Spec::plain(
                &row.name,
                Style::ui(theme.font_base, theme.fg_primary).medium(),
            );
            let title = p.elide(&title, room);
            let th = p.measure(&title).1;
            let top = rect.y + (rect.h - th - PATH_GAP - MONO_LINE) / 2.0;
            p.text(&title, tx, top);
            let path = p.elide(&Spec::plain(&row.path, mono_style(&theme)), room);
            p.text(&path, tx, top + th + PATH_GAP);
            let mut node = Node::new(items[i].0, Role::ListItem, &row.name, rect);
            node.description = Some(if row.summary.is_empty() {
                row.path.clone()
            } else {
                format!("{}, {}", row.path, row.summary)
            });
            if on {
                node.states.insert(State::Selected);
                node.states.insert(State::Current);
            }
            node.states.insert(State::Focusable);
            node.actions.insert(Action::Default);
            ui.node(node);
        }
    });
    let text = strings.tr("menu.newProfile");
    let options = ButtonOptions {
        kind: ButtonKind::Secondary,
        small: false,
        icon: Some(icon::ADD),
    };
    let bw = button_width_with(ui.painter(), text, &options);
    let rect = Rect::new(x + LIST_PAD, new_y, bw, CONTROL_H);
    if ui
        .button_with("profile-new-button", rect, text, &options)
        .clicked
    {
        out.profiles.push(ProfileAsk::New);
    }
    let bottom = rect.bottom() + LIST_PAD;
    card_ring(ui, x, y, w, bottom);
    bottom
}

/// One row of a detail card, laid out as the other pages' rows ([`draw_group`]): the title and
/// the description on the left, the control in the column at the right.
struct DetailRow<'a> {
    title: &'a str,
    /// The description, as one run list; wrapped to the room, or cut to one line when `cut`.
    desc: Spec,
    cut: bool,
    /// A line under the description (11.5).
    status: Option<Spec>,
    /// A line under the control (the name's error).
    under: Option<Spec>,
    /// The control's width and height.
    control: (f32, f32),
    /// The row lights under the pointer (not while the controls are disabled).
    hover: bool,
}

/// Draws the text of `row` at `y` in the card from `x`, `w` wide; returns where its control goes
/// and the next row's top.
fn detail_row(ui: &mut Ui<'_>, x: f32, w: f32, y: f32, row: DetailRow<'_>) -> (Rect, f32) {
    let theme = *ui.theme();
    let (cw, ch) = row.control;
    let text_w = (w - 8.0 - 24.0 - cw - 24.0).max(40.0);
    let title = spec(row.title, theme.font_base, theme.fg_primary);
    let p = ui.painter();
    let desc = if row.cut {
        p.elide(&row.desc, text_w)
    } else {
        row.desc.wrapped(text_w)
    };
    let (_, th) = p.measure(&title);
    let (_, dh) = p.measure(&desc);
    let base = (th + 4.0 + dh).max(ch) + 20.0;
    let mut row_h = base;
    let status = row.status.map(|s| {
        let s = s.wrapped(text_w);
        let h = p.measure(&s).1;
        row_h = row_h.max(10.0 + th + 4.0 + dh + UNDER_GAP + h + 10.0);
        s
    });
    let control_y = y + (base - ch) / 2.0;
    let under = row.under.map(|s| {
        let s = s.wrapped(cw);
        let h = p.measure(&s).1;
        row_h = row_h.max(control_y - y + ch + UNDER_GAP + h + 10.0);
        s
    });
    let rect = Rect::new(x + 4.0, y, w - 8.0, row_h);
    if row.hover && ui.pointer_in(rect) {
        ui.painter()
            .fill(rect, theme.item_radius, theme.surface_hover);
    }
    let control = Rect::new(rect.right() - 12.0 - cw, control_y, cw, ch);
    let p = ui.painter();
    p.text(&title, rect.x + 12.0, rect.y + 10.0);
    let desc_y = rect.y + 10.0 + th + 4.0;
    p.text(&desc, rect.x + 12.0, desc_y);
    if let Some(s) = status {
        p.text(&s, rect.x + 12.0, desc_y + dh + UNDER_GAP);
    }
    if let Some(s) = under {
        p.text(&s, control.x, control.bottom() + UNDER_GAP);
    }
    (control, rect.bottom() + 2.0)
}

/// The words under the page's name field for `problem` (the dialog's, and one for an empty name).
fn page_name_hint(problem: NameError) -> &'static str {
    profile_form::name_hint(Some(problem)).unwrap_or("profile.page.name.empty")
}

/// A status line as runs: the file's name in the mono face.
fn status_spec(theme: &UiTheme, line: &StatusLine) -> Spec {
    let plain = Style::ui(theme.font_s, theme.status_warning);
    let mono = Style::mono(theme.font_s, MONO_LINE, theme.status_warning);
    let split = line
        .file
        .as_deref()
        .and_then(|f| line.text.split_once(f).map(|(a, b)| (a, f, b)));
    let runs = match split {
        Some((before, file, after)) => vec![
            (before.to_owned(), plain),
            (file.to_owned(), mono),
            (after.to_owned(), plain),
        ],
        None => vec![(line.text.clone(), plain)],
    };
    Spec { runs, wrap: None }
}

/// The first card of a profile's detail: its name, colour, home folder and "Use for new tabs".
#[allow(clippy::too_many_arguments)]
fn identity_card(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    state: &mut ProfilesState,
    view: ProfilesView<'_>,
    p: &Profile,
    enabled: bool,
    hover: bool,
    x: f32,
    y: f32,
    w: f32,
    out: &mut PageOut,
) -> f32 {
    let theme = *ui.theme();
    card_heading(ui, &p.name, x, y, w);
    let mut cy = y + BODY_Y;
    // The name.
    let edit = state.name_edit(p);
    let problem = view.list.valid_name(&edit.text, Some(&p.id)).err();
    let title = strings.tr("profile.page.name.title").to_owned();
    let row = DetailRow {
        title: &title,
        desc: Spec::plain(strings.tr("profile.page.name.desc"), desc_style(&theme)),
        cut: false,
        status: None,
        under: problem.map(|e| {
            Spec::plain(
                strings.tr(page_name_hint(e)),
                Style::ui(theme.font_s, theme.status_error),
            )
        }),
        control: (FIELD_W, CONTROL_H),
        hover,
    };
    let (c, next) = detail_row(ui, x, w, cy, row);
    cy = next;
    let opts = FieldOptions {
        error: problem.is_some(),
        label: Some(&title),
        ..FieldOptions::default()
    };
    let field = ui.with_enabled(enabled, |ui| {
        ui.text_field_with(
            ("profile-page-name", p.id.as_str()),
            c,
            &mut edit.text,
            &opts,
        )
    });
    let focused = field.response.focused;
    let leaving = edit.focused && !focused;
    edit.focused = focused;
    let now = view.list.valid_name(&edit.text, Some(&p.id)).err();
    if now != problem {
        // The row's height follows the error: a frame more.
        ui.request_repaint_at(ui.time() + Duration::from_millis(1));
    }
    if (field.submitted || leaving)
        && let Some(ask) = state.flush_name(view.list)
    {
        out.profiles.push(ask);
    }
    out.ime_area = field.ime_area.or(out.ime_area);
    // The colour.
    let title = strings.tr("profile.page.color.title");
    let row = DetailRow {
        title,
        desc: Spec::plain(strings.tr("profile.page.color.desc"), desc_style(&theme)),
        cut: false,
        status: None,
        under: None,
        control: (profile_form::swatch_row_w(), SWATCH),
        hover,
    };
    let (c, next) = detail_row(ui, x, w, cy, row);
    cy = next;
    let mut color = p.color;
    ui.with_enabled(enabled, |ui| {
        profile_form::swatches(ui, "profile-page", c.x, c.y, &mut color);
    });
    if color != p.color {
        out.profiles.push(ProfileAsk::Recolour(p.id.clone(), color));
    }
    // The home folder and the button that shows it.
    let reveal = strings.tr(reveal_key(view.os));
    let bw = button_width(ui.painter(), reveal);
    let row = DetailRow {
        title: strings.tr("profile.page.home.title"),
        desc: Spec::plain(profile_home_text(view, &p.id), mono_style(&theme)),
        cut: true,
        status: None,
        under: None,
        control: (bw, CONTROL_H),
        hover,
    };
    let (c, next) = detail_row(ui, x, w, cy, row);
    cy = next;
    let clicked = ui.with_enabled(enabled, |ui| {
        ui.button("profile-reveal", c, reveal, ButtonKind::Secondary)
            .clicked
    });
    if clicked {
        out.profiles.push(ProfileAsk::Reveal(p.id.clone()));
    }
    // "Use for new tabs".
    let hint = menus::hint(MenuAction::NewTab, view.os == Os::Macos);
    let title = strings.tr("profile.page.newTab.title");
    let desc = strings.tr_fmt("profile.page.newTab.desc", &[&hint], &DisplayFormat);
    let row = DetailRow {
        title,
        desc: Spec::plain(desc, desc_style(&theme)),
        cut: false,
        status: None,
        under: None,
        control: (TOGGLE_W, TOGGLE_H),
        hover,
    };
    let (c, next) = detail_row(ui, x, w, cy, row);
    cy = next;
    let mut on = view.list.new_tab.as_ref() == Some(&p.id);
    let changed = ui.with_enabled(enabled, |ui| {
        ui.toggle("profile-new-tabs", c, &mut on, title).changed
    });
    if changed {
        out.profiles
            .push(ProfileAsk::SetNewTab(on.then(|| p.id.clone())));
    }
    let bottom = cy + BODY_END;
    card_ring(ui, x, y, w, bottom);
    bottom
}

/// The second card: what the profile loads from the real home, one toggle per row of D22, and the
/// line about ssh.
#[allow(clippy::too_many_arguments)]
fn sharing_card(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    view: ProfilesView<'_>,
    p: &Profile,
    enabled: bool,
    hover: bool,
    x: f32,
    y: f32,
    w: f32,
    out: &mut PageOut,
) -> f32 {
    let theme = *ui.theme();
    card_heading(ui, strings.tr("profile.page.shared.title"), x, y, w);
    let inner = w - 2.0 * BODY_X;
    let intro = strings.tr("profile.page.shared.desc");
    let mut cy = y + BODY_Y;
    cy += paragraph(ui, intro, x + BODY_X, cy, inner) + 8.0;
    let nested = view.real.is_some_and(|r| r.nested);
    for row in ShareRow::shown(view.os) {
        let row = *row;
        let title = strings.tr(share_title_key(row));
        let desc = match row_item(row) {
            Some(item) => {
                let mut runs = vec![(files_text(item, view.os), mono_style(&theme))];
                if item == Item::Git {
                    runs.push((
                        strings.tr("profile.page.git.note").to_owned(),
                        Style::ui(theme.font_s, theme.fg_tertiary),
                    ));
                }
                Spec { runs, wrap: None }
            }
            None => Spec::plain(strings.tr("profile.page.cloud.desc"), desc_style(&theme)),
        };
        // From a Luneterm started inside a profile the files cannot be changed (D23).
        let on_here = enabled && !(nested && row_item(row).is_some());
        let status = row_status(strings, row, view.outcomes.get(&p.id), nested, view.os)
            .map(|line| status_spec(&theme, &line));
        let detail = DetailRow {
            title,
            desc,
            cut: false,
            status,
            under: None,
            control: (TOGGLE_W, TOGGLE_H),
            hover: hover && on_here,
        };
        let (c, next) = detail_row(ui, x, w, cy, detail);
        cy = next;
        let mut on = p.share.get(row);
        let changed = ui.with_enabled(on_here, |ui| {
            ui.toggle(("profile-share-toggle", row as u8), c, &mut on, title)
                .changed
        });
        if changed {
            out.profiles
                .push(ProfileAsk::SetShare(p.id.clone(), row, on));
        }
    }
    cy += 6.0;
    let ssh = strings.tr("profile.page.ssh");
    cy += paragraph(ui, ssh, x + BODY_X, cy, inner);
    let bottom = cy + HEADING_Y;
    card_ring(ui, x, y, w, bottom);
    bottom
}

/// The Profiles section (11.2 to 11.5): the intro, the list and the selected profile's detail.
fn profiles_page(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    state: &mut PageState,
    view: ProfilesView<'_>,
    vp: Rect,
    out: &mut PageOut,
) -> f32 {
    let (x, w) = (vp.x, group_width(vp));
    let state = &mut state.profiles;
    // A row that is gone (a delete committed while the page was elsewhere) shows Default.
    let listed = match &state.selected {
        Choice::Default => true,
        Choice::Profile(id) => view.list.get(id).is_some(),
    };
    if !listed {
        state.selected = Choice::Default;
    }
    let selected = state.selected.clone();
    // An edit of a name another row had: saved before it goes.
    let stale = state
        .name
        .as_ref()
        .is_some_and(|e| Choice::Profile(e.id.clone()) != selected);
    if stale {
        if let Some(ask) = state.flush_name(view.list) {
            out.profiles.push(ask);
        }
        state.name = None;
    }
    let mut y = vp.y + INTRO_Y;
    y += paragraph(ui, strings.tr("profile.page.intro"), x, y, w) + PROFILE_CARD_GAP;
    y = profile_list(ui, strings, view, &selected, x, y, w, out) + PROFILE_CARD_GAP;
    let profile = match &selected {
        Choice::Default => None,
        Choice::Profile(id) => view.list.get(id),
    };
    let Some(p) = profile else {
        card_heading(ui, strings.tr("profile.default"), x, y, w);
        let text = strings.tr("profile.page.defaultText");
        let h = paragraph(ui, text, x + BODY_X, y + BODY_Y, w - 2.0 * BODY_X);
        let bottom = y + BODY_Y + h + HEADING_Y;
        card_ring(ui, x, y, w, bottom);
        return bottom;
    };
    // While it is being deleted every control of the detail is off (11.3a).
    let enabled = !view.list.is_deleting(&p.id);
    // A row lights under the pointer while it can be used and the pointer is over the page.
    let hover = enabled && ui.pointer_in(vp);
    y = identity_card(ui, strings, state, view, p, enabled, hover, x, y, w, out) + PROFILE_CARD_GAP;
    y = sharing_card(ui, strings, view, p, enabled, hover, x, y, w, out) + PROFILE_CARD_GAP;
    let text = strings.tr("profile.page.delete");
    let bw = button_width(ui.painter(), text);
    let rect = Rect::new(x + w - bw, y, bw, CONTROL_H);
    let clicked = ui.with_enabled(enabled, |ui| {
        ui.button("profile-delete-button", rect, text, ButtonKind::Secondary)
            .clicked
    });
    if clicked {
        out.profiles.push(ProfileAsk::Delete(p.id.clone()));
    }
    rect.bottom()
}

// ------------------------------------------------------------------------------------- the draw

/// What the page remembers between frames.
#[derive(Debug, Clone)]
pub struct PageState {
    pub section: Section,
    /// The row whose option list is open.
    pub combo: Option<SettingId>,
    /// The field rows' text while it is edited (default directory, shell, shell arguments).
    texts: [String; 3],
    /// Where the update machinery is; the app sets it before each frame (About reads it).
    pub update: UpdateState,
    /// The Profiles section's selected row and name field.
    pub profiles: ProfilesState,
}

impl PageState {
    /// A page on `section`, its fields holding what `settings` has.
    pub fn new(section: Section, settings: &Settings) -> PageState {
        PageState {
            section,
            combo: None,
            texts: [
                settings.default_cwd.clone(),
                settings.shell.clone(),
                settings.shell_args.clone(),
            ],
            update: UpdateState::Unavailable(crate::update::Unavailable::NotInstalled),
            profiles: ProfilesState::default(),
        }
    }
}

/// What a frame draws the page from.
#[derive(Debug)]
pub struct PageView<'a> {
    pub state: &'a mut PageState,
    /// The settings as the page edits them: the app compares them with its own after the frame.
    pub settings: &'a mut Settings,
    /// The notice banner is shown.
    pub restart: bool,
    /// The window has keyboard focus (the card's ring).
    pub focused: bool,
    /// The installed curated system fonts the font combo offers ([`fonts::system_fonts`], computed
    /// once with the window's text cache).
    pub system_fonts: &'a [&'static str],
    /// What the Profiles section shows.
    pub profiles: ProfilesView<'a>,
}

/// What the frame asked of the app.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageOut {
    pub back: bool,
    /// The banner's action was pressed.
    pub restart_action: bool,
    /// An About button was pressed.
    pub update: Option<UpdateAsk>,
    /// Where the focused field edits, for the IME.
    pub ime_area: Option<Rect>,
    /// What the Profiles section asks, in the order it happened (11.4).
    pub profiles: Vec<ProfileAsk>,
}

/// What an About button asks of the update worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAsk {
    /// Check for updates (a manual check: no toast).
    Check,
    /// Download and stage the version the last check found.
    Download,
    /// Quit so the runtime applies the staged version.
    Restart,
}

/// What the About section shows of the update state: the model of its status line, toggle and
/// buttons, plain data so it is tested without a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdatePanel {
    /// The automatic-check toggle can be changed (not on a copy that cannot update itself).
    pub toggle_enabled: bool,
    /// The Check for updates button can be pressed.
    pub check_enabled: bool,
    /// The second button, when there is one: Update after a find, Restart to update once staged.
    pub action: Option<UpdateAsk>,
}

impl UpdatePanel {
    pub fn of(state: &UpdateState) -> UpdatePanel {
        let (toggle_enabled, check_enabled, action) = match state {
            UpdateState::Unavailable(_) => (false, false, None),
            UpdateState::Idle | UpdateState::UpToDate | UpdateState::Failed(_) => {
                (true, true, None)
            }
            UpdateState::Checking | UpdateState::Downloading(_) => (true, false, None),
            UpdateState::Available { .. } => (true, true, Some(UpdateAsk::Download)),
            UpdateState::Ready(_) => (true, false, Some(UpdateAsk::Restart)),
        };
        UpdatePanel {
            toggle_enabled,
            check_enabled,
            action,
        }
    }
}

/// The About status line under the version row.
pub fn update_status(strings: &StringTable, state: &UpdateState) -> String {
    let key = |k: &str| format!("settings.about.updates.status.{k}");
    match state {
        UpdateState::Unavailable(Unavailable::NotInstalled) => {
            strings.tr(&key("notInstalled")).to_owned()
        }
        UpdateState::Unavailable(Unavailable::Broken(why)) => {
            strings.tr_fmt(&key("broken"), &[&sentence(why)], &DisplayFormat)
        }
        UpdateState::Idle => strings.tr(&key("idle")).to_owned(),
        UpdateState::Checking => strings.tr(&key("checking")).to_owned(),
        UpdateState::UpToDate => strings.tr(&key("upToDate")).to_owned(),
        UpdateState::Available { version, .. } => {
            strings.tr_fmt(&key("available"), &[version], &DisplayFormat)
        }
        UpdateState::Downloading(pct) => {
            strings.tr_fmt(&key("downloading"), &[pct], &DisplayFormat)
        }
        UpdateState::Ready(version) => strings.tr_fmt(&key("ready"), &[version], &DisplayFormat),
        UpdateState::Failed(why) => {
            strings.tr_fmt(&key("failed"), &[&sentence(why)], &DisplayFormat)
        }
    }
}

/// A reason (lunepack's message, lower case) is a sentence after the two-sentence status text:
/// first letter up, and a final period unless it already ends in `.`, `…`, `!` or `?`
/// (`redact()` truncates with `…`).
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => return String::new(),
    };
    if !out.ends_with(['.', '…', '!', '?']) {
        out.push('.');
    }
    out
}

fn spec(text: &str, size: f32, color: Rgba) -> Spec {
    Spec::plain(text, Style::ui(size, color))
}

/// The room the scroll bar keeps clear on the right: the groups end this far inside the viewport.
const BAR_ROOM: f32 = 12.0;

/// The width of the groups in the viewport `vp`: they end [`BAR_ROOM`] before its right edge, so
/// the toolkit's scroll thumb never sits on a group's ring.
pub fn group_width(vp: Rect) -> f32 {
    (vp.w - BAR_ROOM).max(0.0)
}

/// Draws the page over `card` and returns what the user asked of it.
pub fn draw(ui: &mut Ui<'_>, strings: &StringTable, view: PageView<'_>, card: Rect) -> PageOut {
    let PageView {
        state,
        settings,
        restart,
        focused,
        system_fonts,
        profiles,
    } = view;
    let theme = *ui.theme();
    let lay = PageLayout::new(card);
    let panel = theme.glass.panel.premultiplied();
    let mut out = PageOut::default();
    {
        // The whole card in the panel layer, then the nav on it; the toolkit's page below uses
        // the same layer and the same `under`, so the two meet with no seam (director, batch 1).
        let p = ui.painter();
        p.on(LayerId::Base);
        p.acrylic(card, CARD_RADIUS, panel, panel, true);
        p.ring(
            card,
            CARD_RADIUS,
            1.0,
            if focused {
                theme.border
            } else {
                theme.border_subtle
            },
            false,
        );
        let heading = Spec::plain(
            strings.tr("settings.nav.heading"),
            Style::ui(theme.font_s, theme.fg_tertiary).medium(),
        );
        p.text(&heading, lay.heading.0, lay.heading.1);
        p.fill(lay.divider, 0.0, theme.border_subtle);
    }

    // Back: a one-entry list that is never the current screen.
    let back = [NavEntry {
        key: 0,
        label: strings.tr("settings.nav.back"),
        icon: Some(icon::ARROW_LEFT),
        enabled: true,
    }];
    let mut never = u64::MAX;
    let r = ui.nav_list(
        "back",
        lay.back,
        &back,
        &mut never,
        strings.tr("settings.nav.back"),
    );
    out.back = r.activated.is_some();

    let entries: Vec<NavEntry<'_>> = Section::ALL
        .iter()
        .map(|s| NavEntry {
            key: *s as u64,
            label: strings.tr(s.key()),
            icon: None,
            enabled: true,
        })
        .collect();
    let mut current = state.section as u64;
    ui.nav_list(
        "sections",
        lay.nav,
        &entries,
        &mut current,
        strings.tr("settings.nav.name"),
    );
    if let Some(s) = Section::ALL.iter().find(|s| **s as u64 == current) {
        if *s != state.section {
            state.combo = None;
            // A name typed on the page that is leaving is saved (11.3).
            if state.section == Section::Profiles {
                out.profiles.extend(state.profiles.leave(profiles.list));
            }
        }
        state.section = *s;
    }

    let section = state.section;
    let name = strings.tr(section.key()).to_owned();
    let page = SettingsPage {
        glass: theme.glass.panel,
        under: panel,
        restart,
        name: &name,
    };
    let resp = ui.settings_page(("page", section), lay.page, &page, |ui, vp| {
        content(
            ui,
            strings,
            state,
            settings,
            system_fonts,
            profiles,
            vp,
            &mut out,
        )
    });
    out.restart_action = resp.restart;
    out
}

/// The section's content in the viewport `vp`; returns its height.
#[allow(clippy::too_many_arguments)]
fn content(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    state: &mut PageState,
    settings: &mut Settings,
    system: &[&'static str],
    profiles: ProfilesView<'_>,
    vp: Rect,
    out: &mut PageOut,
) -> f32 {
    let theme = *ui.theme();
    let section = state.section;
    let title = Spec::plain(
        strings.tr(section.key()),
        Style::ui(TITLE_SIZE, theme.fg_primary).medium(),
    );
    ui.painter().text(&title, vp.x, vp.y);
    let mut y = vp.y + 40.0;
    if section == Section::About {
        y = about(ui, strings, state, vp, y, out);
    } else if section == Section::Profiles {
        y = profiles_page(ui, strings, state, profiles, vp, out);
    } else {
        for group in groups(section) {
            y = draw_group(ui, strings, state, settings, system, vp, y, group, out) + 16.0;
        }
    }
    y - vp.y + 4.0
}

#[allow(clippy::too_many_arguments)]
fn draw_group(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    state: &mut PageState,
    settings: &mut Settings,
    system: &[&'static str],
    vp: Rect,
    y: f32,
    group: &Group,
    out: &mut PageOut,
) -> f32 {
    let theme = *ui.theme();
    let (x, w) = (vp.x, group_width(vp));
    let header = Spec::plain(
        strings.tr(group.header),
        Style::ui(theme.font_m, theme.fg_primary).medium(),
    );
    let mut cy = y + 14.0;
    ui.painter().text(&header, x + 16.0, cy);
    cy += 30.0;
    for r in group.rows {
        let cw = r.control.width();
        let text_w = (w - 8.0 - 24.0 - cw - 24.0).max(40.0);
        let title_text = strings.tr(&format!("{}.title", r.key)).to_owned();
        let title = spec(&title_text, theme.font_base, theme.fg_primary);
        let desc = spec(
            strings.tr(&desc_key(r)),
            theme.font_s + 0.5,
            theme.fg_secondary,
        )
        .wrapped(text_w);
        let (_, th) = ui.painter().measure(&title);
        let (_, dh) = ui.painter().measure(&desc);
        let ch = r.control.height();
        let row_h = (th + 4.0 + dh).max(ch) + 20.0;
        let rect = Rect::new(x + 4.0, cy, w - 8.0, row_h);
        if state.combo.is_none() && ui.pointer_in(rect) && ui.pointer_in(vp) {
            ui.painter()
                .fill(rect, theme.item_radius, theme.surface_hover);
        }
        let p = ui.painter();
        p.text(&title, rect.x + 12.0, rect.y + 10.0);
        p.text(&desc, rect.x + 12.0, rect.y + 10.0 + th + 4.0);
        let c = Rect::new(
            rect.right() - 12.0 - cw,
            rect.y + (row_h - ch) / 2.0,
            cw,
            ch,
        );
        control(ui, strings, state, settings, system, r, c, &title_text, out);
        cy += row_h + 2.0;
    }
    let panel = Rect::new(x, y, w, cy - y + 6.0);
    ui.painter().ring(panel, 8.0, 1.0, theme.border, false);
    panel.bottom()
}

#[allow(clippy::too_many_arguments)]
fn control(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    state: &mut PageState,
    settings: &mut Settings,
    system: &[&'static str],
    r: &Row,
    c: Rect,
    name: &str,
    out: &mut PageOut,
) {
    let id = r.id;
    match r.control {
        Control::Toggle => {
            let mut on = flag(settings, id).unwrap_or(false);
            let enabled =
                id != SettingId::AutoUpdateCheck || UpdatePanel::of(&state.update).toggle_enabled;
            ui.with_enabled(enabled, |ui| ui.toggle(("toggle", id), c, &mut on, name));
            set_flag(settings, id, on);
        }
        Control::Combo => {
            // The font row has headings and the installed system fonts; the rest are fixed lists.
            let font_rows = (id == SettingId::Font).then(|| font_rows(strings, system));
            let (labels, enabled_of, sel): (Vec<String>, Vec<bool>, usize) = match &font_rows {
                Some(rows) => (
                    rows.iter().map(|r| r.label().to_owned()).collect(),
                    rows.iter()
                        .map(|r| matches!(r, FontRow::Pick { .. }))
                        .collect(),
                    font_selected(settings, rows, system),
                ),
                None => {
                    let labels = options(strings, id);
                    let n = labels.len();
                    let sel = selected(settings, id).min(n.saturating_sub(1));
                    (labels, vec![true; n], sel)
                }
            };
            let shown = labels.get(sel).map_or("", String::as_str);
            let enabled = id != SettingId::Glass || HOST_GLASS;
            ui.with_enabled(enabled, |ui| {
                let mut open = state.combo == Some(id);
                let resp = ui.combo(("combo", id), c, shown, &mut open, name);
                if resp.clicked && !resp.changed {
                    open = false;
                }
                if open {
                    let list: Vec<(&str, bool)> = labels
                        .iter()
                        .zip(&enabled_of)
                        .map(|(l, on)| (l.as_str(), *on))
                        .collect();
                    let d = ui.dropdown_with(
                        ("list", id),
                        resp.rect,
                        resp.id,
                        &list,
                        sel,
                        &lune_ui::widgets::dropdown::DropdownOptions {
                            max_rows: Some(MAX_LIST_ROWS),
                        },
                    );
                    if let Some(i) = d.picked {
                        match &font_rows {
                            Some(rows) => font_choose(settings, rows, i),
                            None => choose(settings, id, i),
                        }
                    }
                    if d.picked.is_some() || d.dismissed {
                        open = false;
                    }
                }
                if open {
                    state.combo = Some(id);
                } else if state.combo == Some(id) {
                    state.combo = None;
                }
            });
        }
        Control::Stepper => {
            if let Some((value, range)) = number(settings, id) {
                let s = ui.stepper(("stepper", id), c, value, range, name);
                if let Some(set) = s.set {
                    set_number(settings, id, set as u32);
                } else if let Some(steps) = s.step {
                    set_number(settings, id, step_number(id, value, steps));
                }
            }
        }
        Control::Field => {
            let Some(slot) = text_slot(id) else { return };
            let max = text_max(id);
            let placeholder = strings.tr(&format!("{}.placeholder", r.key)).to_owned();
            let buf = &mut state.texts[slot];
            let opts = FieldOptions {
                placeholder: &placeholder,
                error: !text_ok(buf, max),
                max_chars: Some(max),
                label: Some(name),
                ..FieldOptions::default()
            };
            let f = ui.text_field_with(("field", id), c, buf, &opts);
            if f.response.changed {
                // A text the setting refuses stays in the box, marked, and is not saved.
                let value = buf.clone();
                set_text(settings, id, &value);
            }
            out.ime_area = f.ime_area.or(out.ime_area);
        }
    }
}

/// The About section: the app, its version with the update check beside it, the status of the
/// update, the blurb and the notices. Returns the next y.
fn about(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    state: &PageState,
    vp: Rect,
    y: f32,
    out: &mut PageOut,
) -> f32 {
    let theme = *ui.theme();
    let w = vp.w.min(560.0);
    let mut y = y;
    let name = Spec::plain(
        strings.tr("settings.about.name"),
        Style::ui(theme.font_m, theme.fg_primary).medium(),
    );
    y += ui.painter().text(&name, vp.x, y).1 + 6.0;
    // The version row: the version text, the update buttons beside it (on their own line under
    // it when they do not fit within `w`).
    let version = spec(
        &strings.tr_fmt(
            "settings.about.version",
            &[&env!("CARGO_PKG_VERSION")],
            &DisplayFormat,
        ),
        theme.font_base,
        theme.fg_secondary,
    );
    let (vw, vh) = ui.painter().measure(&version);
    let plan = button_plan(&state.update);
    let widths: Vec<f32> = plan
        .iter()
        .map(|b| {
            ui.painter()
                .measure(&spec(strings.tr(b.key), theme.font_base, theme.fg_primary))
                .0
                + 32.0
        })
        .collect();
    let row = version_row(w, vw, vh, buttons_width(&widths));
    ui.painter().text(&version, vp.x, y + row.version_y);
    update_buttons(
        ui,
        strings,
        &plan,
        &widths,
        vp.x + row.buttons_x,
        y + row.buttons_y,
        out,
    );
    y += row.h + 4.0;
    // The status of the update, then the blurb.
    let status = update_status(strings, &state.update);
    let s = spec(&status, theme.font_s + 0.5, theme.fg_secondary).wrapped(w);
    y += ui.painter().text(&s, vp.x, y).1 + 12.0;
    let s = spec(
        strings.tr("settings.about.blurb"),
        theme.font_base,
        theme.fg_secondary,
    )
    .wrapped(w);
    y += ui.painter().text(&s, vp.x, y).1 + 20.0;
    let header = Spec::plain(
        strings.tr("settings.about.notices"),
        Style::ui(theme.font_m, theme.fg_primary).medium(),
    );
    y += ui.painter().text(&header, vp.x, y).1 + 10.0;
    for (name, license) in NOTICES {
        let p = ui.painter();
        p.text(
            &spec(strings.tr(name), theme.font_base, theme.fg_primary),
            vp.x,
            y,
        );
        p.text(
            &spec(strings.tr(license), theme.font_base, theme.fg_tertiary),
            vp.x + w - 140.0,
            y,
        );
        y += 24.0;
    }
    y
}

/// One update button: what it asks, its string key, whether it can be pressed and its look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UpdateButton {
    ask: UpdateAsk,
    key: &'static str,
    enabled: bool,
    kind: ButtonKind,
}

/// The buttons the About version row shows for `update`: Check for updates, then the action
/// (Update or Restart to update) when there is one. Check is the main button when it is alone,
/// the quiet one beside an action.
fn button_plan(update: &UpdateState) -> Vec<UpdateButton> {
    let panel = UpdatePanel::of(update);
    let mut plan = vec![UpdateButton {
        ask: UpdateAsk::Check,
        key: "settings.about.updates.check",
        enabled: panel.check_enabled,
        kind: if panel.action.is_some() {
            ButtonKind::Secondary
        } else {
            ButtonKind::Primary
        },
    }];
    match panel.action {
        Some(UpdateAsk::Download) => plan.push(UpdateButton {
            ask: UpdateAsk::Download,
            key: "settings.about.updates.download",
            enabled: true,
            kind: ButtonKind::Primary,
        }),
        Some(UpdateAsk::Restart) => plan.push(UpdateButton {
            ask: UpdateAsk::Restart,
            key: "settings.about.updates.restart",
            enabled: true,
            kind: ButtonKind::Primary,
        }),
        _ => {}
    }
    plan
}

/// The gap between the version text and the buttons, and between two buttons.
const VERSION_GAP: f32 = 16.0;
const BUTTON_GAP: f32 = 8.0;

/// The width of buttons of the given widths in a row.
fn buttons_width(widths: &[f32]) -> f32 {
    widths.iter().sum::<f32>() + BUTTON_GAP * widths.len().saturating_sub(1) as f32
}

/// Where the About version row puts things, relative to its top left.
#[derive(Debug, Clone, Copy, PartialEq)]
struct VersionRow {
    version_y: f32,
    buttons_x: f32,
    buttons_y: f32,
    /// The row's height.
    h: f32,
}

/// The version row of width `w`: the version text (`vw` x `vh`) with `bw` of buttons beside it,
/// both centred on one row of [`CONTROL_H`]; when `vw + 16 + bw` does not fit in `w` the buttons
/// go on their own line under the text.
fn version_row(w: f32, vw: f32, vh: f32, bw: f32) -> VersionRow {
    if vw + VERSION_GAP + bw <= w {
        VersionRow {
            version_y: (CONTROL_H - vh) / 2.0,
            buttons_x: vw + VERSION_GAP,
            buttons_y: 0.0,
            h: CONTROL_H,
        }
    } else {
        VersionRow {
            version_y: 0.0,
            buttons_x: 0.0,
            buttons_y: vh + 6.0,
            h: vh + 6.0 + CONTROL_H,
        }
    }
}

/// Draws the planned buttons in a row starting at (`x`, `y`).
fn update_buttons(
    ui: &mut Ui<'_>,
    strings: &StringTable,
    plan: &[UpdateButton],
    widths: &[f32],
    x: f32,
    y: f32,
    out: &mut PageOut,
) {
    let mut x = x;
    for (b, w) in plan.iter().zip(widths) {
        let r = Rect::new(x, y, *w, CONTROL_H);
        x += w + BUTTON_GAP;
        let text = strings.tr(b.key);
        let resp = ui.with_enabled(b.enabled, |ui| {
            ui.button(("update", b.ask as u8), r, text, b.kind)
        });
        if resp.clicked {
            out.update = Some(b.ask);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_has_exactly_one_row() {
        let mut seen = Vec::new();
        for s in Section::ALL {
            for g in groups(s) {
                for r in g.rows {
                    seen.push(r.id);
                }
            }
        }
        for id in SettingId::ALL {
            assert_eq!(
                seen.iter().filter(|s| **s == id).count(),
                1,
                "{id:?} needs exactly one row"
            );
        }
        assert_eq!(seen.len(), SettingId::ALL.len());
    }

    #[test]
    fn a_row_has_the_control_its_value_needs() {
        let s = Settings::default();
        for sec in Section::ALL {
            for g in groups(sec) {
                for r in g.rows {
                    match r.control {
                        Control::Toggle => assert!(flag(&s, r.id).is_some(), "{:?}", r.id),
                        Control::Stepper => assert!(number(&s, r.id).is_some(), "{:?}", r.id),
                        Control::Field => assert!(text(&s, r.id).is_some(), "{:?}", r.id),
                        Control::Combo => {
                            let n = options(&crate::strings::english(), r.id).len();
                            assert!(n >= 1, "{:?}", r.id);
                            assert!(selected(&s, r.id) < n, "{:?}", r.id);
                        }
                    }
                }
            }
        }
    }

    /// Choosing option `i` and reading the selection back gives `i`, for every option of every
    /// combo row: the labels, the stored values and the selection agree.
    #[test]
    fn choosing_an_option_selects_it_for_every_combo_row() {
        let strings = crate::strings::english();
        for id in SettingId::ALL {
            let labels = options(&strings, id);
            if labels.is_empty() {
                continue;
            }
            for i in 0..labels.len() {
                let mut s = Settings::default();
                choose(&mut s, id, i);
                let want = if id == SettingId::Glass && !HOST_GLASS {
                    0
                } else {
                    i
                };
                assert_eq!(selected(&s, id), want, "{id:?} option {i}");
            }
            // An index past the list changes nothing.
            let mut s = Settings::default();
            choose(&mut s, id, labels.len() + 5);
            assert_eq!(s, Settings::default(), "{id:?}");
        }
    }

    /// The Window opacity row: five options, one per value, after Glass style; an index past the
    /// list changes nothing.
    #[test]
    fn the_window_opacity_row_lists_the_five_values_after_the_glass_style() {
        let strings = crate::strings::english();
        let labels = options(&strings, SettingId::WindowOpacity);
        assert_eq!(labels.len(), 5);
        assert_eq!(labels.len(), WindowOpacity::ALL.len());
        assert_eq!(labels[0], "0% (default)");
        assert_eq!(labels[4], "100% · solid");
        for (i, w) in WindowOpacity::ALL.iter().enumerate() {
            let mut s = Settings::default();
            choose(&mut s, SettingId::WindowOpacity, i);
            assert_eq!(s.window_opacity, *w);
            assert_eq!(selected(&s, SettingId::WindowOpacity), i);
        }
        let mut s = Settings::default();
        choose(&mut s, SettingId::WindowOpacity, 5);
        assert_eq!(s, Settings::default());
        let window = &groups(Section::Appearance)[0];
        let ids: Vec<SettingId> = window.rows.iter().map(|r| r.id).collect();
        let glass = ids
            .iter()
            .position(|i| *i == SettingId::Glass)
            .expect("the Glass row");
        assert_eq!(ids[glass + 1], SettingId::WindowOpacity);
        assert_eq!(
            strings.tr(&format!("{}.title", window.rows[glass + 1].key)),
            "Window opacity"
        );
    }

    #[test]
    fn each_combo_row_stores_the_value_the_table_names() {
        let mut s = Settings::default();
        choose(&mut s, SettingId::Theme, 1);
        assert_eq!(
            s.theme,
            Theme::Lunegit,
            "on every OS: Linux shows the row too"
        );
        assert_eq!(selected(&s, SettingId::Theme), 1);
        choose(&mut s, SettingId::Theme, 0);
        assert_eq!(s.theme, Theme::Luneterm);
        choose(&mut s, SettingId::MenuBlur, 2);
        assert_eq!(s.menu_blur, BlurLevel::High);
        choose(&mut s, SettingId::Motion, 1);
        assert_eq!(s.motion, Motion::Reduced);
        choose(&mut s, SettingId::WindowOpacity, 3);
        assert_eq!(s.window_opacity, WindowOpacity::P75);
        assert_eq!(selected(&s, SettingId::WindowOpacity), 3);
        choose(&mut s, SettingId::Outline, 1);
        assert_eq!(s.outline, OutlineAnim::Comet);
        choose(&mut s, SettingId::Palette, 5);
        assert_eq!(s.palette, "Dracula");
        choose(&mut s, SettingId::Font, 0);
        assert_eq!(s.font, "", "the first font is the default, saved as empty");
        if HOST_GLASS {
            choose(&mut s, SettingId::Glass, 3);
            assert_eq!(s.glass, GlassStyle::Off);
        } else {
            choose(&mut s, SettingId::Glass, 1);
            assert_eq!(s.glass, GlassStyle::Default, "Linux has no glass to choose");
        }
    }

    const SYSTEM: [&str; 3] = ["Cascadia Code", "JetBrains Mono", "Menlo"];

    #[test]
    fn the_font_combo_lists_built_in_then_system_with_headings() {
        let strings = crate::strings::english();
        let rows = font_rows(&strings, &SYSTEM);
        let labels: Vec<&str> = rows.iter().map(FontRow::label).collect();
        assert_eq!(
            labels,
            [
                "BUILT-IN",
                "RznMono",
                "SYSTEM",
                "Cascadia Code",
                "JetBrains Mono",
                "Menlo"
            ]
        );
        assert!(matches!(rows[0], FontRow::Heading(_)));
        assert!(matches!(rows[2], FontRow::Heading(_)));
        // no system fonts: no System heading
        let rows = font_rows(&strings, &[]);
        let labels: Vec<&str> = rows.iter().map(FontRow::label).collect();
        assert_eq!(labels, ["BUILT-IN", "RznMono"]);
    }

    #[test]
    fn picking_a_font_row_saves_its_name_and_a_heading_changes_nothing() {
        let strings = crate::strings::english();
        let rows = font_rows(&strings, &SYSTEM);
        let mut s = Settings::default();
        font_choose(&mut s, &rows, 4);
        assert_eq!(s.font, "JetBrains Mono");
        assert_eq!(font_selected(&s, &rows, &SYSTEM), 4);
        for heading in [0, 2] {
            let before = s.clone();
            font_choose(&mut s, &rows, heading);
            assert_eq!(s, before, "heading {heading}");
        }
        font_choose(&mut s, &rows, rows.len());
        assert_eq!(s.font, "JetBrains Mono", "past the list");
        font_choose(&mut s, &rows, 1);
        assert_eq!(s.font, "", "RznMono is saved as the empty name");
        assert_eq!(font_selected(&s, &rows, &SYSTEM), 1);
    }

    /// A saved name that is not available shows RznMono and is not rewritten by showing it.
    #[test]
    fn an_unavailable_saved_font_shows_rznmono_and_stays_saved() {
        let strings = crate::strings::english();
        let rows = font_rows(&strings, &SYSTEM);
        for saved in [
            "RobotoMono Nerd Font Mono",
            "Comic Sans",
            "Consolas",
            "menlo",
        ] {
            let s = Settings {
                font: saved.to_owned(),
                ..Settings::default()
            };
            assert_eq!(font_selected(&s, &rows, &SYSTEM), 1, "{saved}");
            assert_eq!(s.font, saved);
        }
        // and with no system font at all
        let rows = font_rows(&strings, &[]);
        let s = Settings {
            font: "Menlo".to_owned(),
            ..Settings::default()
        };
        assert_eq!(font_selected(&s, &rows, &[]), 1);
    }

    /// The font combo through real toolkit frames: Up and Down skip the headings and Enter picks
    /// the row the highlight is on (the first frame registers the regions, as in the shell tests).
    #[test]
    fn the_keys_skip_the_font_headings() {
        use lune_ui::input::{Event, Key, Modifiers, NamedKey, RawInput, keymap};
        use lune_ui::lunegit_dark::THEME;
        use lune_ui::motion::{Cadence, MotionTier};
        use lune_ui::shortcuts::Shortcuts;
        use lune_ui::ui::{FrameConfig, UiStore};
        use std::time::Duration;

        let key = |k: NamedKey| {
            [true, false].map(|pressed| Event::Key {
                key: Key::Named(k),
                pressed,
                repeat: false,
                modifiers: Modifiers::default(),
            })
        };
        // Starts on `start`, presses `keys`, then Enter: the font the page ends with.
        let run = |start: &str, keys: &[NamedKey]| -> String {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let mut settings = Settings {
                font: start.to_owned(),
                ..Settings::default()
            };
            let mut state = PageState::new(Section::Terminal, &settings);
            let (no_profiles, no_outcomes) = (Profiles::default(), HashMap::new());
            state.combo = Some(SettingId::Font);
            let (strings, shortcuts) = (StringTable::default(), Shortcuts::default());
            let table = crate::strings::english();
            let mut frame = |events: Vec<Event>| {
                let input = RawInput {
                    size: (1040.0, 660.0),
                    scale: 1.0,
                    time: Duration::ZERO,
                    focused: true,
                    events,
                };
                let config = FrameConfig {
                    theme: THEME,
                    tier: MotionTier::Off,
                    busy_cadence: Cadence::BUSY,
                    strings: &strings,
                    arg_format: &DisplayFormat,
                    keymap: keymap(),
                    shortcuts: &shortcuts,
                };
                let view = PageView {
                    state: &mut state,
                    settings: &mut settings,
                    restart: false,
                    focused: true,
                    system_fonts: &SYSTEM,
                    profiles: ProfilesView {
                        list: &no_profiles,
                        outcomes: &no_outcomes,
                        config_dir: None,
                        real: None,
                        os: Os::HOST,
                    },
                };
                let mut ui = Ui::begin(&mut store, &input, config, &mut text);
                draw(&mut ui, &table, view, Rect::new(10.0, 34.0, 1020.0, 616.0));
                let _ = ui.finish();
            };
            frame(vec![]);
            frame(vec![]);
            for k in keys {
                frame(key(*k).to_vec());
            }
            frame(key(NamedKey::Enter).to_vec());
            frame(vec![]);
            settings.font
        };
        use NamedKey::{ArrowDown as Down, ArrowUp as Up};
        // From Menlo (row 5) up: JetBrains (4), Cascadia (3), skipping System (2), RznMono (1).
        assert_eq!(run("Menlo", &[Up]), "JetBrains Mono");
        assert_eq!(run("Menlo", &[Up, Up]), "Cascadia Code");
        assert_eq!(run("Menlo", &[Up, Up, Up]), "", "past the System heading");
        // and no further than RznMono: the Built-in heading is never reached.
        assert_eq!(run("Menlo", &[Up, Up, Up, Up, Up]), "");
        // From RznMono down over the System heading to the first system font.
        assert_eq!(run("", &[Down]), "Cascadia Code");
        assert_eq!(
            run("Cascadia Code", &[Down, Down, Down]),
            "Menlo",
            "stays on the last row"
        );
    }

    #[test]
    fn toggles_flip_their_own_field_only() {
        for id in [
            SettingId::FontSmoothing,
            SettingId::Ligatures,
            SettingId::SelectionHugsText,
            SettingId::GlassyBackgrounds,
            SettingId::AutoHideScrollbar,
            SettingId::AnimateOutline,
            SettingId::OutlineFullScreen,
            SettingId::ReportIterm2,
            SettingId::ShellIntegration,
            SettingId::ConfirmClose,
            SettingId::OscClipboard,
            SettingId::OptionAsMeta,
            SettingId::CopyOnSelect,
            SettingId::OscNotifications,
            SettingId::TabControl,
            SettingId::EfficiencyMode,
            SettingId::AutoUpdateCheck,
        ] {
            let mut s = Settings::default();
            let before = flag(&s, id).expect("a toggle");
            set_flag(&mut s, id, !before);
            assert_eq!(flag(&s, id), Some(!before));
            assert_eq!(Settings::default().changed(&s), vec![id]);
        }
        let mut s = Settings::default();
        set_flag(&mut s, SettingId::Shell, true);
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn steppers_step_in_their_units_and_stay_in_range() {
        use SettingId::{FontSize, Scrollback};
        assert_eq!(step_number(FontSize, 13, 1), 14);
        assert_eq!(step_number(FontSize, 13, -1), 12);
        assert_eq!(step_number(FontSize, 32, 1), 32);
        assert_eq!(step_number(FontSize, 8, -1), 8);
        assert_eq!(step_number(Scrollback, 5000, 1), 6000);
        assert_eq!(step_number(Scrollback, 5000, -1), 4000);
        assert_eq!(step_number(Scrollback, 500, -1), 0);
        assert_eq!(step_number(Scrollback, 100_000, 1), 100_000);
        assert_eq!(step_number(Scrollback, 100_000, 1000), 100_000);
        assert_eq!(step_number(SettingId::Shell, 7, 1), 7);
        let mut s = Settings::default();
        set_number(&mut s, FontSize, 99);
        assert_eq!(s.font_size, 32);
        set_number(&mut s, Scrollback, u32::MAX);
        assert_eq!(s.scrollback, 100_000);
        set_number(&mut s, FontSize, 0);
        assert_eq!(s.font_size, 8);
    }

    #[test]
    fn a_text_row_takes_only_text_the_setting_accepts() {
        let mut s = Settings::default();
        assert!(set_text(&mut s, SettingId::Shell, "/bin/zsh"));
        assert_eq!(s.shell, "/bin/zsh");
        assert!(!set_text(&mut s, SettingId::Shell, "a\nb"));
        assert!(!set_text(
            &mut s,
            SettingId::Shell,
            &"x".repeat(MAX_SHELL_BYTES + 1)
        ));
        assert_eq!(s.shell, "/bin/zsh", "a refused text changes nothing");
        assert!(set_text(&mut s, SettingId::Shell, ""));
        assert!(set_text(&mut s, SettingId::ShellArgs, "-l -i"));
        assert!(set_text(&mut s, SettingId::DefaultCwd, "/tmp"));
        assert!(!set_text(&mut s, SettingId::Palette, "x"));
        assert_eq!(s.clone().clamped(), s);
    }

    /// The geometry table of batch 1, at 1040x660.
    #[test]
    fn the_layout_pins_the_geometry_table() {
        let card = Rect::new(10.0, 34.0, 1020.0, 616.0);
        let l = PageLayout::new(card);
        assert_eq!(l.back, Rect::new(20.0, 46.0, 190.0, 32.0));
        assert_eq!(l.heading, (28.0, 94.0));
        assert_eq!((l.nav.x, l.nav.y, l.nav.w), (20.0, 118.0, 190.0));
        assert_eq!(l.divider, Rect::new(220.0, 46.0, 1.0, 592.0));
        assert_eq!(l.page, Rect::new(225.0, 38.0, 801.0, 608.0));
        assert_eq!(l.viewport(), Rect::new(245.0, 58.0, 761.0, 568.0));
        // The groups end 12 px before the viewport's right edge (1006): the thumb has the room.
        let v = l.viewport();
        assert_eq!(v.x + group_width(v), v.right() - 12.0);
        assert_eq!(v.x + group_width(v), 994.0);
        assert_eq!(group_width(Rect::new(0.0, 0.0, 5.0, 5.0)), 0.0);
        // A tiny card has empty rects, not negative ones.
        let t = PageLayout::new(Rect::new(0.0, 0.0, 30.0, 20.0));
        assert!(t.page.w >= 0.0 && t.page.h >= 0.0 && t.divider.h >= 0.0);
    }

    /// General holds the updates toggle (on by default) and efficiency mode, in that order;
    /// About holds no row.
    #[test]
    fn general_holds_the_app_rows_and_about_none() {
        let rows: Vec<SettingId> = groups(Section::General)
            .iter()
            .flat_map(|g| g.rows.iter().map(|r| r.id))
            .collect();
        assert_eq!(
            rows,
            [SettingId::AutoUpdateCheck, SettingId::EfficiencyMode]
        );
        assert!(groups(Section::About).is_empty());
        assert_eq!(Section::ALL[0], Section::General);
        assert_eq!(
            flag(&Settings::default(), SettingId::AutoUpdateCheck),
            Some(true)
        );
    }

    /// The About version row keeps its buttons inside the content width, under the text when they
    /// do not fit beside it, for every update state's button set; the content width tried goes
    /// down to 320 px (the window has no minimum size; the Restart pair is about 250 px wide).
    #[test]
    fn the_version_row_keeps_the_buttons_inside_the_width() {
        // Text widths of "Version 0.9.0" (about 90 px at 13 px) and the buttons as drawn
        // (text + 32): Check ~ 128, Update ~ 78, Restart to update ~ 138.
        let sets: [&[f32]; 3] = [&[128.0], &[128.0, 78.0], &[128.0, 138.0]];
        let (vw, vh) = (90.0, 16.0);
        for w in [560.0, 400.0, 320.0] {
            for set in sets {
                let bw = buttons_width(set);
                let row = version_row(w, vw, vh, bw);
                assert!(row.buttons_x + bw <= w, "w {w} set {set:?}: {row:?}");
                assert!(row.buttons_y + CONTROL_H <= row.h);
                assert!(row.version_y + vh <= row.h);
                // The text and the buttons never share the same pixels.
                if row.buttons_y == 0.0 {
                    assert!(row.buttons_x >= vw + VERSION_GAP);
                } else {
                    assert!(row.buttons_y >= row.version_y + vh);
                }
            }
        }
        // Beside the text when it fits, under it when it does not.
        assert_eq!(version_row(560.0, vw, vh, 128.0).buttons_y, 0.0);
        assert!(version_row(200.0, vw, vh, 128.0).buttons_y > 0.0);
    }

    /// Every update state gets the buttons its `UpdatePanel` allows, Check first, the action
    /// last; Check is the main button only when it is alone.
    #[test]
    fn the_button_plan_follows_the_panel() {
        for state in [
            UpdateState::Idle,
            UpdateState::Checking,
            UpdateState::UpToDate,
            UpdateState::Available {
                version: "0.9.1".into(),
                auto: false,
            },
            UpdateState::Ready("0.9.1".into()),
            UpdateState::Downloading(42),
            UpdateState::Failed("x".into()),
            UpdateState::Unavailable(Unavailable::NotInstalled),
        ] {
            let panel = UpdatePanel::of(&state);
            let plan = button_plan(&state);
            assert_eq!(plan[0].ask, UpdateAsk::Check);
            assert_eq!(plan[0].enabled, panel.check_enabled);
            assert_eq!(plan.len(), 1 + usize::from(panel.action.is_some()));
            assert_eq!(
                plan[0].kind,
                if panel.action.is_some() {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Primary
                }
            );
            assert_eq!(plan.get(1).map(|b| b.ask), panel.action);
        }
    }

    #[test]
    fn the_panel_enables_what_each_state_allows() {
        let p = |state: &UpdateState| UpdatePanel::of(state);
        let panel = |toggle_enabled, check_enabled, action| UpdatePanel {
            toggle_enabled,
            check_enabled,
            action,
        };
        // A copy that cannot update itself: nothing to press, nothing to turn on.
        for why in [Unavailable::NotInstalled, Unavailable::Broken("x".into())] {
            assert_eq!(p(&UpdateState::Unavailable(why)), panel(false, false, None));
        }
        for state in [
            UpdateState::Idle,
            UpdateState::UpToDate,
            UpdateState::Failed("x".into()),
        ] {
            assert_eq!(p(&state), panel(true, true, None), "{state:?}");
        }
        // One operation at a time: no second check while one runs or downloads.
        assert_eq!(p(&UpdateState::Checking), panel(true, false, None));
        assert_eq!(p(&UpdateState::Downloading(40)), panel(true, false, None));
        let found = UpdateState::Available {
            version: "0.9.0".into(),
            auto: false,
        };
        assert_eq!(p(&found), panel(true, true, Some(UpdateAsk::Download)));
        assert_eq!(
            p(&UpdateState::Ready("0.9.0".into())),
            panel(true, false, Some(UpdateAsk::Restart))
        );
    }

    #[test]
    fn the_status_line_says_each_state_in_words() {
        let strings = crate::strings::english();
        let line = |state: UpdateState| update_status(&strings, &state);
        assert_eq!(line(UpdateState::Idle), "Not checked yet.");
        assert_eq!(line(UpdateState::Checking), "Checking for updates…");
        assert_eq!(line(UpdateState::UpToDate), "Luneterm is up to date.");
        assert_eq!(
            line(UpdateState::Available {
                version: "0.9.0".into(),
                auto: true
            }),
            "Luneterm 0.9.0 is available."
        );
        assert_eq!(
            line(UpdateState::Downloading(42)),
            "Downloading the update: 42%"
        );
        assert_eq!(
            line(UpdateState::Ready("0.9.0".into())),
            "Luneterm 0.9.0 is ready. Restarting closes all shells."
        );
        assert_eq!(
            line(UpdateState::Failed("no network".into())),
            "The update failed. No network."
        );
        // The reasons a copy cannot update come from the string table too.
        assert_eq!(
            line(UpdateState::Unavailable(Unavailable::NotInstalled)),
            "Updates need the Luneterm installer."
        );
        assert_eq!(
            line(UpdateState::Unavailable(Unavailable::Broken(
                "state".into()
            ))),
            "Updates are unavailable. State."
        );
    }

    #[test]
    fn a_reason_gets_a_final_period_unless_it_has_a_closing_mark() {
        assert_eq!(sentence("no network"), "No network.");
        assert_eq!(sentence("cancelled."), "Cancelled.");
        assert_eq!(
            sentence("cut off at https://host/…"),
            "Cut off at https://host/…"
        );
        assert_eq!(sentence("really?"), "Really?");
        assert_eq!(sentence("stop!"), "Stop!");
        assert_eq!(sentence(""), "");
    }

    #[test]
    fn the_about_notices_name_only_what_this_build_carries() {
        let strings = crate::strings::english();
        let names: Vec<&str> = NOTICES.iter().map(|(n, _)| strings.tr(n)).collect();
        assert!(names.iter().any(|n| n.starts_with("xterm.js")));
        assert!(names.iter().any(|n| n.contains("RznSans")));
        // RznMono 1.003 carries the Nerd icons: their notice follows it, and nothing names RobotoMono
        let at = |what: &str| names.iter().position(|n| n.contains(what));
        assert!(at("RznMono").is_some_and(|i| Some(i + 1) == at("Nerd Fonts icons")));
        assert!(names.iter().all(|n| !n.contains("RobotoMono")));
        for (_, l) in NOTICES {
            assert!(!strings.tr(l).is_empty());
        }
    }

    fn two_profiles() -> Profiles {
        let mut profiles = Profiles::default();
        for (id, name, color) in [
            ("p7k2m", "Work", ProfileColor::Teal),
            ("q8r3n", "Client", ProfileColor::Orange),
        ] {
            profiles
                .create(
                    ProfileId::parse(id).expect("id"),
                    name,
                    color,
                    Share::recommended(),
                )
                .expect("a profile");
        }
        profiles
    }

    fn pid(text: &str) -> ProfileId {
        ProfileId::parse(text).expect("id")
    }

    #[test]
    fn profiles_is_the_fourth_of_five_sections_and_has_no_rows() {
        assert_eq!(Section::ALL.len(), 5);
        assert_eq!(Section::ALL[3], Section::Profiles);
        assert_eq!(Section::ALL[0], Section::General);
        assert!(groups(Section::Profiles).is_empty());
    }

    #[test]
    fn the_share_summary_counts_the_rows_this_system_shows() {
        let t = crate::strings::english();
        let none = Share::default();
        assert_eq!(share_summary(&t, none, Os::Macos), "Shares nothing");
        let two = Share::recommended();
        assert_eq!(share_summary(&t, two, Os::Macos), "Shares 2 of 4");
        // Windows shows no shell row, so its flag is not counted.
        assert_eq!(share_summary(&t, two, Os::Windows), "Shares 1 of 3");
        let only_shell = Share {
            shell: true,
            ..none
        };
        assert_eq!(share_summary(&t, only_shell, Os::Windows), "Shares nothing");
    }

    #[test]
    fn a_row_says_why_its_file_was_left_and_the_cloud_row_says_nothing() {
        let t = crate::strings::english();
        let target = |item| crate::profiles::blocks::targets(item, Os::Macos)[0];
        let line = |row, outcomes: &Outcomes| {
            row_status(&t, row, Some(outcomes), false, Os::Macos).map(|l| l.text)
        };
        for (why, said) in [
            (Why::Link, ".gitconfig is a link"),
            (Why::NotAFile, ".gitconfig is not a regular file"),
            (Why::TooLarge, ".gitconfig is too large"),
            (Why::Damaged, ".gitconfig has damaged Luneterm markers"),
            (
                Why::Utf16,
                ".gitconfig is saved as UTF-16; save it as UTF-8",
            ),
            (Why::NotOwned, ".gitconfig could not be written"),
            (Why::BadPath, ".gitconfig could not be written"),
            (
                Why::Io(std::io::ErrorKind::PermissionDenied),
                ".gitconfig could not be written",
            ),
        ] {
            let outcomes = vec![(target(Item::Git), Outcome::Skipped(why))];
            assert_eq!(
                line(ShareRow::Git, &outcomes),
                Some(format!("Not changed: {said}"))
            );
            // Only the row of the item says it.
            assert_eq!(line(ShareRow::Shell, &outcomes), None);
            assert_eq!(line(ShareRow::Cloud, &outcomes), None);
        }
        let done = vec![
            (target(Item::Git), Outcome::Written),
            (target(Item::Shell), Outcome::Unchanged),
        ];
        assert_eq!(line(ShareRow::Git, &done), None);
        assert_eq!(row_status(&t, ShareRow::Git, None, false, Os::Macos), None);
        // The first skipped file of the item, with its path in the home.
        let shell = crate::profiles::blocks::targets(Item::Shell, Os::Macos);
        let fish = *shell.last().expect("fish");
        let outcomes = vec![
            (shell[0], Outcome::Written),
            (fish, Outcome::Skipped(Why::Link)),
        ];
        assert_eq!(
            line(ShareRow::Shell, &outcomes).as_deref(),
            Some("Not changed: .config/fish/config.fish is a link")
        );
        // Windows paths use its separator.
        let win = crate::profiles::blocks::targets(Item::Powershell, Os::Windows)[0];
        let outcomes = vec![(win, Outcome::Skipped(Why::Link))];
        assert_eq!(
            row_status(
                &t,
                ShareRow::Powershell,
                Some(&outcomes),
                false,
                Os::Windows
            )
            .map(|l| l.text)
            .as_deref(),
            Some("Not changed: Documents\\PowerShell\\Microsoft.PowerShell_profile.ps1 is a link")
        );
    }

    #[test]
    fn from_inside_a_profile_each_file_row_says_sharing_cannot_be_changed() {
        let t = crate::strings::english();
        let said = Some("Sharing cannot be changed from a Luneterm started inside a profile");
        for row in [ShareRow::Shell, ShareRow::Powershell, ShareRow::Git] {
            let line = row_status(&t, row, None, true, Os::Macos);
            assert_eq!(line.map(|l| l.text).as_deref(), said);
        }
        assert_eq!(row_status(&t, ShareRow::Cloud, None, true, Os::Macos), None);
        let git = crate::profiles::blocks::targets(Item::Git, Os::Macos)[0];
        let outcomes = vec![(git, Outcome::Skipped(Why::Nested))];
        assert_eq!(
            row_status(&t, ShareRow::Git, Some(&outcomes), false, Os::Macos)
                .map(|l| l.text)
                .as_deref(),
            said
        );
    }

    #[test]
    fn the_selection_steps_inside_the_list_and_moves_up_after_a_removal() {
        let list = two_profiles();
        let work = Choice::Profile(pid("p7k2m"));
        let client = Choice::Profile(pid("q8r3n"));
        assert_eq!(selection_step(&list, &Choice::Default, -1), Choice::Default);
        assert_eq!(selection_step(&list, &Choice::Default, 1), work);
        assert_eq!(selection_step(&list, &work, 1), client);
        assert_eq!(selection_step(&list, &client, 1), client);
        assert_eq!(selection_after_removal(&list, &pid("q8r3n")), work);
        assert_eq!(
            selection_after_removal(&list, &pid("p7k2m")),
            Choice::Default
        );
    }

    #[test]
    fn a_name_edit_asks_for_a_rename_only_when_the_name_is_usable_and_new() {
        let list = two_profiles();
        let work = list.get(&pid("p7k2m")).expect("work").clone();
        let mut state = ProfilesState::default();
        let ask = |state: &mut ProfilesState, text: &str| {
            state.name_edit(&work).text = text.to_owned();
            state.flush_name(&list)
        };
        assert_eq!(state.flush_name(&list), None, "no edit, nothing");
        assert_eq!(ask(&mut state, "Work"), None, "unchanged");
        for bad in ["", "client", "Default", "a\u{202E}b"] {
            assert_eq!(ask(&mut state, bad), None, "{bad:?}");
            // The refused text stays in the field.
            assert_eq!(state.name_edit(&work).text, bad);
        }
        assert_eq!(
            ask(&mut state, "  Lab "),
            Some(ProfileAsk::Rename(pid("p7k2m"), "Lab".to_owned()))
        );
        assert_eq!(
            state.name_edit(&work).text,
            "Work",
            "the app has not saved yet"
        );
        // Only spaces around the saved name: nothing to ask, the field shows the saved name.
        assert_eq!(ask(&mut state, " Work "), None);
        assert_eq!(state.name_edit(&work).text, "Work");
    }

    #[test]
    fn an_edit_of_a_deleting_profile_asks_nothing() {
        let mut list = two_profiles();
        let work = list.get(&pid("p7k2m")).expect("work").clone();
        let mut state = ProfilesState::default();
        state.name_edit(&work).text = "Lab".to_owned();
        assert!(list.mark_deleting(&work.id));
        assert_eq!(state.flush_name(&list), None);
    }

    /// The Profiles section on the toolkit's harness, with the app's strings (step 11): what each
    /// control asks, what the accessibility tree says, and the measures the visual gates ask for.
    /// Everything is staged in memory.
    mod profiles_page {
        use std::path::PathBuf;
        use std::time::Duration;

        use lune_ui::access::{Node, Role, State};
        use lune_ui::input::{Event, Key, Modifiers, NamedKey, PointerButton, RawInput, keymap};
        use lune_ui::lunegit_dark::THEME;
        use lune_ui::motion::{Cadence, MotionTier};
        use lune_ui::shortcuts::Shortcuts;
        use lune_ui::text::{TextCache, TextSystem};
        use lune_ui::ui::{FrameConfig, UiStore};

        use super::*;

        // Absolute on the system the test runs on (a `/Users/...` path is not absolute on
        // Windows, and the page makes the config directory absolute before it shows a home).
        const HOME: &str = if cfg!(windows) {
            r"C:\Users\demo"
        } else {
            "/Users/demo"
        };
        const CONFIG: &str = if cfg!(windows) {
            r"C:\Users\demo\.luneterm"
        } else {
            "/Users/demo/.luneterm"
        };
        const REAL_CONFIG: &str = if cfg!(windows) {
            r"C:\Users\demo\.config"
        } else {
            "/Users/demo/.config"
        };
        const NAME_LEN: f32 = 1040.0;

        struct Page {
            store: UiStore,
            text: TextCache,
            state: PageState,
            settings: Settings,
            list: Profiles,
            outcomes: HashMap<ProfileId, Outcomes>,
            real: RealPaths,
            /// The card's height: tall enough that nothing is scrolled out.
            h: f32,
        }

        impl Page {
            fn new(selected: Choice) -> Page {
                let settings = Settings::default().clamped();
                let mut state = PageState::new(Section::Profiles, &settings);
                state.profiles.selected = selected;
                let mut list = two_profiles();
                assert!(list.set_share(&pid("p7k2m"), Share::recommended()));
                assert!(list.set_share(&pid("q8r3n"), Share::default()));
                let mut page = Page {
                    store: UiStore::default(),
                    text: fonts::bundled_text_cache(),
                    state,
                    settings,
                    list,
                    outcomes: HashMap::new(),
                    real: RealPaths {
                        home: PathBuf::from(HOME),
                        config: PathBuf::from(REAL_CONFIG),
                        documents: None,
                        nested: false,
                    },
                    h: 1600.0,
                };
                page.frame(vec![]);
                page.frame(vec![]);
                page
            }

            fn work() -> Page {
                Page::new(Choice::Profile(pid("p7k2m")))
            }

            /// One frame; the page's `Select` and `Rename` asks are applied after it, as the app
            /// does.
            fn frame(&mut self, events: Vec<Event>) -> (PageOut, Vec<Node>) {
                let input = RawInput {
                    size: (NAME_LEN, self.h + 44.0),
                    scale: 1.0,
                    time: Duration::ZERO,
                    focused: true,
                    events,
                };
                let (strings, shortcuts) = (crate::strings::english(), Shortcuts::default());
                let config = FrameConfig {
                    theme: THEME,
                    tier: MotionTier::Off,
                    busy_cadence: Cadence::BUSY,
                    strings: &strings,
                    arg_format: &DisplayFormat,
                    keymap: keymap(),
                    shortcuts: &shortcuts,
                };
                let view = PageView {
                    state: &mut self.state,
                    settings: &mut self.settings,
                    restart: false,
                    focused: true,
                    system_fonts: &SYSTEM,
                    profiles: ProfilesView {
                        list: &self.list,
                        outcomes: &self.outcomes,
                        config_dir: Some(Path::new(CONFIG)),
                        real: Some(&self.real),
                        os: Os::Macos,
                    },
                };
                let mut ui = Ui::begin(&mut self.store, &input, config, &mut self.text);
                let out = draw(
                    &mut ui,
                    &strings,
                    view,
                    Rect::new(10.0, 34.0, 1020.0, self.h),
                );
                let (_, frame) = ui.finish();
                for ask in &out.profiles {
                    match ask {
                        ProfileAsk::Select(c) => self.state.profiles.selected = c.clone(),
                        ProfileAsk::Rename(id, name) => {
                            self.list.rename(id, name).expect("a usable name");
                        }
                        _ => {}
                    }
                }
                (out, frame.tree.nodes)
            }

            fn nodes(&mut self) -> Vec<Node> {
                self.frame(vec![]).1
            }

            fn node(&mut self, role: Role, name: &str) -> Node {
                self.nodes()
                    .into_iter()
                    .find(|n| n.role == role && n.name == name)
                    .unwrap_or_else(|| panic!("no {role:?} {name:?}"))
            }

            fn has(&mut self, role: Role, name: &str) -> bool {
                self.nodes()
                    .iter()
                    .any(|n| n.role == role && n.name == name)
            }

            /// A click at the node's middle, at `fx` of its width; every ask of its frames.
            fn click_at(&mut self, role: Role, name: &str, fx: f32) -> Vec<ProfileAsk> {
                let b = self.node(role, name).bounds;
                let at = (b.x + b.w * fx, b.y + b.h / 2.0);
                let mut asks = Vec::new();
                for events in [
                    vec![Event::PointerMoved { pos: at }],
                    vec![button(at, true)],
                    vec![button(at, false)],
                    vec![],
                    vec![],
                ] {
                    asks.extend(self.frame(events).0.profiles);
                }
                asks
            }

            fn click(&mut self, role: Role, name: &str) -> Vec<ProfileAsk> {
                self.click_at(role, name, 0.5)
            }

            fn key(&mut self, key: NamedKey) -> Vec<ProfileAsk> {
                let events = [true, false]
                    .map(|pressed| Event::Key {
                        key: Key::Named(key),
                        pressed,
                        repeat: false,
                        modifiers: Modifiers::default(),
                    })
                    .to_vec();
                let mut asks = self.frame(events).0.profiles;
                asks.extend(self.frame(vec![]).0.profiles);
                asks
            }

            /// Clicks the end of the name field and types `text` there.
            fn type_name(&mut self, text: &str) -> Vec<ProfileAsk> {
                let mut asks = self.click_at(Role::TextInput, "Name", 0.9);
                asks.extend(self.frame(vec![Event::Text(text.to_owned())]).0.profiles);
                asks.extend(self.frame(vec![]).0.profiles);
                asks
            }
        }

        fn button(pos: (f32, f32), pressed: bool) -> Event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            }
        }

        /// A profile's list text: its home under the real one as `~`, in this system's separator.
        fn home_text(id: &str, shares: &str) -> String {
            let sep = std::path::MAIN_SEPARATOR;
            format!("~{sep}.luneterm{sep}profiles{sep}{id}{sep}home, {shares}")
        }

        fn choice(id: &str) -> Choice {
            Choice::Profile(pid(id))
        }

        #[test]
        fn the_list_has_default_each_profile_their_homes_and_shares_and_new_profile() {
            let mut page = Page::work();
            let nodes = page.nodes();
            assert!(
                nodes
                    .iter()
                    .any(|n| n.role == Role::List && n.name == "Profiles")
            );
            let items: Vec<(&str, &str, bool)> = nodes
                .iter()
                .filter(|n| n.role == Role::ListItem && n.description.is_some())
                .map(|n| {
                    (
                        n.name.as_str(),
                        n.description.as_deref().unwrap_or(""),
                        n.states.contains(State::Selected),
                    )
                })
                .collect();
            assert_eq!(
                items,
                [
                    ("Default", &*format!("{HOME} (your home)"), false),
                    ("Work", &*home_text("p7k2m", "Shares 2 of 4"), true),
                    ("Client", &*home_text("q8r3n", "Shares nothing"), false),
                ]
            );
            assert!(page.has(Role::Button, "New Profile\u{2026}"));
        }

        #[test]
        fn a_click_and_up_and_down_move_the_selection_and_new_profile_asks() {
            let mut page = Page::work();
            let asks = page.click(Role::ListItem, "Client");
            assert_eq!(asks, [ProfileAsk::Select(choice("q8r3n"))]);
            assert_eq!(page.key(NamedKey::ArrowDown), [], "no row below");
            assert_eq!(
                page.key(NamedKey::ArrowUp),
                [ProfileAsk::Select(choice("p7k2m"))]
            );
            assert_eq!(
                page.key(NamedKey::ArrowUp),
                [ProfileAsk::Select(Choice::Default)]
            );
            assert_eq!(
                page.key(NamedKey::ArrowDown),
                [ProfileAsk::Select(choice("p7k2m"))]
            );
            assert_eq!(
                page.click(Role::Button, "New Profile\u{2026}"),
                [ProfileAsk::New]
            );
        }

        #[test]
        fn default_has_the_paragraph_and_no_control_and_a_profile_has_each_in_order() {
            let mut page = Page::new(Choice::Default);
            for (role, name) in [
                (Role::TextInput, "Name"),
                (Role::RadioGroup, "Color"),
                (Role::Button, "Show in Finder"),
                (Role::Switch, "Use for new tabs"),
                (Role::Button, "Delete Profile\u{2026}"),
            ] {
                assert!(!page.has(role, name), "{name}");
            }
            assert!(!page.nodes().iter().any(|n| n.role == Role::Switch));
            let mut page = Page::work();
            let order = [
                (Role::TextInput, "Name"),
                (Role::RadioGroup, "Color"),
                (Role::Button, "Show in Finder"),
                (Role::Switch, "Use for new tabs"),
                (Role::Switch, "Shell startup files"),
                (Role::Switch, "PowerShell profile"),
                (Role::Switch, "Git config"),
                (Role::Switch, "Cloud and Kubernetes logins"),
                (Role::Button, "Delete Profile\u{2026}"),
            ];
            let tops: Vec<f32> = order
                .into_iter()
                .map(|(role, name)| page.node(role, name).bounds.y)
                .collect();
            assert!(tops.windows(2).all(|w| w[0] < w[1]), "{tops:?}");
        }

        #[test]
        fn each_control_of_the_detail_asks_its_own_ask() {
            let mut page = Page::work();
            let work = pid("p7k2m");
            assert_eq!(
                page.click(Role::Radio, "Purple"),
                [ProfileAsk::Recolour(work.clone(), ProfileColor::Purple)]
            );
            assert_eq!(page.click(Role::Radio, "Teal"), [], "its own colour");
            assert_eq!(
                page.click(Role::Button, "Show in Finder"),
                [ProfileAsk::Reveal(work.clone())]
            );
            assert_eq!(
                page.click(Role::Switch, "Use for new tabs"),
                [ProfileAsk::SetNewTab(Some(work.clone()))]
            );
            assert!(page.list.set_new_tab(Some(&work)));
            assert_eq!(
                page.click(Role::Switch, "Use for new tabs"),
                [ProfileAsk::SetNewTab(None)]
            );
            assert_eq!(
                page.click(Role::Switch, "Git config"),
                [ProfileAsk::SetShare(work.clone(), ShareRow::Git, true)]
            );
            assert_eq!(
                page.click(Role::Switch, "Shell startup files"),
                [ProfileAsk::SetShare(work.clone(), ShareRow::Shell, false)]
            );
            assert_eq!(
                page.click(Role::Switch, "Cloud and Kubernetes logins"),
                [ProfileAsk::SetShare(work.clone(), ShareRow::Cloud, true)]
            );
            assert_eq!(
                page.click(Role::Button, "Delete Profile\u{2026}"),
                [ProfileAsk::Delete(work)]
            );
        }

        #[test]
        fn the_name_is_saved_on_enter_and_when_focus_leaves_and_a_bad_one_is_not() {
            let work = pid("p7k2m");
            // Enter.
            let mut page = Page::work();
            assert_eq!(page.type_name("2"), [], "typing asks nothing");
            assert_eq!(
                page.key(NamedKey::Enter),
                [ProfileAsk::Rename(work.clone(), "Work2".to_owned())]
            );
            // Focus leaves for a row: the rename comes, and the row is chosen.
            let mut page = Page::work();
            page.type_name("s");
            let asks = page.click(Role::ListItem, "Client");
            assert!(
                asks.contains(&ProfileAsk::Rename(work.clone(), "Works".to_owned())),
                "{asks:?}"
            );
            assert!(asks.contains(&ProfileAsk::Select(choice("q8r3n"))));
            assert_eq!(
                asks.iter()
                    .filter(|a| matches!(a, ProfileAsk::Rename(..)))
                    .count(),
                1,
                "{asks:?}"
            );
            // Another section.
            let mut page = Page::work();
            page.type_name("x");
            let asks = page.click(Role::ListItem, "General");
            assert_eq!(asks, [ProfileAsk::Rename(work.clone(), "Workx".to_owned())]);
            // Back.
            let mut page = Page::work();
            page.type_name("y");
            let asks = page.click(Role::ListItem, "Back to terminal");
            assert_eq!(asks, [ProfileAsk::Rename(work.clone(), "Worky".to_owned())]);
            // A name another profile has: shown, and never asked.
            let mut page = Page::work();
            page.list.rename(&pid("q8r3n"), "Work!").expect("free");
            page.type_name("!");
            assert_eq!(page.key(NamedKey::Enter), []);
            let field = page.node(Role::TextInput, "Name");
            assert!(field.states.contains(State::Invalid), "marked");
            assert_eq!(
                page.click(Role::ListItem, "Default"),
                [ProfileAsk::Select(Choice::Default)]
            );
        }

        #[test]
        fn a_deleting_profile_has_every_control_disabled_and_says_so() {
            let mut page = Page::work();
            assert!(page.list.mark_deleting(&pid("p7k2m")));
            let nodes = page.nodes();
            let row = nodes
                .iter()
                .find(|n| n.role == Role::ListItem && n.name == "Work")
                .expect("row");
            assert!(
                row.description
                    .as_deref()
                    .is_some_and(|d| d.ends_with("Deleting\u{2026}")),
                "{:?}",
                row.description
            );
            let controls = [
                (Role::TextInput, "Name"),
                (Role::Radio, "Blue"),
                (Role::Radio, "Teal"),
                (Role::Button, "Show in Finder"),
                (Role::Switch, "Use for new tabs"),
                (Role::Switch, "Shell startup files"),
                (Role::Switch, "PowerShell profile"),
                (Role::Switch, "Git config"),
                (Role::Switch, "Cloud and Kubernetes logins"),
                (Role::Button, "Delete Profile\u{2026}"),
            ];
            for (role, name) in controls {
                assert!(
                    page.node(role, name).states.contains(State::Disabled),
                    "{name}"
                );
                assert_eq!(page.click(role, name), [], "{name}");
            }
            // The list and New Profile stay usable.
            assert_eq!(
                page.click(Role::ListItem, "Client"),
                [ProfileAsk::Select(choice("q8r3n"))]
            );
        }

        #[test]
        fn from_inside_a_profile_the_file_toggles_are_off_and_the_cloud_one_works() {
            let mut page = Page::work();
            page.real.nested = true;
            for name in ["Shell startup files", "PowerShell profile", "Git config"] {
                assert!(
                    page.node(Role::Switch, name)
                        .states
                        .contains(State::Disabled),
                    "{name}"
                );
            }
            assert_eq!(
                page.click(Role::Switch, "Cloud and Kubernetes logins"),
                [ProfileAsk::SetShare(pid("p7k2m"), ShareRow::Cloud, true)]
            );
        }

        /// Visual gate 2: the page's controls end where the Terminal page's toggles and combos
        /// do. The Delete button's right edge is the cards' (the form decision).
        #[test]
        fn the_controls_end_at_the_terminal_pages_right_edge() {
            let mut terminal = Page::work();
            terminal.state.section = Section::Terminal;
            terminal.frame(vec![]);
            let nodes = terminal.nodes();
            let edges: Vec<f32> = nodes
                .iter()
                .filter(|n| matches!(n.role, Role::Switch | Role::ComboBox))
                .map(|n| n.bounds.x + n.bounds.w)
                .collect();
            assert!(!edges.is_empty());
            let edge = edges[0];
            assert!(edges.iter().all(|e| *e == edge), "{edges:?}");
            let mut page = Page::work();
            println!("terminal controls end at x {edge}");
            for (role, name) in [
                (Role::TextInput, "Name"),
                (Role::RadioGroup, "Color"),
                (Role::Button, "Show in Finder"),
                (Role::Switch, "Use for new tabs"),
                (Role::Switch, "Shell startup files"),
                (Role::Switch, "PowerShell profile"),
                (Role::Switch, "Git config"),
                (Role::Switch, "Cloud and Kubernetes logins"),
                (Role::Button, "Delete Profile\u{2026}"),
            ] {
                let b = page.node(role, name).bounds;
                println!("{name}: x {} to {}", b.x, b.x + b.w);
                if name == "Delete Profile\u{2026}" {
                    assert_eq!(b.x + b.w, edge + 16.0, "the cards' right edge");
                } else {
                    assert_eq!(b.x + b.w, edge, "{name}");
                }
            }
        }

        /// Visual gate 5: the copy the decisions fix (D3, D19, D22) is exactly as decided.
        #[test]
        fn the_copy_is_the_decided_one() {
            let t = crate::strings::english();
            for (key, text) in [
                (
                    "profile.page.intro",
                    "Each profile is its own home folder (~): its own dotfiles, shell history \
                     and git identity. Logins kept there are separate too, and on macOS so is \
                     the keychain; ssh is shared by every profile.",
                ),
                (
                    "profile.page.ssh",
                    "SSH always uses your account\u{2019}s ~/.ssh. ssh does not look in a \
                     profile\u{2019}s home folder.",
                ),
                (
                    "profile.page.cloud.desc",
                    "Use your real AWS, gcloud and kubectl configuration. AWS SSO sign-ins stay \
                     per profile.",
                ),
                ("profile.share.cloud", "Cloud and Kubernetes logins"),
                ("profile.share.shell", "Shell startup files"),
                ("profile.share.powershell", "PowerShell profile"),
                ("profile.share.git", "Git config"),
                ("profile.page.sharesNone", "Shares nothing"),
                (
                    "profile.page.git.note",
                    " \u{b7} keep off for a separate git name and email",
                ),
            ] {
                assert_eq!(t.tr(key), text, "{key}");
            }
            assert_eq!(
                files_text(Item::Shell, Os::Macos),
                ".zshenv .zprofile .zshrc .zlogin .profile .bashrc config.fish"
            );
            assert_eq!(
                files_text(Item::Powershell, Os::Windows),
                "Microsoft.PowerShell_profile.ps1"
            );
            // D22: the shell row is macOS and Linux only, and the page draws no other.
            let mut page = Page::work();
            let switches: Vec<String> = page
                .nodes()
                .into_iter()
                .filter(|n| n.role == Role::Switch)
                .map(|n| n.name)
                .collect();
            assert_eq!(switches.len(), 5, "{switches:?}");
        }

        /// Visual gate 3: nothing wraps past its room or is cut, but the home path.
        #[test]
        fn the_staged_text_fits_its_room() {
            let strings = crate::strings::english();
            let mut text = fonts::bundled_text_cache();
            let vp = PageLayout::new(Rect::new(10.0, 34.0, 1020.0, 616.0)).viewport();
            let w = group_width(vp);
            let inner = w - 2.0 * BODY_X;
            let theme = THEME;
            let mut lines = |what: &str, spec: Spec, room: f32| {
                let spans = text.lines(&spec.clone().wrapped(room), 1.0);
                let (widest, _) = text.measure(&spec.wrapped(room), 1.0);
                println!(
                    "{what}: {} line(s), widest {widest:.1} of {room}",
                    spans.len()
                );
                assert!(widest <= room + 0.01, "{what}");
                spans.len()
            };
            let desc = |key: &str| Spec::plain(strings.tr(key), desc_style(&theme));
            lines("intro", desc("profile.page.intro"), w);
            lines("default text", desc("profile.page.defaultText"), inner);
            lines("shared text", desc("profile.page.shared.desc"), inner);
            lines("ssh", desc("profile.page.ssh"), inner);
            // A row's room for its description beside a control `cw` wide.
            let room = |cw: f32| (w - 8.0 - 24.0 - cw - 24.0).max(40.0);
            let mono = |text: String| Spec::plain(text, mono_style(&theme));
            for (what, spec, cw) in [
                ("name desc", desc("profile.page.name.desc"), FIELD_W),
                (
                    "color desc",
                    desc("profile.page.color.desc"),
                    profile_form::swatch_row_w(),
                ),
                (
                    "new tabs desc",
                    Spec::plain(
                        strings.tr_fmt("profile.page.newTab.desc", &[&"\u{2318}T"], &DisplayFormat),
                        desc_style(&theme),
                    ),
                    TOGGLE_W,
                ),
                (
                    "shell files",
                    mono(files_text(Item::Shell, Os::Macos)),
                    TOGGLE_W,
                ),
                (
                    "powershell file",
                    mono(files_text(Item::Powershell, Os::Macos)),
                    TOGGLE_W,
                ),
                (
                    "git files",
                    Spec {
                        runs: vec![
                            (files_text(Item::Git, Os::Macos), mono_style(&theme)),
                            (
                                strings.tr("profile.page.git.note").to_owned(),
                                Style::ui(theme.font_s, theme.fg_tertiary),
                            ),
                        ],
                        wrap: None,
                    },
                    TOGGLE_W,
                ),
                ("cloud desc", desc("profile.page.cloud.desc"), TOGGLE_W),
            ] {
                assert_eq!(lines(what, spec, room(cw)), 1, "{what}");
            }
        }
    }
}
