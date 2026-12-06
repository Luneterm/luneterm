//! `settings.json` (plan M10 step 5, D5, D17): the settings model to and from JSON.
//!
//! The file is `{"version": 1, <field>: <value>, ...}`. Reading is lenient per field and strict
//! about the file: a field of the wrong type, or an enum name nobody knows, takes its default and
//! the rest is kept; the numbers and texts go through [`Settings::clamped`]. A file that is not
//! JSON, is over the reader's limits, is not an object, has no integer `version`, or has a newer
//! one than this build knows is [`Reject`]ed whole (the store keeps a copy and the defaults run).
//!
//! Fields this build does not know are tolerated, and written back unchanged after the known ones,
//! so a newer build's settings are not lost by an older one that saved.

use lune_ui::json::{self, Value};

use super::json_write::{Json, WriteError};
use super::{Reject, read_version};
use crate::settings::{
    BlurLevel, GlassStyle, MAX_PANE_WIDTH, MIN_PANE_WIDTH, Motion, OutlineAnim, Settings, Theme,
    WindowOpacity,
};

/// The version this build writes and reads.
pub const SETTINGS_VERSION: i64 = 1;

/// The settings and what the file held that this build does not know.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SettingsDoc {
    pub settings: Settings,
    /// Top-level members this build has no field for, in file order.
    pub unknown: Vec<(String, Json)>,
}

/// The names this build writes, in the order it writes them.
const KEYS: [&str; 33] = [
    "theme",
    "glass",
    "menu_blur",
    "window_opacity",
    "motion",
    "font",
    "font_size",
    "font_smoothing",
    "ligatures",
    "selection_hugs_text",
    "palette",
    "glassy_backgrounds",
    "auto_hide_scrollbar",
    "animate_outline",
    "outline",
    "outline_full_screen",
    "scrollback",
    "default_cwd",
    "shell",
    "shell_args",
    "report_iterm2",
    "shell_integration",
    "confirm_close",
    "osc_clipboard",
    "option_as_meta",
    "copy_on_select",
    "osc_notifications",
    "tab_control",
    "efficiency_mode",
    "auto_update_check",
    "update_channel",
    "side_pane",
    "side_pane_width",
];

fn member<'a>(members: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    members.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Replaces `field` with the value the member holds when it has the right type.
fn text(members: &[(String, Value)], key: &str, field: &mut String) {
    if let Some(Value::String(s)) = member(members, key) {
        field.clone_from(s);
    }
}

fn flag(members: &[(String, Value)], key: &str, field: &mut bool) {
    if let Some(Value::Bool(b)) = member(members, key) {
        *field = *b;
    }
}

fn number(members: &[(String, Value)], key: &str, field: &mut u32) {
    if let Some(v) = member(members, key)
        && let Ok(n) = v.as_int()
        && let Ok(n) = u32::try_from(n)
    {
        *field = n;
    }
}

fn named<T: Copy>(
    members: &[(String, Value)],
    key: &str,
    field: &mut T,
    from: fn(&str) -> Option<T>,
) {
    if let Some(Value::String(s)) = member(members, key)
        && let Some(v) = from(s)
    {
        *field = v;
    }
}

/// A pane width is any number, rounded and held within its range; anything else keeps the field.
fn pane_width(members: &[(String, Value)], key: &str, field: &mut u32) {
    if let Some(v) = member(members, key)
        && let Ok(n) = v.as_f64()
    {
        // Inside the range, so the cast is exact.
        *field = n
            .round()
            .clamp(f64::from(MIN_PANE_WIDTH), f64::from(MAX_PANE_WIDTH)) as u32;
    }
}

/// Reads a settings file's bytes. See the module docs for what is rejected.
pub fn parse_settings(bytes: &[u8]) -> Result<SettingsDoc, Reject> {
    let value = json::parse(bytes).map_err(|_| Reject::Unreadable)?;
    let Value::Object(members) = &value else {
        return Err(Reject::NotAnObject);
    };
    read_version(members, SETTINGS_VERSION)?;
    let mut s = Settings::default();
    named(members, "theme", &mut s.theme, Theme::from_name);
    named(members, "glass", &mut s.glass, GlassStyle::from_name);
    named(members, "menu_blur", &mut s.menu_blur, BlurLevel::from_name);
    named(
        members,
        "window_opacity",
        &mut s.window_opacity,
        WindowOpacity::from_name,
    );
    named(members, "motion", &mut s.motion, Motion::from_name);
    text(members, "font", &mut s.font);
    number(members, "font_size", &mut s.font_size);
    flag(members, "font_smoothing", &mut s.font_smoothing);
    flag(members, "ligatures", &mut s.ligatures);
    flag(members, "selection_hugs_text", &mut s.selection_hugs_text);
    text(members, "palette", &mut s.palette);
    flag(members, "glassy_backgrounds", &mut s.glassy_backgrounds);
    flag(members, "auto_hide_scrollbar", &mut s.auto_hide_scrollbar);
    flag(members, "animate_outline", &mut s.animate_outline);
    named(members, "outline", &mut s.outline, OutlineAnim::from_name);
    flag(members, "outline_full_screen", &mut s.outline_full_screen);
    number(members, "scrollback", &mut s.scrollback);
    text(members, "default_cwd", &mut s.default_cwd);
    text(members, "shell", &mut s.shell);
    text(members, "shell_args", &mut s.shell_args);
    flag(members, "report_iterm2", &mut s.report_iterm2);
    flag(members, "shell_integration", &mut s.shell_integration);
    flag(members, "confirm_close", &mut s.confirm_close);
    flag(members, "osc_clipboard", &mut s.osc_clipboard);
    flag(members, "option_as_meta", &mut s.option_as_meta);
    flag(members, "copy_on_select", &mut s.copy_on_select);
    flag(members, "osc_notifications", &mut s.osc_notifications);
    flag(members, "tab_control", &mut s.tab_control);
    flag(members, "efficiency_mode", &mut s.efficiency_mode);
    flag(members, "auto_update_check", &mut s.auto_update_check);
    text(members, "update_channel", &mut s.update_channel);
    if let Some(Value::Bool(b)) = member(members, "side_pane") {
        s.side_pane = Some(*b);
    }
    pane_width(members, "side_pane_width", &mut s.side_pane_width);
    let unknown = members
        .iter()
        .filter(|(k, _)| k != "version" && !KEYS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), Json::from_value(v)))
        .collect();
    Ok(SettingsDoc {
        settings: s.clamped(),
        unknown,
    })
}

/// The text of a settings file: `version`, the known fields, then the unknown ones.
pub fn render_settings(doc: &SettingsDoc) -> Result<String, WriteError> {
    let s = doc.settings.clone().clamped();
    let int = |n: u32| Json::Int(i64::from(n));
    let mut members: Vec<(String, Json)> = vec![
        ("version".into(), Json::Int(SETTINGS_VERSION)),
        ("theme".into(), Json::Str(s.theme.name().into())),
        ("glass".into(), Json::Str(s.glass.name().into())),
        ("menu_blur".into(), Json::Str(s.menu_blur.name().into())),
        (
            "window_opacity".into(),
            Json::Str(s.window_opacity.name().into()),
        ),
        ("motion".into(), Json::Str(s.motion.name().into())),
        ("font".into(), Json::Str(s.font)),
        ("font_size".into(), int(s.font_size)),
        ("font_smoothing".into(), Json::Bool(s.font_smoothing)),
        ("ligatures".into(), Json::Bool(s.ligatures)),
        (
            "selection_hugs_text".into(),
            Json::Bool(s.selection_hugs_text),
        ),
        ("palette".into(), Json::Str(s.palette)),
        (
            "glassy_backgrounds".into(),
            Json::Bool(s.glassy_backgrounds),
        ),
        (
            "auto_hide_scrollbar".into(),
            Json::Bool(s.auto_hide_scrollbar),
        ),
        ("animate_outline".into(), Json::Bool(s.animate_outline)),
        ("outline".into(), Json::Str(s.outline.name().into())),
        (
            "outline_full_screen".into(),
            Json::Bool(s.outline_full_screen),
        ),
        ("scrollback".into(), int(s.scrollback)),
        ("default_cwd".into(), Json::Str(s.default_cwd)),
        ("shell".into(), Json::Str(s.shell)),
        ("shell_args".into(), Json::Str(s.shell_args)),
        ("report_iterm2".into(), Json::Bool(s.report_iterm2)),
        ("shell_integration".into(), Json::Bool(s.shell_integration)),
        ("confirm_close".into(), Json::Bool(s.confirm_close)),
        ("osc_clipboard".into(), Json::Bool(s.osc_clipboard)),
        ("option_as_meta".into(), Json::Bool(s.option_as_meta)),
        ("copy_on_select".into(), Json::Bool(s.copy_on_select)),
        ("osc_notifications".into(), Json::Bool(s.osc_notifications)),
        ("tab_control".into(), Json::Bool(s.tab_control)),
        ("efficiency_mode".into(), Json::Bool(s.efficiency_mode)),
        ("auto_update_check".into(), Json::Bool(s.auto_update_check)),
        ("update_channel".into(), Json::Str(s.update_channel)),
    ];
    if let Some(shown) = s.side_pane {
        members.push(("side_pane".into(), Json::Bool(shown)));
    }
    members.push(("side_pane_width".into(), int(s.side_pane_width)));
    members.extend(doc.unknown.iter().cloned());
    Json::Object(members).to_text()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_changed() -> Settings {
        Settings {
            theme: Theme::Lunegit,
            glass: GlassStyle::LiquidRegular,
            menu_blur: BlurLevel::High,
            window_opacity: WindowOpacity::P75,
            motion: Motion::Reduced,
            font: "Some Mono".into(),
            font_size: 17,
            font_smoothing: false,
            ligatures: true,
            selection_hugs_text: true,
            palette: "Nord".into(),
            glassy_backgrounds: false,
            auto_hide_scrollbar: false,
            animate_outline: false,
            outline: OutlineAnim::Comet,
            outline_full_screen: true,
            scrollback: 123,
            default_cwd: "/tmp".into(),
            shell: "/bin/zsh".into(),
            shell_args: "-l -x".into(),
            report_iterm2: true,
            shell_integration: false,
            confirm_close: false,
            osc_clipboard: false,
            option_as_meta: true,
            copy_on_select: false,
            osc_notifications: false,
            tab_control: false,
            efficiency_mode: false,
            auto_update_check: false,
            update_channel: "beta".into(),
            side_pane: Some(false),
            side_pane_width: 300,
        }
    }

    #[test]
    fn every_field_round_trips() {
        for settings in [Settings::default(), all_changed()] {
            let doc = SettingsDoc {
                settings,
                unknown: Vec::new(),
            };
            let text = render_settings(&doc).expect("writes");
            assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
        }
    }

    #[test]
    fn every_window_opacity_round_trips_by_its_percentage_name() {
        for w in WindowOpacity::ALL.iter().copied() {
            let doc = SettingsDoc {
                settings: Settings {
                    window_opacity: w,
                    ..Settings::default()
                },
                unknown: Vec::new(),
            };
            let text = render_settings(&doc).expect("writes");
            assert!(
                text.contains(&format!("\"window_opacity\":\"{}\"", w.name())),
                "{text}"
            );
            assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
        }
    }

    #[test]
    fn a_missing_or_unknown_window_opacity_loads_as_zero() {
        let d = Settings::default();
        assert_eq!(d.window_opacity, WindowOpacity::P0);
        for file in [
            r#"{"version":1}"#,
            r#"{"version":1,"window_opacity":"33"}"#,
            r#"{"version":1,"window_opacity":""}"#,
            r#"{"version":1,"window_opacity":50}"#,
        ] {
            let doc = parse_settings(file.as_bytes()).expect("a lenient read");
            assert_eq!(doc.settings.window_opacity, WindowOpacity::P0, "{file}");
            assert!(doc.unknown.is_empty(), "{file}: the key is known");
        }
    }

    #[test]
    fn the_side_pane_choice_round_trips_and_a_file_without_it_has_not_chosen() {
        for shown in [Some(true), Some(false), None] {
            let doc = SettingsDoc {
                settings: Settings {
                    side_pane: shown,
                    ..Settings::default()
                },
                unknown: Vec::new(),
            };
            let text = render_settings(&doc).expect("writes");
            match shown {
                Some(b) => assert!(text.contains(&format!("\"side_pane\":{b}")), "{text}"),
                None => assert!(!text.contains("\"side_pane\":"), "{text}"),
            }
            assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
        }
        for file in [
            r#"{"version":1}"#,
            r#"{"version":1,"side_pane":"true"}"#,
            r#"{"version":1,"side_pane":1}"#,
            r#"{"version":1,"side_pane":null}"#,
        ] {
            let doc = parse_settings(file.as_bytes()).expect("a lenient read");
            assert_eq!(doc.settings.side_pane, None, "{file}");
            assert!(doc.unknown.is_empty(), "{file}: the key is known");
        }
    }

    #[test]
    fn the_side_pane_width_is_clamped_and_a_non_number_reads_as_248() {
        let read = |v: &str| {
            let file = format!(r#"{{"version":1,"side_pane_width":{v}}}"#);
            let doc = parse_settings(file.as_bytes()).expect("a lenient read");
            assert!(doc.unknown.is_empty(), "{file}: the key is known");
            doc.settings.side_pane_width
        };
        assert_eq!(read("199"), 200);
        assert_eq!(read("200"), 200);
        assert_eq!(read("333"), 333);
        assert_eq!(read("420"), 420);
        assert_eq!(read("421"), 420);
        assert_eq!(read("-5"), 200);
        assert_eq!(read("1e12"), 420);
        assert_eq!(read("250.6"), 251);
        for not_a_number in [r#""300""#, "true", "null", "[300]", "{}"] {
            assert_eq!(read(not_a_number), 248, "{not_a_number}");
        }
        assert_eq!(
            parse_settings(br#"{"version":1}"#)
                .expect("read")
                .settings
                .side_pane_width,
            248
        );
        let doc = SettingsDoc {
            settings: Settings {
                side_pane_width: 420,
                ..Settings::default()
            },
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"side_pane_width\":420"), "{text}");
        assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
    }

    #[test]
    fn the_file_names_the_version_and_stores_enums_and_fonts_by_name() {
        let text = render_settings(&SettingsDoc {
            settings: all_changed(),
            unknown: Vec::new(),
        })
        .expect("writes");
        assert!(text.starts_with("{\"version\":1,"), "{text}");
        assert!(text.contains("\"theme\":\"lunegit\""), "{text}");
        assert!(text.contains("\"glass\":\"liquid-regular\""));
        assert!(text.contains("\"font\":\"Some Mono\""));
        assert!(text.contains("\"palette\":\"Nord\""));
        assert!(!text.contains("keep_glass_inactive"));
    }

    #[test]
    fn a_saved_default_glass_loads_as_the_default_style_with_no_migration() {
        // M10 D6: the name `default` outlived the change of what the default looks like (step 13).
        let doc = parse_settings(br#"{"version":1,"glass":"default"}"#).expect("parses");
        assert_eq!(doc.settings.glass, GlassStyle::Default);
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"glass\":\"default\""), "{text}");
    }

    /// The default palette is now "Luneterm One"; a saved "One Dark" is still One Dark (no migration).
    #[test]
    fn a_saved_one_dark_palette_loads_as_one_dark() {
        let doc = parse_settings(br#"{"version":1,"palette":"One Dark"}"#).expect("parses");
        assert_eq!(doc.settings.palette, "One Dark");
    }

    #[test]
    fn a_wrong_typed_field_takes_its_default_and_keeps_the_rest() {
        let doc = parse_settings(
            br#"{"version":1,"font_size":"big","glass":7,"motion":"warp","scrollback":12.5,
                 "confirm_close":"no","shell":["zsh"],"osc_clipboard":false,"palette":"Nord"}"#,
        )
        .expect("a lenient read");
        let d = Settings::default();
        assert_eq!(doc.settings.font_size, d.font_size);
        assert_eq!(doc.settings.glass, d.glass);
        assert_eq!(
            doc.settings.motion, d.motion,
            "an unknown name is no variant"
        );
        assert_eq!(
            doc.settings.scrollback, d.scrollback,
            "a fraction is no integer"
        );
        assert!(doc.settings.confirm_close, "a string is no bool");
        assert_eq!(doc.settings.shell, d.shell);
        // The fields that were fine are kept.
        assert!(!doc.settings.osc_clipboard);
        assert_eq!(doc.settings.palette, "Nord");
    }

    /// A file from before the setting has no `theme`, and one with a value this build does not know
    /// (or of the wrong type) has none either: both load as Luneterm and keep the rest of the file.
    /// `lunegit` is read and written back.
    #[test]
    fn theme_defaults_to_luneterm_reads_lunegit_and_ignores_what_it_does_not_know() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        assert_eq!(
            read(r#"{"version":1,"palette":"Nord"}"#).theme,
            Theme::Luneterm
        );
        for bad in [
            r#""Lunegit""#,
            r#""dark""#,
            "7",
            "true",
            "null",
            r#"["lunegit"]"#,
        ] {
            let s = read(&format!(
                r#"{{"version":1,"theme":{bad},"glass":"off","palette":"Nord"}}"#
            ));
            assert_eq!(s.theme, Theme::Luneterm, "{bad}");
            assert_eq!(s.glass, GlassStyle::Off, "{bad}: the rest is kept");
            assert_eq!(s.palette, "Nord", "{bad}: the rest is kept");
        }
        let lunegit = read(r#"{"version":1,"theme":"lunegit","glass":"off"}"#);
        assert_eq!(
            (lunegit.theme, lunegit.glass),
            (Theme::Lunegit, GlassStyle::Off)
        );
        let doc = SettingsDoc {
            settings: lunegit,
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"theme\":\"lunegit\""), "{text}");
        assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
    }

    /// A file from before the setting has no `font_smoothing`: smoothing is on. A value of the
    /// wrong type is on too, and the other fields are kept.
    #[test]
    fn font_smoothing_defaults_to_on_and_reads_off() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        assert!(read(r#"{"version":1,"palette":"Nord"}"#).font_smoothing);
        let wrong = read(r#"{"version":1,"font_smoothing":"off","palette":"Nord"}"#);
        assert!(wrong.font_smoothing, "a string is no bool");
        assert_eq!(wrong.palette, "Nord");
        assert!(!read(r#"{"version":1,"font_smoothing":false}"#).font_smoothing);
        let doc = SettingsDoc {
            settings: Settings {
                font_smoothing: false,
                ..Settings::default()
            },
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"font_smoothing\":false"), "{text}");
    }

    /// A file with no `ligatures` key: ligatures are off. A value of the wrong type is off too;
    /// `true` reads on; the key is written.
    #[test]
    fn ligatures_default_off_and_read_on() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        assert!(!read(r#"{"version":1,"palette":"Nord"}"#).ligatures);
        let wrong = read(r#"{"version":1,"ligatures":"on","palette":"Nord"}"#);
        assert!(!wrong.ligatures, "a string is no bool");
        assert_eq!(wrong.palette, "Nord");
        assert!(read(r#"{"version":1,"ligatures":true}"#).ligatures);
        let doc = SettingsDoc {
            settings: Settings {
                ligatures: true,
                ..Settings::default()
            },
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"ligatures\":true"), "{text}");
    }

    /// A file with no `selection_hugs_text` key: the selection does not hug the text. A value of
    /// the wrong type is off too; `true` reads on; the key is written.
    #[test]
    fn selection_hugs_text_default_off_and_read_on() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        assert!(!read(r#"{"version":1,"palette":"Nord"}"#).selection_hugs_text);
        let wrong = read(r#"{"version":1,"selection_hugs_text":"on","palette":"Nord"}"#);
        assert!(!wrong.selection_hugs_text, "a string is no bool");
        assert_eq!(wrong.palette, "Nord");
        assert!(read(r#"{"version":1,"selection_hugs_text":true}"#).selection_hugs_text);
        let doc = SettingsDoc {
            settings: Settings {
                selection_hugs_text: true,
                ..Settings::default()
            },
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"selection_hugs_text\":true"), "{text}");
    }

    /// A file with no `glassy_backgrounds` key: the cell backgrounds are glassy. A value of the
    /// wrong type keeps the default (on); `false` reads off; the key is written.
    #[test]
    fn glassy_backgrounds_default_on_and_read_off() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        assert!(read(r#"{"version":1,"palette":"Nord"}"#).glassy_backgrounds);
        let wrong = read(r#"{"version":1,"glassy_backgrounds":"off","palette":"Nord"}"#);
        assert!(
            wrong.glassy_backgrounds,
            "a string is no bool: the default stays on"
        );
        assert_eq!(wrong.palette, "Nord");
        assert!(!read(r#"{"version":1,"glassy_backgrounds":false}"#).glassy_backgrounds);
        let doc = SettingsDoc {
            settings: Settings {
                glassy_backgrounds: true,
                ..Settings::default()
            },
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"glassy_backgrounds\":true"), "{text}");
    }

    /// A file with no `auto_hide_scrollbar` key: the scroll bar auto-hides. A value of the wrong
    /// type keeps the default (on); `false` reads off; the key is written.
    #[test]
    fn auto_hide_scrollbar_default_on_and_read_off() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        assert!(read(r#"{"version":1,"palette":"Nord"}"#).auto_hide_scrollbar);
        let wrong = read(r#"{"version":1,"auto_hide_scrollbar":"off","palette":"Nord"}"#);
        assert!(
            wrong.auto_hide_scrollbar,
            "a string is no bool: the default stays on"
        );
        assert_eq!(wrong.palette, "Nord");
        assert!(!read(r#"{"version":1,"auto_hide_scrollbar":false}"#).auto_hide_scrollbar);
        let doc = SettingsDoc {
            settings: Settings {
                auto_hide_scrollbar: true,
                ..Settings::default()
            },
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"auto_hide_scrollbar\":true"), "{text}");
    }

    /// A file with neither `copy_on_select` nor `efficiency_mode`: both are on. A value of the
    /// wrong type keeps the default (on); `false` reads off; both keys are written.
    #[test]
    fn copy_on_select_and_efficiency_default_on_and_read_off() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        let missing = read(r#"{"version":1,"palette":"Nord"}"#);
        assert!(missing.copy_on_select && missing.efficiency_mode);
        let wrong = read(r#"{"version":1,"copy_on_select":"off","efficiency_mode":"off"}"#);
        assert!(
            wrong.copy_on_select,
            "a string is no bool: the default stays on"
        );
        assert!(
            wrong.efficiency_mode,
            "a string is no bool: the default stays on"
        );
        let off = read(r#"{"version":1,"copy_on_select":false,"efficiency_mode":false}"#);
        assert!(!off.copy_on_select && !off.efficiency_mode);
        let doc = SettingsDoc {
            settings: off,
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"copy_on_select\":false"), "{text}");
        assert!(text.contains("\"efficiency_mode\":false"), "{text}");
        assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
    }

    /// A file without `osc_notifications` loads it on; a string keeps the default on; `false`
    /// reads off and is written back as `false`.
    #[test]
    fn osc_notifications_defaults_on_and_reads_off() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        let missing = read(r#"{"version":1,"palette":"Nord"}"#);
        assert!(missing.osc_notifications);
        let wrong = read(r#"{"version":1,"osc_notifications":"off"}"#);
        assert!(
            wrong.osc_notifications,
            "a string is no bool: the default stays on"
        );
        let off = read(r#"{"version":1,"osc_notifications":false}"#);
        assert!(!off.osc_notifications);
        let doc = SettingsDoc {
            settings: off,
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"osc_notifications\":false"), "{text}");
        assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
        let unknown = parse_settings(br#"{"version":1,"osc_notifications":true}"#)
            .expect("parses")
            .unknown;
        assert!(unknown.is_empty(), "a known key is not unknown");
    }

    /// A file without `tab_control` loads it on; a string keeps the default on; `false` reads off
    /// and is written back as `false`.
    #[test]
    fn tab_control_defaults_on_and_reads_off() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        assert!(read(r#"{"version":1,"palette":"Nord"}"#).tab_control);
        assert!(
            read(r#"{"version":1,"tab_control":"off"}"#).tab_control,
            "a string is no bool: the default stays on"
        );
        let off = read(r#"{"version":1,"tab_control":false}"#);
        assert!(!off.tab_control);
        let doc = SettingsDoc {
            settings: off,
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"tab_control\":false"), "{text}");
        assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
        let unknown = parse_settings(br#"{"version":1,"tab_control":true}"#)
            .expect("parses")
            .unknown;
        assert!(unknown.is_empty(), "a known key is not unknown");
    }

    /// A file without `auto_update_check` (every file written before updates existed) loads it
    /// on; a string keeps it on; `false` reads off and is written back as `false`.
    #[test]
    fn auto_update_check_defaults_on_and_reads_off() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses").settings;
        assert!(Settings::default().auto_update_check);
        let missing = read(r#"{"version":1,"palette":"Nord"}"#);
        assert!(missing.auto_update_check);
        let wrong = read(r#"{"version":1,"auto_update_check":"off"}"#);
        assert!(
            wrong.auto_update_check,
            "a string is no bool: the default stays on"
        );
        let off = read(r#"{"version":1,"auto_update_check":false}"#);
        assert!(!off.auto_update_check);
        let doc = SettingsDoc {
            settings: off,
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert!(text.contains("\"auto_update_check\":false"), "{text}");
        assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
        let unknown = parse_settings(br#"{"version":1,"auto_update_check":true}"#)
            .expect("parses")
            .unknown;
        assert!(unknown.is_empty(), "a known key is not unknown");
    }

    /// `update_channel` is empty in a file that never had it, round-trips, is not an unknown
    /// member, and a value of the wrong type or length reads as not recorded.
    #[test]
    fn update_channel_round_trips_and_a_bad_value_reads_as_not_recorded() {
        let read = |json: &str| parse_settings(json.as_bytes()).expect("parses");
        assert_eq!(Settings::default().update_channel, "");
        assert_eq!(read(r#"{"version":1}"#).settings.update_channel, "");
        let beta = read(r#"{"version":1,"update_channel":"beta"}"#);
        assert_eq!(beta.settings.update_channel, "beta");
        assert!(beta.unknown.is_empty(), "a known key is not unknown");
        let text = render_settings(&beta).expect("writes");
        assert!(text.contains("\"update_channel\":\"beta\""), "{text}");
        assert_eq!(parse_settings(text.as_bytes()), Ok(beta));
        // Not a string: stays empty. A control character or 33 bytes: reset to empty.
        assert_eq!(
            read(r#"{"version":1,"update_channel":7}"#)
                .settings
                .update_channel,
            ""
        );
        assert_eq!(
            read(r#"{"version":1,"update_channel":"be\u0007ta"}"#)
                .settings
                .update_channel,
            ""
        );
        let long = format!(r#"{{"version":1,"update_channel":"{}"}}"#, "a".repeat(33));
        assert_eq!(read(&long).settings.update_channel, "");
    }

    #[test]
    fn numbers_and_texts_are_range_checked_through_clamped() {
        let doc = parse_settings(
            br#"{"version":1,"font_size":99,"scrollback":4000000000,"font":"a\u0007b",
                 "default_cwd":"/tmp/\u001b","shell_args":"ok"}"#,
        )
        .expect("read");
        let d = Settings::default();
        assert_eq!(doc.settings.font_size, d.font_size, "99 is outside 8..=32");
        assert_eq!(doc.settings.scrollback, 100_000, "capped");
        assert_eq!(doc.settings.font, d.font, "a control character resets it");
        assert_eq!(doc.settings.default_cwd, "");
        assert_eq!(doc.settings.shell_args, "ok");
        // Negative and out-of-u32 numbers are no numbers for these fields.
        let doc = parse_settings(br#"{"version":1,"font_size":-3,"scrollback":-1}"#).expect("read");
        assert_eq!(doc.settings, d);
    }

    #[test]
    fn the_whole_file_is_refused_when_it_is_not_a_settings_object() {
        for (bytes, why) in [
            (&b""[..], Reject::Unreadable),
            (b"{", Reject::Unreadable),
            (b"not json", Reject::Unreadable),
            (b"\xff\xfe\x00", Reject::Unreadable),
            (b"[1,2]", Reject::NotAnObject),
            (b"\"x\"", Reject::NotAnObject),
            (b"{}", Reject::MissingVersion),
            (br#"{"font_size":12}"#, Reject::MissingVersion),
            (br#"{"version":"1"}"#, Reject::MissingVersion),
            (br#"{"version":1.5}"#, Reject::MissingVersion),
            (br#"{"version":0}"#, Reject::OldVersion(0)),
            (br#"{"version":-4}"#, Reject::OldVersion(-4)),
            (br#"{"version":2}"#, Reject::NewerVersion(2)),
            (
                br#"{"version":9007199254740992}"#,
                Reject::NewerVersion(1 << 53),
            ),
            // a key twice is an error to the reader
            (br#"{"version":1,"version":1}"#, Reject::Unreadable),
        ] {
            assert_eq!(
                parse_settings(bytes),
                Err(why),
                "{:?}",
                String::from_utf8_lossy(bytes)
            );
        }
        // Over the reader's input limit.
        let big = format!(r#"{{"version":1,"x":"{}"}}"#, "a".repeat(json::MAX_INPUT));
        assert_eq!(parse_settings(big.as_bytes()), Err(Reject::Unreadable));
        // Nesting past the reader's depth.
        let deep = format!(
            r#"{{"version":1,"x":{}1{}}}"#,
            "[".repeat(20),
            "]".repeat(20)
        );
        assert_eq!(parse_settings(deep.as_bytes()), Err(Reject::Unreadable));
    }

    #[test]
    fn unknown_fields_are_tolerated_and_written_back_after_the_known_ones() {
        let doc = parse_settings(
            br#"{"version":1,"from_the_future":{"a":[1,2,{"b":null}]},"font_size":14,"flag":true}"#,
        )
        .expect("read");
        assert_eq!(doc.settings.font_size, 14);
        let names: Vec<_> = doc.unknown.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["from_the_future", "flag"]);
        let text = render_settings(&doc).expect("writes");
        assert!(
            text.contains(r#""from_the_future":{"a":[1,2,{"b":null}]}"#),
            "{text}"
        );
        assert!(text.ends_with("\"flag\":true}\n"));
        assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
    }

    #[test]
    fn a_hostile_setting_text_round_trips_or_is_reset_never_corrupting_the_file() {
        // Quotes, backslashes and the longest shell text the model allows.
        let doc = SettingsDoc {
            settings: Settings {
                shell: format!("\"{}\\", "q\"\\".repeat(300)),
                shell_args: "a\"b\\c".into(),
                ..Settings::default()
            },
            unknown: Vec::new(),
        };
        let text = render_settings(&doc).expect("writes");
        assert_eq!(parse_settings(text.as_bytes()), Ok(doc));
    }

    #[test]
    fn a_seeded_fuzz_of_bytes_never_panics_and_only_ever_gives_a_doc_or_a_reject() {
        // Mutations of a valid file and of random bytes: every input is Ok or a named reject.
        let valid = render_settings(&SettingsDoc {
            settings: all_changed(),
            unknown: Vec::new(),
        })
        .expect("writes")
        .into_bytes();
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let (mut ok, mut rejected) = (0, 0);
        for round in 0..3000 {
            let mut bytes = if round % 3 == 0 {
                (0..(next() % 300)).map(|_| next() as u8).collect()
            } else {
                valid.clone()
            };
            if round % 3 != 0 {
                for _ in 0..=(next() % 4) {
                    let at = (next() as usize) % bytes.len();
                    match next() % 3 {
                        0 => bytes[at] = next() as u8,
                        1 => bytes.truncate(at),
                        _ => bytes.insert(at, next() as u8),
                    }
                    if bytes.is_empty() {
                        break;
                    }
                }
            }
            match parse_settings(&bytes) {
                Ok(doc) => {
                    ok += 1;
                    // Whatever it read is inside the model's ranges.
                    assert_eq!(doc.settings.clone().clamped(), doc.settings);
                }
                Err(_) => rejected += 1,
            }
        }
        assert!(ok > 0 && rejected > 0, "ok {ok}, rejected {rejected}");
    }
}
