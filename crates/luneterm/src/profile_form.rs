//! The New Profile dialog (plan "profiles", step 9, mockup v5 artboard 4): drawn on the toolkit's
//! form-width dialog, edits a [`Draft`] in place and answers like every modal ([`ModalOut`]).
//!
//! Top: the name's field on the left, the seven colours on the right with the mark the tabs will
//! show. Under them the name's error line, then "Start the new home" as three cards (an app-drawn
//! radio group: a toolkit radio's description is one elided line, and the first card's sentence
//! must show whole). Under the cards one area whose height does not depend on the choice, so the
//! card never resizes and the clicked radio never moves under the pointer: the sharing rows
//! (first choice), the "Copy from" list (third) or nothing (second). Last, the note with the home
//! folder.
//!
//! The dialog does no file work: the app reads the [`Draft`] when it is confirmed
//! ([`crate::profiles::create`]).

use std::time::Duration;

use lune_ui::access::{Action, Node, Role, State};
use lune_ui::color::with_alpha;
use lune_ui::input::NamedKey;
use lune_ui::paint::Rect;
use lune_ui::text::{Spec, Style};
use lune_ui::ui::{Sense, Ui};
use lune_ui::widgets::dialog::{Cancel, Dialog, DialogGlass, DialogOptions, DialogWidth};
use lune_ui::widgets::dropdown::DropdownOptions;
use lune_ui::widgets::field::FieldOptions;
use lune_ui::widgets::menu::{MARK, MARK_RADIUS};
use lune_ui::widgets::radio_group::{CIRCLE, RadioLook, RadioState};

use crate::profiles::create::{CreateFailure, Draft, Start};
use crate::profiles::{Choice, MARK_INK, NameError, ProfileColor, Profiles, ShareRow, mark_letter};
use crate::shell::{ModalOut, SWATCH, SWATCH_RING};
use crate::spawn::Os;

/// What the dialog shows besides the draft.
pub struct ProfileForm<'a> {
    pub draft: &'a mut Draft,
    /// The list, for the name's rules (the case-insensitive "taken").
    pub profiles: &'a Profiles,
    /// What "Copy from" offers, with the names shown; empty when there is nothing to copy from
    /// (the third choice is then off).
    pub sources: &'a [(Choice, String)],
    pub os: Os,
    /// The new home folder as shown (the real home as `~`).
    pub home: &'a str,
    /// Put the caret in the name's field now (once, a frame after the dialog opened).
    pub focus: bool,
}

impl std::fmt::Debug for ProfileForm<'_> {
    /// Counts only: the name being typed and the profiles' names are the user's text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileForm")
            .field("start", &self.draft.start)
            .field("sources", &self.sources.len())
            .finish_non_exhaustive()
    }
}

// -------------------------------------------------------------------------------- measures

/// The gap between the name's column and the swatches.
const COL_GAP: f32 = 24.0;
/// The gap between two swatches: the group editor's 14 less 4, so the name field gets the width.
const SWATCH_GAP: f32 = 10.0;
/// A label's line, and the field under it.
const LABEL_H: f32 = 16.0;
const FIELD_Y: f32 = 20.0;
const FIELD_H: f32 = 32.0;
/// The error line under the field.
const ERROR_Y: f32 = 56.0;
/// "Start the new home" and the first card under it.
const START_Y: f32 = 80.0;
const CARDS_Y: f32 = 98.0;
const CARD_GAP: f32 = 4.0;
const CARD_RADIUS: f32 = 8.0;
const CARD_PAD_X: f32 = 12.0;
const CARD_PAD_Y: f32 = 8.0;
/// The gap between the circle and the text, and between the title and its description.
const CIRCLE_GAP: f32 = 12.0;
const TITLE_GAP: f32 = 2.0;
/// Between the cards and the area under them, and between that and the note.
const AREA_GAP: f32 = 8.0;
/// A checkbox row's height and pitch, and the box's padding.
const ROW_H: f32 = 22.0;
const ROW_PITCH: f32 = 24.0;
const BOX_PAD_X: f32 = 12.0;
const BOX_PAD_Y: f32 = 8.0;
/// "Copy from": the list's width and its gap to the label.
const COMBO_W: f32 = 220.0;
const COMBO_GAP: f32 = 12.0;
const COMBO_H: f32 = 32.0;
/// A hint at the right of a sharing row.
const HINT_MONO_LINE: f32 = 16.0;
/// How much of a disabled swatch's colour shows.
const DISABLED_ALPHA: f32 = 0.4;

fn swatch_x(i: usize, x: f32) -> f32 {
    x + i as f32 * (SWATCH + SWATCH_GAP)
}

/// The width of the seven swatches in a row.
pub(crate) fn swatch_row_w() -> f32 {
    swatch_x(ProfileColor::ALL.len() - 1, 0.0) + SWATCH
}

/// The words under the name's field for `problem`; `None` when there is nothing to say.
pub(crate) fn name_hint(problem: Option<NameError>) -> Option<&'static str> {
    match problem? {
        NameError::Empty => None,
        NameError::TooLong => Some("profile.new.error.tooLong"),
        NameError::Control => Some("profile.new.error.control"),
        NameError::Reserved => Some("profile.new.error.reserved"),
        NameError::Taken => Some("profile.new.error.taken"),
    }
}

/// The line a failed attempt leaves under the field; `None` for a name's own failure (shown live).
fn failure_hint(failure: Option<CreateFailure>) -> Option<&'static str> {
    match failure? {
        CreateFailure::Name(_) => None,
        CreateFailure::TooMany => Some("profile.new.error.tooMany"),
        CreateFailure::DuplicateId | CreateFailure::Home => Some("profile.new.error.home"),
    }
}

fn row_key(row: ShareRow) -> (&'static str, &'static str) {
    match row {
        ShareRow::Shell => ("profile.share.shell", "profile.share.shell.files"),
        ShareRow::Powershell => ("profile.share.powershell", "profile.share.powershell.files"),
        ShareRow::Git => ("profile.share.git", "profile.share.git.files"),
        ShareRow::Cloud => ("profile.share.cloud", "profile.share.cloud.files"),
    }
}

fn color_name_key(color: ProfileColor) -> String {
    format!("profile.color.{}", color.name())
}

/// The strings of a card: its choice, title and description keys.
fn card_keys(os: Os) -> [(Start, &'static str, &'static str); 3] {
    [
        (
            Start::Share,
            "profile.new.start.share",
            if os == Os::Windows {
                "profile.new.start.shareDescWindows"
            } else {
                "profile.new.start.shareDesc"
            },
        ),
        (
            Start::Empty,
            "profile.new.start.empty",
            "profile.new.start.emptyDesc",
        ),
        (
            Start::Copy,
            "profile.new.start.copy",
            "profile.new.start.copyDesc",
        ),
    ]
}

/// Every string key the dialog asks for.
pub fn required_keys() -> Vec<String> {
    let mut keys: Vec<String> = [
        "menu.newProfile",
        "profile.default",
        "profile.new.title",
        "profile.new.nameLabel",
        "profile.new.name",
        "profile.new.colorLabel",
        "profile.new.tabsShow",
        "profile.new.startLabel",
        "profile.new.copyFrom",
        "profile.new.homeFolder",
        "profile.new.later",
        "profile.new.create",
        "profile.new.error.tooLong",
        "profile.new.error.control",
        "profile.new.error.reserved",
        "profile.new.error.taken",
        "profile.new.error.tooMany",
        "profile.new.error.home",
        "profile.new.start.shareDescWindows",
    ]
    .iter()
    .map(|k| (*k).to_owned())
    .collect();
    for os in [Os::Macos, Os::Windows] {
        for (_, title, desc) in card_keys(os) {
            keys.push(title.to_owned());
            keys.push(desc.to_owned());
        }
        for row in ShareRow::shown(os) {
            let (label, files) = row_key(*row);
            keys.push(label.to_owned());
            keys.push(files.to_owned());
        }
    }
    keys.extend(ProfileColor::ALL.into_iter().map(color_name_key));
    keys
}

/// One frame's text and sizes, measured before the card is laid out.
struct Metrics {
    /// The body's width.
    w: f32,
    /// The name field's width: what the swatch column leaves.
    name_w: f32,
    cards: Vec<CardText>,
    /// The sharing box, or the copy row: the area under the cards, as high as the taller.
    area_h: f32,
    note: Spec,
    note_h: f32,
    /// The body's height under the dialog's message: what `extra_h` is.
    extra_h: f32,
}

struct CardText {
    start: Start,
    title: String,
    desc: String,
    title_h: f32,
    desc_h: f32,
}

impl CardText {
    fn height(&self) -> f32 {
        CARD_PAD_Y + self.title_h + TITLE_GAP + self.desc_h + CARD_PAD_Y
    }
}

fn note_spec(ui: &mut Ui<'_>, home: &str, w: f32) -> Spec {
    let theme = *ui.theme();
    let plain = Style::ui(theme.font_s, theme.fg_tertiary);
    let mono = Style::mono(theme.font_s, HINT_MONO_LINE, theme.fg_tertiary);
    let (before, after) = (
        ui.tr("profile.new.homeFolder").to_owned(),
        ui.tr("profile.new.later").to_owned(),
    );
    // The full stop is the sentence's, in the UI face, not the path's: its own run.
    let (stop, rest) = after.split_at(after.find('.').map_or(0, |i| i + 1));
    Spec {
        runs: vec![
            (before, plain),
            (home.to_owned(), mono),
            (stop.to_owned(), plain),
            (rest.to_owned(), plain),
        ],
        wrap: Some(w),
    }
}

fn metrics(ui: &mut Ui<'_>, form: &ProfileForm<'_>, w: f32) -> Metrics {
    let theme = *ui.theme();
    let text_w = w - 2.0 * CARD_PAD_X - CIRCLE - CIRCLE_GAP;
    let cards: Vec<CardText> = card_keys(form.os)
        .into_iter()
        .map(|(start, title, desc)| {
            let (title, desc) = (ui.tr(title).to_owned(), ui.tr(desc).to_owned());
            let t = Spec::plain(title.clone(), Style::ui(theme.font_base, theme.fg_primary));
            let d = Spec::plain(desc.clone(), Style::ui(theme.font_s, theme.fg_tertiary))
                .wrapped(text_w);
            let (title_h, desc_h) = (ui.painter().measure(&t).1, ui.painter().measure(&d).1);
            CardText {
                start,
                title,
                desc,
                title_h,
                desc_h,
            }
        })
        .collect();
    let rows = ShareRow::shown(form.os).len() as f32;
    let share_h = 2.0 * BOX_PAD_Y + rows * ROW_PITCH - (ROW_PITCH - ROW_H);
    let area_h = share_h.max(COMBO_H);
    let note = note_spec(ui, form.home, w);
    let note_h = ui.painter().measure(&note).1;
    let cards_h: f32 =
        cards.iter().map(CardText::height).sum::<f32>() + CARD_GAP * (cards.len() as f32 - 1.0);
    let extra_h = CARDS_Y + cards_h + AREA_GAP + area_h + AREA_GAP + note_h;
    Metrics {
        w,
        name_w: w - COL_GAP - swatch_row_w(),
        cards,
        area_h,
        note,
        note_h,
        extra_h,
    }
}

/// The body height `extra_h` the dialog is made with, for the tests: the same whatever the choice.
pub fn extra_h(ui: &mut Ui<'_>, form: &ProfileForm<'_>, body_w: f32) -> f32 {
    metrics(ui, form, body_w).extra_h
}

// ------------------------------------------------------------------------------------ drawing

/// The width a form dialog's body has: the card's 600 less its padding.
const BODY_W: f32 = 552.0;

/// Draws the dialog and answers it; the second value is where the field edits, for the IME.
pub fn draw(
    ui: &mut Ui<'_>,
    form: ProfileForm<'_>,
    options: &DialogOptions,
    glass: &DialogGlass,
) -> (ModalOut, Option<Rect>) {
    let m = metrics(ui, &form, BODY_W);
    let (title, confirm) = (
        ui.tr("profile.new.title").to_owned(),
        ui.tr("profile.new.create").to_owned(),
    );
    let dialog = Dialog {
        title: &title,
        message: "",
        extra_h: m.extra_h,
        confirm: &confirm,
        cancel: Cancel::Default,
    };
    let ProfileForm {
        draft,
        profiles,
        sources,
        os,
        home: _,
        focus,
    } = form;
    // The button is drawn from the name as the frame began.
    let was_ok = profiles.valid_name(&draft.name, None).is_ok();
    let options = DialogOptions {
        width: DialogWidth::Form,
        confirm_enabled: was_ok,
        ..*options
    };
    let mut submitted = false;
    let mut ime = None;
    let r = ui.dialog_with("profile-new", &dialog, &options, glass, |ui, x, y, _w| {
        ime = body(
            ui,
            &m,
            draft,
            profiles,
            sources,
            os,
            (x, y),
            focus,
            &mut submitted,
        );
    });
    let ok = profiles.valid_name(&draft.name, None).is_ok();
    if ok != was_ok {
        let now = ui.time();
        ui.request_repaint_at(now + Duration::from_millis(1));
    }
    (
        ModalOut {
            // Judged on the name as it is after this frame's typing.
            confirmed: ok && (r.confirmed || submitted),
            cancelled: r.cancelled && !submitted,
        },
        ime,
    )
}

#[allow(clippy::too_many_arguments)]
fn body(
    ui: &mut Ui<'_>,
    m: &Metrics,
    draft: &mut Draft,
    profiles: &Profiles,
    sources: &[(Choice, String)],
    os: Os,
    (x, y): (f32, f32),
    focus: bool,
    submitted: &mut bool,
) -> Option<Rect> {
    let theme = *ui.theme();
    let right = x + m.name_w + COL_GAP;
    // The column labels.
    label(ui, "profile.new.nameLabel", (x, y));
    label(ui, "profile.new.colorLabel", (right, y));
    // The name's field.
    let field = Rect::new(x, y + FIELD_Y, m.name_w, FIELD_H);
    let id = ui.id("profile-name");
    if focus {
        ui.request_focus(id);
    }
    let name = ui.tr("profile.new.name").to_owned();
    let opts = FieldOptions {
        placeholder: &name,
        label: Some(&name),
        // No `max_chars`: it would cut a long paste without a word; the error line says it.
        ..FieldOptions::default()
    };
    let out = ui.text_field_with("profile-name", field, &mut draft.name, &opts);
    *submitted = out.submitted;
    // The colours, and the mark the tabs will show.
    swatches(
        ui,
        "profile",
        right,
        y + FIELD_Y + (FIELD_H - SWATCH) / 2.0,
        &mut draft.color,
    );
    preview(ui, x + m.w, y, &draft.name, draft.color);
    // The line under the field: the name's problem as typed now, else what the last try left.
    let problem = profiles.valid_name(&draft.name, None).err();
    if let Some(key) = name_hint(problem).or_else(|| failure_hint(draft.failure)) {
        let spec = Spec::plain(
            ui.tr(key).to_owned(),
            Style::ui(theme.font_s, theme.status_error),
        );
        ui.painter().text(&spec, x, y + ERROR_Y);
    }
    // "Start the new home": the cards.
    label(ui, "profile.new.startLabel", (x, y + START_Y));
    let after_cards = cards(ui, m, draft, !sources.is_empty(), (x, y + CARDS_Y));
    // The area under them.
    let area = Rect::new(x, after_cards + AREA_GAP, m.w, m.area_h);
    match draft.start {
        Start::Share => share_box(ui, draft, os, area),
        Start::Copy => copy_row(ui, draft, sources, area),
        Start::Empty => {}
    }
    // The note.
    ui.painter().text(&m.note, x, area.bottom() + AREA_GAP);
    let _ = m.note_h;
    out.ime_area
}

/// A small label, as the group editor's.
fn label(ui: &mut Ui<'_>, key: &str, (x, y): (f32, f32)) {
    let theme = *ui.theme();
    let style = Style::ui(theme.font_s, theme.fg_tertiary).medium();
    let spec = Spec::plain(ui.tr(key).to_owned(), style);
    ui.painter().text(&spec, x, y);
}

/// The preview mark, right-aligned to `right` on the label line of the colours, with "Tabs will
/// show" before it.
fn preview(ui: &mut Ui<'_>, right: f32, y: f32, name: &str, color: ProfileColor) {
    let theme = *ui.theme();
    let mark = Rect::new(right - MARK, y + (LABEL_H - MARK) / 2.0, MARK, MARK);
    let [r, g, b] = color.rgb();
    let text = Spec::plain(
        ui.tr("profile.new.tabsShow").to_owned(),
        Style::ui(theme.font_s, theme.fg_tertiary),
    );
    let w = ui.painter().measure(&text).0;
    let line = ui.painter().measure(&text).1;
    ui.painter()
        .text(&text, mark.x - 8.0 - w, y + (LABEL_H - line) / 2.0);
    ui.painter().fill(mark, MARK_RADIUS, [r, g, b, 0xFF]);
    if let Some(letter) = mark_letter(name) {
        let ink = [MARK_INK[0], MARK_INK[1], MARK_INK[2], 0xFF];
        let spec = Spec::plain(letter.to_string(), Style::ui(10.0, ink).medium());
        ui.painter().text_centered(&spec, mark);
    }
}

/// The seven colours in a row from `(x, y)`: filled circles, the chosen one ringed, as the group
/// editor's. A press, Space or Enter on one chooses it; disabled they are faded and do nothing.
/// `key` keeps the ids of two rows apart (the dialog can lie over the Profiles page, which has
/// one too).
pub(crate) fn swatches(
    ui: &mut Ui<'_>,
    key: &'static str,
    x: f32,
    y: f32,
    chosen: &mut ProfileColor,
) {
    let theme = *ui.theme();
    let group = ui.id((key, "colors"));
    let row = Rect::new(x, y, swatch_row_w(), SWATCH);
    let name = ui.tr("profile.new.colorLabel").to_owned();
    let node = Node::new(group, Role::RadioGroup, &name, row);
    ui.node_container(node, |ui| {
        let before = *chosen;
        let at: Vec<_> = ProfileColor::ALL
            .into_iter()
            .enumerate()
            .map(|(i, color)| {
                let rect = Rect::new(swatch_x(i, x), y, SWATCH, SWATCH);
                let id = ui.id((key, "color", i));
                let r = ui.interact(id, rect, Sense::CLICK_FOCUS);
                // Both keys are taken whichever came: Enter must not also confirm the dialog.
                let space = ui.consume_key(id, NamedKey::Space);
                let enter = ui.consume_key(id, NamedKey::Enter);
                if r.clicked || space || enter {
                    *chosen = color;
                }
                (color, rect, id, r)
            })
            .collect();
        if *chosen != before {
            ui.request_repaint_at(ui.time() + Duration::from_millis(1));
        }
        for (color, rect, id, r) in at {
            let outer = rect.inset(-SWATCH_RING, -SWATCH_RING);
            let [red, green, blue] = color.rgb();
            let fill = [red, green, blue, 0xFF];
            let fill = if r.enabled {
                fill
            } else {
                with_alpha(fill, DISABLED_ALPHA)
            };
            let p = ui.painter();
            p.fill(rect, SWATCH / 2.0, fill);
            if *chosen == color {
                p.ring(outer, outer.w / 2.0, 2.0, fill, true);
            } else if r.hovered {
                p.ring(outer, outer.w / 2.0, 1.0, theme.fg_tertiary, true);
            }
            if r.focus_visible {
                let focus = outer.inset(-2.0, -2.0);
                p.ring(focus, focus.w / 2.0, 1.5, theme.accent, true);
            }
            let name = ui.tr(&color_name_key(color)).to_owned();
            let mut node = Node::new(id, Role::Radio, &name, rect);
            if *chosen == color {
                node.states.insert(State::Checked);
            }
            if r.enabled {
                node.states.insert(State::Focusable);
                node.actions.insert(Action::Default);
            } else {
                node.states.insert(State::Disabled);
            }
            ui.node(node);
        }
    });
}

/// The three cards from `(x, y)`; returns the bottom of the last. `copy_ok` is whether there is
/// anything to copy from (else the third is off).
fn cards(
    ui: &mut Ui<'_>,
    m: &Metrics,
    draft: &mut Draft,
    copy_ok: bool,
    (x, y): (f32, f32),
) -> f32 {
    let theme = *ui.theme();
    let total: f32 =
        m.cards.iter().map(CardText::height).sum::<f32>() + CARD_GAP * (m.cards.len() as f32 - 1.0);
    let group = ui.id("profile-start");
    let name = ui.tr("profile.new.startLabel").to_owned();
    let node = Node::new(group, Role::RadioGroup, &name, Rect::new(x, y, m.w, total));
    ui.node_container(node, |ui| {
        let mut top = y;
        let mut rects = Vec::new();
        for c in &m.cards {
            let h = c.height();
            let rect = Rect::new(x, top, m.w, h);
            top += h + CARD_GAP;
            let enabled = c.start != Start::Copy || copy_ok;
            let id = ui.id(("profile-start", c.start as u8));
            let r = ui.with_enabled(enabled, |ui| ui.interact(id, rect, Sense::CLICK_FOCUS));
            let (space, enter) = if enabled {
                (
                    ui.consume_key(id, NamedKey::Space),
                    ui.consume_key(id, NamedKey::Enter),
                )
            } else {
                (false, false)
            };
            if enabled && (r.clicked || space || enter) && draft.start != c.start {
                draft.start = c.start;
                ui.request_repaint_at(ui.time() + Duration::from_millis(1));
            }
            rects.push((c, rect, id, r, enabled));
        }
        for (c, rect, id, r, enabled) in rects {
            let chosen = draft.start == c.start;
            let k = if enabled { 1.0 } else { 0.4 };
            let (fill, border) = if chosen {
                (
                    with_alpha(theme.accent, 0.08),
                    with_alpha(theme.accent, 0.55),
                )
            } else if r.hovered && enabled {
                ([0xFF, 0xFF, 0xFF, 0x08], [0xFF, 0xFF, 0xFF, 0x1A])
            } else {
                ([0xFF, 0xFF, 0xFF, 0x00], [0xFF, 0xFF, 0xFF, 0x1A])
            };
            let p = ui.painter();
            if fill[3] > 0 {
                p.fill(rect, CARD_RADIUS, fill);
            }
            p.ring(rect, CARD_RADIUS, 1.0, with_alpha(border, k), false);
            // The toolkit radio's circle and dot.
            let look = RadioLook::of(
                &theme,
                RadioState {
                    selected: chosen,
                    hovered: false,
                    focus_visible: r.focus_visible,
                },
            );
            let circle = Rect::new(
                rect.x + CARD_PAD_X,
                rect.y + CARD_PAD_Y + (c.title_h - CIRCLE) / 2.0,
                CIRCLE,
                CIRCLE,
            );
            if look.fill[3] > 0 {
                p.fill(circle, CIRCLE / 2.0, with_alpha(look.fill, k));
            }
            if look.ring[3] > 0 {
                p.ring(circle, CIRCLE / 2.0, 1.0, with_alpha(look.ring, k), false);
            }
            if look.dot[3] > 0 {
                let dot = circle.inset(5.0, 5.0);
                p.fill(dot, dot.w / 2.0, look.dot);
            }
            if r.focus_visible {
                let ring = circle.inset(-3.0, -3.0);
                p.ring(ring, ring.w / 2.0, 1.5, theme.accent, true);
            }
            let tx = circle.right() + CIRCLE_GAP;
            let title = Spec::plain(
                c.title.clone(),
                Style::ui(theme.font_base, with_alpha(theme.fg_primary, k)),
            );
            p.text(&title, tx, rect.y + CARD_PAD_Y);
            let desc = Spec::plain(
                c.desc.clone(),
                Style::ui(theme.font_s, with_alpha(theme.fg_tertiary, k)),
            )
            .wrapped(rect.right() - CARD_PAD_X - tx);
            p.text(&desc, tx, rect.y + CARD_PAD_Y + c.title_h + TITLE_GAP);
            let mut node = Node::new(id, Role::Radio, &c.title, rect);
            node.description = Some(c.desc.clone());
            if chosen {
                node.states.insert(State::Checked);
            }
            if enabled {
                node.states.insert(State::Focusable);
                node.actions.insert(Action::Default);
            } else {
                node.states.insert(State::Disabled);
            }
            ui.node(node);
        }
    });
    y + total
}

/// The sharing rows in a box: a checkbox each, its files at the right in the mono face.
fn share_box(ui: &mut Ui<'_>, draft: &mut Draft, os: Os, area: Rect) {
    let theme = *ui.theme();
    let rows = ShareRow::shown(os);
    let h = 2.0 * BOX_PAD_Y + rows.len() as f32 * ROW_PITCH - (ROW_PITCH - ROW_H);
    let boxed = Rect::new(area.x, area.y, area.w, h);
    ui.painter()
        .ring(boxed, CARD_RADIUS, 1.0, [0xFF, 0xFF, 0xFF, 0x1A], false);
    for (i, row) in rows.iter().enumerate() {
        let (label_key, files_key) = row_key(*row);
        let label = ui.tr(label_key).to_owned();
        let files = ui.tr(files_key).to_owned();
        let top = boxed.y + BOX_PAD_Y + i as f32 * ROW_PITCH;
        let hint = Spec::plain(
            files,
            Style::mono(theme.font_s, HINT_MONO_LINE, theme.fg_tertiary),
        );
        let hw = ui.painter().measure(&hint).0;
        let mut on = draft.share.get(*row);
        let rect = Rect::new(
            boxed.x + BOX_PAD_X,
            top,
            boxed.w - 2.0 * BOX_PAD_X - hw - COMBO_GAP,
            ROW_H,
        );
        let r = ui.checkbox(("profile-share", i), rect, &mut on, &label);
        if r.changed {
            draft.share.set(*row, on);
        }
        ui.painter().text(
            &hint,
            boxed.right() - BOX_PAD_X - hw,
            top + (ROW_H - HINT_MONO_LINE) / 2.0,
        );
    }
}

/// "Copy from" and its list, in a row.
fn copy_row(ui: &mut Ui<'_>, draft: &mut Draft, sources: &[(Choice, String)], area: Rect) {
    let theme = *ui.theme();
    let name = ui.tr("profile.new.copyFrom").to_owned();
    let spec = Spec::plain(
        name.clone(),
        Style::ui(theme.font_s, theme.fg_tertiary).medium(),
    );
    let (lw, lh) = ui.painter().measure(&spec);
    ui.painter()
        .text(&spec, area.x, area.y + (COMBO_H - lh) / 2.0);
    let combo = Rect::new(area.x + lw + COMBO_GAP, area.y, COMBO_W, COMBO_H);
    let selected = sources
        .iter()
        .position(|(c, _)| *c == draft.copy_from)
        .unwrap_or(0);
    let shown = sources.get(selected).map_or("", |(_, n)| n.as_str());
    let mut open = draft.copy_open;
    let resp = ui.combo("profile-copy", combo, shown, &mut open, &name);
    if resp.clicked && !resp.changed {
        open = false;
    }
    if open {
        let list: Vec<(&str, bool)> = sources.iter().map(|(_, n)| (n.as_str(), true)).collect();
        let d = ui.dropdown_with(
            "profile-copy-list",
            resp.rect,
            resp.id,
            &list,
            selected,
            &DropdownOptions { max_rows: Some(6) },
        );
        if let Some(i) = d.picked
            && let Some((choice, _)) = sources.get(i)
        {
            draft.copy_from = choice.clone();
        }
        if d.picked.is_some() || d.dismissed {
            open = false;
        }
    }
    draft.copy_open = open;
}

#[cfg(test)]
mod tests;
