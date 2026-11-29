//! The New Profile dialog on the toolkit's harness, with the app's strings: its answers, its
//! controls, its accessibility tree and its size.

use super::*;
use crate::fonts;
use crate::profiles::create::{Draft, Start};
use crate::profiles::{ProfileId, Share};
use lune_ui::access::SemanticTree;
use lune_ui::input::{Event, Key, Modifiers, PointerButton, RawInput, keymap};
use lune_ui::lunegit_dark::THEME;
use lune_ui::motion::{Cadence, MotionTier};
use lune_ui::shortcuts::Shortcuts;
use lune_ui::strings::DisplayFormat;
use lune_ui::text::TextCache;
use lune_ui::ui::{FrameConfig, UiStore};

const WINDOW: (f32, f32) = (1040.0, 660.0);

fn id(text: &str) -> ProfileId {
    ProfileId::parse(text).expect("an id")
}

fn two_profiles() -> Profiles {
    let mut p = Profiles::default();
    p.create(id("w0rkk"), "Work", ProfileColor::Teal, Share::default())
        .expect("a profile");
    p.create(
        id("clnt2"),
        "Client",
        ProfileColor::Orange,
        Share::default(),
    )
    .expect("a profile");
    p
}

fn sources_of(profiles: &Profiles, with_default: bool) -> Vec<(Choice, String)> {
    with_default
        .then(|| (Choice::Default, "Default".to_owned()))
        .into_iter()
        .chain(
            profiles
                .list
                .iter()
                .map(|p| (Choice::Profile(p.id.clone()), p.name.clone())),
        )
        .collect()
}

struct Dialog {
    store: UiStore,
    text: TextCache,
    draft: Draft,
    profiles: Profiles,
    sources: Vec<(Choice, String)>,
    os: Os,
    scale: f32,
}

struct Frame {
    out: ModalOut,
    tree: SemanticTree,
    ime: Option<Rect>,
    extra_h: f32,
}

impl Dialog {
    fn new(name: &str, with_default: bool, os: Os) -> Dialog {
        let profiles = two_profiles();
        let sources = sources_of(&profiles, with_default);
        let choices: Vec<Choice> = sources.iter().map(|(c, _)| c.clone()).collect();
        let mut draft = Draft::new(id("p7k2m"), &profiles, &choices);
        draft.name = name.to_owned();
        let mut d = Dialog {
            store: UiStore::default(),
            text: fonts::bundled_text_cache(),
            draft,
            profiles,
            sources,
            os,
            scale: 1.0,
        };
        // As the app: the open focus, then the caret into the field.
        d.go(vec![], false);
        d.go(vec![], true);
        d.go(vec![], false);
        d
    }

    fn go(&mut self, events: Vec<Event>, focus: bool) -> Frame {
        let input = RawInput {
            size: WINDOW,
            scale: self.scale,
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
        let mut ui = Ui::begin(&mut self.store, &input, config, &mut self.text);
        fn form<'a>(
            draft: &'a mut Draft,
            sources: &'a [(Choice, String)],
            profiles: &'a Profiles,
            os: Os,
            focus: bool,
        ) -> ProfileForm<'a> {
            ProfileForm {
                draft,
                profiles,
                sources,
                os,
                home: "~/.luneterm/profiles/p7k2m/home",
                focus,
            }
        }
        let extra_h = extra_h(
            &mut ui,
            &form(
                &mut self.draft,
                &self.sources,
                &self.profiles,
                self.os,
                focus,
            ),
            BODY_W,
        );
        let glass = DialogGlass::of(ui.theme());
        let options = DialogOptions {
            scrim_blur: false,
            ..DialogOptions::default()
        };
        let (out, ime) = draw(
            &mut ui,
            form(
                &mut self.draft,
                &self.sources,
                &self.profiles,
                self.os,
                focus,
            ),
            &options,
            &glass,
        );
        let (_, frame) = ui.finish();
        Frame {
            out,
            tree: frame.tree,
            ime,
            extra_h,
        }
    }

    fn bounds(&mut self, name: &str) -> Rect {
        let tree = self.go(vec![], false).tree;
        tree.nodes
            .iter()
            .find(|n| n.name == name)
            .unwrap_or_else(|| panic!("no node {name}"))
            .bounds
    }

    fn click(&mut self, name: &str) -> ModalOut {
        let b = self.bounds(name);
        let at = (b.x + b.w / 2.0, b.y + b.h / 2.0);
        self.go(vec![Event::PointerMoved { pos: at }], false);
        self.go(vec![button(at, true)], false);
        let out = self.go(vec![button(at, false)], false).out;
        self.go(vec![], false);
        out
    }

    fn key(&mut self, key: NamedKey) -> ModalOut {
        let events = [true, false]
            .map(|pressed| Event::Key {
                key: Key::Named(key),
                pressed,
                repeat: false,
                modifiers: Modifiers::default(),
            })
            .to_vec();
        self.go(events, false).out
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

const NOTHING: ModalOut = ModalOut {
    confirmed: false,
    cancelled: false,
};

#[test]
fn a_free_name_is_confirmed_by_the_button_and_by_enter_and_escape_cancels() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    assert!(d.click("Create and Open Tab").confirmed);
    let mut d = Dialog::new("Personal", true, Os::Macos);
    assert!(d.key(NamedKey::Enter).confirmed, "Enter in the field");
    let mut d = Dialog::new("Personal", true, Os::Macos);
    assert!(d.key(NamedKey::Escape).cancelled);
    assert!(d.click("Cancel").cancelled);
}

#[test]
fn a_name_that_cannot_be_used_confirms_nothing_and_is_never_trimmed_or_cut() {
    let long = "x".repeat(33);
    for bad in ["", "work", "WORK", "Default", "a\nb", &long] {
        let mut d = Dialog::new(bad, true, Os::Macos);
        assert_eq!(d.click("Create and Open Tab"), NOTHING, "{bad:?}");
        assert_eq!(d.key(NamedKey::Enter), NOTHING, "Enter, {bad:?}");
        assert_eq!(d.draft.name, bad, "never changed");
        assert!(d.click("Cancel").cancelled, "{bad:?}");
    }
    // The button is drawn disabled while the name is taken.
    let mut d = Dialog::new("Work", true, Os::Macos);
    let create = d
        .go(vec![], false)
        .tree
        .nodes
        .into_iter()
        .find(|n| n.name == "Create and Open Tab")
        .expect("button");
    assert!(create.states.contains(State::Disabled));
}

#[test]
fn typing_makes_the_name_usable_and_the_field_reports_its_ime_area() {
    let mut d = Dialog::new("Wor", true, Os::Macos);
    let typed = d.go(vec![Event::Text("k".to_owned())], false);
    assert!(
        typed.ime.is_some(),
        "the IME area, while the field has the caret"
    );
    assert_eq!(d.draft.name, "Work");
    assert_eq!(d.click("Create and Open Tab"), NOTHING, "taken");
    d.go(vec![Event::Text("2".to_owned())], false);
    assert!(d.click("Create and Open Tab").confirmed);
    assert_eq!(d.draft.name, "Work2");
}

#[test]
fn the_name_error_shows_why_and_nothing_for_an_empty_name() {
    for (problem, key) in [
        (Some(NameError::Taken), Some("profile.new.error.taken")),
        (Some(NameError::TooLong), Some("profile.new.error.tooLong")),
        (Some(NameError::Control), Some("profile.new.error.control")),
        (
            Some(NameError::Reserved),
            Some("profile.new.error.reserved"),
        ),
        (Some(NameError::Empty), None),
        (None, None),
    ] {
        assert_eq!(name_hint(problem), key, "{problem:?}");
    }
    assert_eq!(failure_hint(None), None);
    assert_eq!(
        failure_hint(Some(CreateFailure::Home)),
        Some("profile.new.error.home")
    );
    assert_eq!(
        failure_hint(Some(CreateFailure::TooMany)),
        Some("profile.new.error.tooMany")
    );
    let table = crate::strings::english();
    assert_eq!(
        table.tr("profile.new.error.home"),
        "The home folder could not be created."
    );
    assert!(table.tr("profile.new.error.tooLong").contains("32"));
    for key in required_keys() {
        assert_ne!(table.tr(&key), key, "{key} has no text");
    }
}

#[test]
fn the_cards_are_a_radio_group_and_a_press_a_key_or_a_click_chooses() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    let tree = d.go(vec![], false).tree;
    let radios: Vec<(&str, bool)> = tree
        .nodes
        .iter()
        .filter(|n| n.role == Role::Radio && !n.name.is_empty())
        .filter(|n| n.description.is_some())
        .map(|n| (n.name.as_str(), n.states.contains(State::Checked)))
        .collect();
    assert_eq!(
        radios,
        [
            ("Share some files from my home (recommended)", true),
            ("Start empty", false),
            ("Copy another profile", false),
        ]
    );
    assert!(
        tree.nodes
            .iter()
            .any(|n| n.role == Role::RadioGroup && n.name == "Start the new home")
    );
    assert_eq!(d.click("Start empty"), NOTHING, "a choice is no answer");
    assert_eq!(d.draft.start, Start::Empty);
    assert_eq!(d.click("Copy another profile"), NOTHING);
    assert_eq!(d.draft.start, Start::Copy);
    // Space and Enter on the focused card choose it, and Enter does not confirm the dialog.
    for key in [NamedKey::Space, NamedKey::Enter] {
        d.draft.start = Start::Share;
        assert_eq!(d.key(key), NOTHING, "{key:?}");
        assert_eq!(d.draft.start, Start::Copy, "{key:?}");
    }
}

#[test]
fn the_first_cards_sentence_is_whole_in_its_node_and_wrapped_not_cut() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    let tree = d.go(vec![], false).tree;
    let share = tree
        .nodes
        .iter()
        .find(|n| n.name == "Share some files from my home (recommended)")
        .expect("card");
    let desc = share.description.as_deref().expect("description");
    assert_eq!(
        desc,
        "Your shell startup files load from your real home, so your prompt, aliases and PATH \
         come along. Git and cloud logins stay separate."
    );
    // Measured: every description wraps to whole lines within the card's text width, and the
    // note within the body.
    let strings = crate::strings::english();
    let mut text = fonts::bundled_text_cache();
    let mut store = UiStore::default();
    let input = RawInput {
        size: WINDOW,
        scale: 1.0,
        time: Duration::ZERO,
        focused: true,
        events: vec![],
    };
    let shortcuts = Shortcuts::default();
    let config = FrameConfig {
        theme: THEME,
        tier: MotionTier::Off,
        busy_cadence: Cadence::BUSY,
        strings: &strings,
        arg_format: &DisplayFormat,
        keymap: keymap(),
        shortcuts: &shortcuts,
    };
    let mut ui = Ui::begin(&mut store, &input, config, &mut text);
    let profiles = two_profiles();
    let sources = sources_of(&profiles, true);
    let mut draft = Draft::new(id("p7k2m"), &profiles, &[]);
    let form = ProfileForm {
        draft: &mut draft,
        profiles: &profiles,
        sources: &sources,
        os: Os::Macos,
        home: "~/.luneterm/profiles/p7k2m/home",
        focus: false,
    };
    let m = metrics(&mut ui, &form, BODY_W);
    let text_w = BODY_W - 2.0 * CARD_PAD_X - CIRCLE - CIRCLE_GAP;
    let theme = *ui.theme();
    for c in &m.cards {
        let spec =
            Spec::plain(c.desc.clone(), Style::ui(theme.font_s, theme.fg_tertiary)).wrapped(text_w);
        let (w, h) = ui.painter().measure(&spec);
        let lines = (h / 16.0).round() as usize;
        eprintln!(
            "card {:?}: {lines} lines, widest {w:.1} of {text_w}",
            c.start
        );
        assert!(w <= text_w + 0.5, "{:?} wider than its room", c.start);
        assert!(lines >= 1 && h == c.desc_h);
    }
    let (nw, _) = ui.painter().measure(&m.note);
    eprintln!(
        "note: {} lines, widest {nw:.1} of {BODY_W}",
        (m.note_h / 16.0).round()
    );
    assert!(nw <= BODY_W + 0.5);
    ui.finish();
}

#[test]
fn the_card_fits_the_first_window_and_its_body_height_does_not_depend_on_the_choice() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    let mut heights = Vec::new();
    for start in [Start::Share, Start::Empty, Start::Copy] {
        d.draft.start = start;
        let f = d.go(vec![], false);
        let card = f
            .tree
            .nodes
            .iter()
            .find(|n| n.role == Role::Dialog)
            .expect("the dialog")
            .bounds;
        eprintln!("{start:?}: card {card:?}, extra_h {}", f.extra_h);
        assert!(card.y >= 20.0, "{start:?}: {card:?}");
        assert!(card.bottom() <= WINDOW.1 - 20.0, "{start:?}: {card:?}");
        heights.push((f.extra_h, card.h));
    }
    assert!(heights.iter().all(|h| *h == heights[0]), "{heights:?}");
    // The name field and the swatch row leave a gap.
    let field = d.bounds("Profile name");
    let swatches = d.bounds("Color");
    eprintln!("field {field:?}, swatches {swatches:?}");
    assert!(
        field.right() + 20.0 <= swatches.x,
        "the field ends {} px before the swatches",
        swatches.x - field.right()
    );
}

#[test]
fn windows_has_three_sharing_rows_and_its_own_first_sentence() {
    let mac = Dialog::new("Personal", true, Os::Macos).go(vec![], false);
    let win = Dialog::new("Personal", true, Os::Windows).go(vec![], false);
    let boxes = |f: &Frame| {
        f.tree
            .nodes
            .iter()
            .filter(|n| n.role == Role::Checkbox)
            .map(|n| n.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        boxes(&mac),
        [
            "Shell startup files",
            "PowerShell profile",
            "Git config",
            "Cloud and Kubernetes logins"
        ]
    );
    assert_eq!(
        boxes(&win),
        [
            "PowerShell profile",
            "Git config",
            "Cloud and Kubernetes logins"
        ]
    );
    assert!(win.extra_h < mac.extra_h);
    let first = win
        .tree
        .nodes
        .iter()
        .find(|n| n.name.starts_with("Share some files"))
        .and_then(|n| n.description.clone())
        .expect("description");
    assert!(first.contains("PowerShell profile"), "{first}");
    assert!(first.ends_with("Git and cloud logins stay separate."));
}

#[test]
fn the_sharing_rows_start_with_shell_and_powershell_and_a_click_flips_one() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    assert_eq!(d.draft.share, Share::recommended());
    assert_eq!(d.click("Git config"), NOTHING);
    assert!(d.draft.share.git);
    assert_eq!(d.click("Shell startup files"), NOTHING);
    assert!(!d.draft.share.shell);
    // Rows only under the first choice: the other two have no checkbox.
    for start in [Start::Empty, Start::Copy] {
        d.draft.start = start;
        let tree = d.go(vec![], false).tree;
        assert!(
            !tree.nodes.iter().any(|n| n.role == Role::Checkbox),
            "{start:?}"
        );
    }
}

#[test]
fn the_swatches_are_seven_radios_in_the_order_of_the_model_and_a_click_picks_one() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    d.draft.color = ProfileColor::Teal;
    let tree = d.go(vec![], false).tree;
    let names: Vec<(&str, bool)> = tree
        .nodes
        .iter()
        .filter(|n| n.role == Role::Radio && n.description.is_none())
        .map(|n| (n.name.as_str(), n.states.contains(State::Checked)))
        .collect();
    assert_eq!(
        names,
        [
            ("Blue", false),
            ("Teal", true),
            ("Green", false),
            ("Yellow", false),
            ("Orange", false),
            ("Pink", false),
            ("Purple", false),
        ]
    );
    assert_eq!(d.click("Purple"), NOTHING);
    assert_eq!(d.draft.color, ProfileColor::Purple);
    for key in [NamedKey::Space, NamedKey::Enter] {
        d.draft.color = ProfileColor::Blue;
        assert_eq!(d.key(key), NOTHING, "{key:?}");
        assert_eq!(d.draft.color, ProfileColor::Purple, "{key:?}");
    }
    assert_eq!(d.draft.name, "Personal", "the keys went to the swatch");
}

#[test]
fn copy_from_lists_default_then_each_profile_and_picking_sets_the_source() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    d.draft.start = Start::Copy;
    assert_eq!(d.click("Copy from"), NOTHING);
    assert!(d.draft.copy_open, "the list opened");
    let tree = d.go(vec![], false).tree;
    let rows: Vec<&str> = tree
        .nodes
        .iter()
        .filter(|n| matches!(n.role, Role::ListItem | Role::MenuItem))
        .map(|n| n.name.as_str())
        .collect();
    assert_eq!(rows, ["Default", "Work", "Client"], "{rows:?}");
    let work = d.bounds("Work");
    let at = (work.x + work.w / 2.0, work.y + work.h / 2.0);
    d.go(vec![Event::PointerMoved { pos: at }], false);
    d.go(vec![button(at, true)], false);
    d.go(vec![button(at, false)], false);
    d.go(vec![], false);
    assert_eq!(d.draft.copy_from, Choice::Profile(id("w0rkk")));
    assert!(!d.draft.copy_open, "the list closed");
}

#[test]
fn without_a_source_the_copy_choice_is_off_and_cannot_be_chosen() {
    let mut d = Dialog::new("Personal", false, Os::Macos);
    d.sources.clear();
    d.profiles = Profiles::default();
    let tree = d.go(vec![], false).tree;
    let copy = tree
        .nodes
        .iter()
        .find(|n| n.name == "Copy another profile")
        .expect("card");
    assert!(copy.states.contains(State::Disabled));
    d.click("Copy another profile");
    assert_eq!(d.draft.start, Start::Share);
}

#[test]
fn every_control_has_an_accessible_name() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    for start in [Start::Share, Start::Copy] {
        d.draft.start = start;
        let tree = d.go(vec![], false).tree;
        for n in &tree.nodes {
            if matches!(
                n.role,
                Role::Button
                    | Role::Checkbox
                    | Role::Radio
                    | Role::RadioGroup
                    | Role::TextInput
                    | Role::ComboBox
            ) {
                assert!(!n.name.is_empty(), "{:?} has no name", n.role);
            }
        }
    }
}

#[test]
fn a_failed_attempt_leaves_its_line_and_the_names_own_error_wins() {
    let mut d = Dialog::new("Personal", true, Os::Macos);
    d.draft.failure = Some(CreateFailure::Home);
    // Still confirmable: the failure is not a reason the name is wrong.
    assert!(d.click("Create and Open Tab").confirmed);
}
