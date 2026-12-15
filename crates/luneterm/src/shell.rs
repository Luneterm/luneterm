//! The window shell (plan M9 D15): the glass layers, the title band, the terminal's slot and the
//! scrollbar thumb, plus the borderless-window chrome Windows needs. Everything is drawn through
//! the toolkit's `Ui`, one function for the window and for frame dumps.
//!
//! Layout, logical px, of the top bar view: a 34 px title band, then the card inset 10 px from
//! the left, right and bottom. The 32 px tab strip heads the card (the toolkit draws it and the
//! outline around the card); the terminal's body sits under it, inset 10 px inside the card. In
//! the side pane view ([`crate::pane`]) the pane takes the left column, and the band and the card
//! the rest: the band holds the title, centred on the card, and the card has no strip, so its
//! outline and the running-command cue on it ([`card_cue`]) are drawn here. The close-confirm and
//! rename dialogs are drawn here too, on the modal layer.

use std::time::Duration;

use lune_termview::{CellMetrics, GridLayout};
use lune_ui::access::{Action, Node, Role, State};
use lune_ui::chrome::CARD_RADIUS;
use lune_ui::color::{Rgba, premul, with_alpha};
use lune_ui::icon;
use lune_ui::input::{CursorIcon, Event, NamedKey, PointerButton, WindowCommand};
use lune_ui::layout::Axis;
use lune_ui::motion::MotionTier;
use lune_ui::paint::Rect;
use lune_ui::scene::LayerId;
use lune_ui::text::{Spec, Style};
use lune_ui::ui::{Dismissal, Sense, Ui};
use lune_ui::widgets::button::{IconButton, IconButtonExtras};
use lune_ui::widgets::caption::{CaptionButton, CaptionOptions};
use lune_ui::widgets::dialog::{Cancel, Dialog, DialogGlass, DialogOptions};
use lune_ui::widgets::field::FieldOptions;
use lune_ui::widgets::menu::MenuMark;
use lune_ui::widgets::message_list::{self, HEADER_HEIGHT, MessageListOptions, MessageRow};
use lune_ui::widgets::popover::{PlaceAlign, PopoverOptions, Side};
use lune_ui::widgets::scrollbar::{self, ThumbGeometry, thumb_geometry};
use lune_ui::widgets::tab_strip::{
    self, BusyCue, Tab as StripItem, TabEvent, TabKey, TabStripExtras, TabStripOptions,
};
use lune_ui::widgets::toast::{
    ToastAction, ToastExtras, ToastKind, ToastResponse, ToastSpec, ToastStackOptions, Toasts,
};
use lune_ui::widgets::tone::Tone;
use lune_ui::window::{EDGE_BORDER, ResizeEdge, edge_at};

use crate::groups::{self, GroupColor, NameProblem};
use crate::menus;
use crate::notices::{self, Age, Inbox, NoticeKind};
use crate::pane::{self, PaneEdge, PaneEvent, PaneList, PaneRects};
use crate::profile_form::{self, ProfileForm};
use crate::profiles::{Profile, mark_letter};
use crate::settings::Theme as LookTheme;

/// The title band's height.
pub const TITLE_BAND: f32 = 34.0;
/// The gap between the window and the card (left, right and bottom).
pub const CARD_MARGIN: f32 = 10.0;
/// The gap between the card and the terminal body.
pub const BODY_PAD: f32 = 10.0;
/// The title's line box stands this far under the band's top, which optically centres it.
const TITLE_DROP: f32 = 2.0;
/// The pane view's title keeps this far inside the card's edges.
const TITLE_CARD_INSET: f32 = 12.0;
/// How far from the window's right the title keeps clear of the drawn caption buttons: three
/// 46 px buttons and a margin.
const CAPTION_CLEAR: f32 = 3.0 * 46.0 + 8.0;
/// The scrollbar thumb's opacity (accent colour).
pub const THUMB_ALPHA: f32 = 0.55;
/// The slot of the active tab's terminal in the frame's custom-draw list; grids fading out in a
/// tab-switch crossfade are the slots after it.
pub const TERM_SLOT: usize = 0;
/// The strip's height: the toolkit's.
pub const STRIP_HEIGHT: f32 = tab_strip::HEIGHT;
/// The strip stops this far short of the card's right edge: the room of the `⋯` button.
pub const STRIP_RESERVE: f32 = 40.0;
/// The `⋯` button: 24 px square, 32 px from the card's right edge and 4 px under its top.
pub const OVERFLOW_SIZE: f32 = 24.0;
/// The gap between the inbox button and the `⋯` button on its right.
pub const INBOX_GAP: f32 = 4.0;
/// The inbox list's width.
pub const INBOX_WIDTH: f32 = 360.0;
/// The most height of the inbox list (header included); the body's height caps it too.
pub const INBOX_MAX_HEIGHT: f32 = 480.0;
/// The inbox button's glyph (the bell, as on a notification toast).
pub const INBOX_GLYPH: &str = "\u{eaa2}";
/// How long the bell rings when something new arrives (D19).
pub const RING_LEN: Duration = Duration::from_millis(1000);
/// A ring starts only if the last one began this long ago or more: a program that rings in a
/// loop makes at most `RING_LEN` of frames per `RING_GAP`.
pub const RING_GAP: Duration = Duration::from_millis(3000);
/// The swing's first peak, degrees (clockwise positive); the swing shrinks to still over `RING_LEN`.
const RING_PEAK_DEGREES: f32 = 14.0;
/// Swings (full back-and-forth cycles) in one ring.
const RING_SWINGS: f32 = 3.0;
/// Half the bell glyph's size: the swing turns about the bell's top, this far above its centre.
const RING_PIVOT: f32 = 8.0;
/// The header's darker band, punched out by the tab outline (luneui-rs D131: the gallery's value;
/// the header layer is a material of the app's preset, so the app passes it). Lunegit's look; the
/// near-black look passes its own (`render::header_tint`).
pub const HEADER_TINT: [u8; 4] = [0x00, 0x00, 0x00, 0x24];
/// The header's wash under the near-black look: a 6% white wash (luneui-rs's own `near_black::HEADER_TINT`
/// is 4% and leaves the header 6 levels or less from the title band over a dark backdrop, 3 at
/// `#30`, and the two cross over a mid one; the tint is the app's, D131). Director, step 13 round 1:
/// band against header 12 / 8 / 3 over `#10` / `#30` / `#60`, header against card about 14.
pub const NEAR_BLACK_HEADER_TINT: [u8; 4] = [0xFF, 0xFF, 0xFF, 0x10];

/// What differs per OS in the chrome: whether the app draws the caption buttons (a borderless
/// window) and how far the centred title keeps clear of the native or drawn buttons.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
    /// The window has no native frame: draw caption buttons, drag by the band, resize by the edges.
    pub drawn_caption: bool,
    /// The title is clipped this far from both sides of the window.
    pub title_inset: f32,
    /// A double press on the band is the app's to answer (the OS never sees it): maximize on a
    /// borderless window, the System Settings choice on macOS ([`crate::double_click`]).
    pub band_double_click: bool,
    /// The OS draws its window buttons over the band's left end (macOS): the app's own title-area
    /// buttons keep clear of them and share their centre line.
    pub native_lights: bool,
}

/// Windows: a borderless window with drawn caption buttons.
pub const WINDOWS_CHROME: Chrome = Chrome {
    drawn_caption: true,
    title_inset: CAPTION_CLEAR,
    band_double_click: true,
    native_lights: false,
};

/// macOS keeps its traffic lights (the band is drawn under them).
pub const MACOS_CHROME: Chrome = Chrome {
    drawn_caption: false,
    title_inset: 90.0,
    band_double_click: true,
    native_lights: true,
};

/// Linux keeps the native decorations.
pub const LINUX_CHROME: Chrome = Chrome {
    drawn_caption: false,
    title_inset: 90.0,
    band_double_click: false,
    native_lights: false,
};

/// The chrome of this OS.
#[cfg(target_os = "windows")]
pub const HOST: Chrome = WINDOWS_CHROME;
/// The chrome of this OS.
#[cfg(target_os = "macos")]
pub const HOST: Chrome = MACOS_CHROME;
/// The chrome of this OS.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const HOST: Chrome = LINUX_CHROME;

/// Whether this OS gets an OS glass material at all (Linux has none: an opaque theme instead).
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub const HOST_GLASS: bool = true;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const HOST_GLASS: bool = false;

/// Which of the two views a frame draws (D20): the top bar (today's band and tab strip) or the
/// side pane.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum View {
    #[default]
    Bar,
    /// The pane is `width` logical px wide. With `drawn_caption` the app draws the caption
    /// buttons, over the title band's right end: the title keeps clear of them.
    Pane { width: f32, drawn_caption: bool },
}

/// The rects of a window of a given size, logical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub window: Rect,
    /// The title band. In the pane view it is over the terminal column, right of the pane. A
    /// press there drags the window.
    pub band: Rect,
    /// The pane view's title: the rect it is centred in and clipped to, its middle the card's
    /// (D27'). `None` in the bar view, which centres its title on the window.
    pub title: Option<Rect>,
    pub card: Rect,
    /// The tab strip, at the card's top (its right end stays free, see [`STRIP_RESERVE`]); empty
    /// in the pane view.
    pub strip: Rect,
    /// The `⋯` button: in the strip's reserved right end, or in the pane's caption.
    pub overflow: Rect,
    /// The inbox button; drawn only while the inbox has entries. It is left of `⋯`
    /// ([`INBOX_GAP`] between them), in the pane view in the caption; in the bar view the strip is
    /// narrower by its width plus the gap.
    pub inbox: Rect,
    pub body: Rect,
    /// The side pane's rects; `None` in the bar view.
    pub pane: Option<PaneRects>,
}

impl Layout {
    /// The bar view's layout of the window `window` (its origin is the window's) with no inbox
    /// button.
    pub fn new(window: Rect) -> Layout {
        Layout::with_inbox(window, false)
    }

    /// The layout of `window` in `view`; `inbox_shown` is whether the inbox button is drawn and
    /// `new_tab_arrow` whether the pane's New Tab button has its picker arrow (a profile exists):
    /// the arrow moves the pane's `⋯` and bell left. The bar view ignores `new_tab_arrow`.
    pub fn for_view(window: Rect, inbox_shown: bool, new_tab_arrow: bool, view: View) -> Layout {
        match view {
            View::Bar => Layout::with_inbox(window, inbox_shown),
            View::Pane {
                width,
                drawn_caption,
            } => Layout::with_pane(window, width, drawn_caption, new_tab_arrow),
        }
    }

    /// The pane view's layout (D26', D27'): the pane at the left over the window's whole height;
    /// from its right edge the title band, the card under it, no strip.
    fn with_pane(window: Rect, width: f32, drawn_caption: bool, new_tab_arrow: bool) -> Layout {
        let pane = PaneRects::new(window, width, new_tab_arrow);
        let left = pane.rect.right();
        let card = Rect::new(
            left,
            window.y + TITLE_BAND,
            (window.right() - left - CARD_MARGIN).max(0.0),
            (window.h - TITLE_BAND - CARD_MARGIN).max(0.0),
        );
        // The title's room reaches the same distance either side of the card's middle.
        let middle = card.x + card.w / 2.0;
        let mut half = card.w / 2.0 - TITLE_CARD_INSET;
        if drawn_caption {
            half = half.min(window.right() - CAPTION_CLEAR - middle);
        }
        let half = half.max(0.0);
        let title = Rect::new(
            middle - half,
            window.y,
            2.0 * half,
            TITLE_BAND.min(window.h),
        );
        let body = Rect::new(
            card.x + BODY_PAD,
            card.y + BODY_PAD,
            (card.w - 2.0 * BODY_PAD).max(0.0),
            (card.h - 2.0 * BODY_PAD).max(0.0),
        );
        Layout {
            window,
            band: Rect::new(
                left,
                window.y,
                (window.right() - left).max(0.0),
                TITLE_BAND.min(window.h),
            ),
            title: Some(title),
            card,
            strip: Rect::new(card.x, card.y, 0.0, 0.0),
            overflow: pane.menu,
            inbox: pane.bell,
            body,
            pane: Some(pane),
        }
    }

    /// The bar view's layout with the inbox button shown or not. Only the strip changes: the
    /// button sits in the strip's right end and the body is the same, so the terminal never
    /// resizes for it.
    pub fn with_inbox(window: Rect, inbox_shown: bool) -> Layout {
        let card = Rect::new(
            window.x + CARD_MARGIN,
            window.y + TITLE_BAND,
            (window.w - 2.0 * CARD_MARGIN).max(0.0),
            (window.h - TITLE_BAND - CARD_MARGIN).max(0.0),
        );
        let strip = Rect::new(
            card.x,
            card.y,
            (card.w
                - STRIP_RESERVE
                - if inbox_shown {
                    OVERFLOW_SIZE + INBOX_GAP
                } else {
                    0.0
                })
            .max(0.0),
            STRIP_HEIGHT.min(card.h),
        );
        let overflow = Rect::new(
            card.right() - 32.0,
            card.y + 4.0,
            OVERFLOW_SIZE,
            OVERFLOW_SIZE,
        );
        let body = Rect::new(
            card.x + BODY_PAD,
            card.y + STRIP_HEIGHT + BODY_PAD,
            (card.w - 2.0 * BODY_PAD).max(0.0),
            (card.h - STRIP_HEIGHT - 2.0 * BODY_PAD).max(0.0),
        );
        Layout {
            window,
            band: Rect::new(window.x, window.y, window.w, TITLE_BAND.min(window.h)),
            title: None,
            card,
            strip,
            overflow,
            inbox: Rect::new(
                overflow.x - INBOX_GAP - OVERFLOW_SIZE,
                overflow.y,
                OVERFLOW_SIZE,
                OVERFLOW_SIZE,
            ),
            body,
            pane: None,
        }
    }
}

/// Where the cell grid sits in the body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridPlacement {
    /// The grid's top-left, logical px, snapped to a whole device pixel.
    pub origin: (f32, f32),
    pub cols: usize,
    pub rows: usize,
}

/// The grid that fits `body` for cells of `metrics` (its `scale` is the display's), anchored at the
/// body's top-left on a device pixel.
pub fn place_grid(body: Rect, metrics: CellMetrics) -> GridPlacement {
    let layout = GridLayout::new((body.x, body.y), metrics);
    let scale = if metrics.scale.is_finite() && metrics.scale > 0.0 {
        metrics.scale
    } else {
        1.0
    };
    let (cols, rows) = layout.grid_size(body.w, body.h);
    GridPlacement {
        origin: (
            layout.origin_px.0 as f32 / scale,
            layout.origin_px.1 as f32 / scale,
        ),
        cols,
        rows,
    }
}

/// The scroll state the thumb shows, in lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollView {
    pub viewport_top: usize,
    pub base_y: usize,
    pub total_lines: usize,
}

/// The scrollbar of the body: `None` while there is no scrollback (`base_y == 0`) or the numbers
/// do not make a bar. `cell_h` is one line in logical px.
pub fn scroll_geometry(body: Rect, cell_h: f32, scroll: ScrollView) -> Option<ThumbGeometry> {
    if scroll.base_y == 0 {
        return None;
    }
    let line = f64::from(cell_h);
    thumb_geometry(
        Axis::Vertical,
        body,
        scroll.viewport_top as f64 * line,
        scroll.total_lines as f64 * line,
        false,
    )
}

/// The thumb's rect in the body, see [`scroll_geometry`].
pub fn scroll_thumb(body: Rect, cell_h: f32, scroll: ScrollView) -> Option<Rect> {
    scroll_geometry(body, cell_h, scroll).map(|g| g.thumb)
}

/// The scroll state the thumb is shown for. With `auto_hide` on, the thumb is hidden while the
/// view is at the bottom (`viewport_top >= base_y`), unless a thumb drag is in progress; with it
/// off, `scroll` is returned unchanged. A hidden thumb is neither drawn nor hit-tested.
pub fn shown_scroll(
    scroll: Option<ScrollView>,
    auto_hide: bool,
    dragging: bool,
) -> Option<ScrollView> {
    scroll.filter(|s| !auto_hide || dragging || s.viewport_top < s.base_y)
}

/// How far outside the 6 px thumb a press still grabs it (the track is 9 px wide).
const THUMB_GRAB: f32 = 3.0;

/// Whether a press at `pos` (logical px) grabs the thumb.
pub fn thumb_hit(body: Rect, cell_h: f32, scroll: ScrollView, pos: (f32, f32)) -> bool {
    scroll_thumb(body, cell_h, scroll).is_some_and(|t| t.inset(-THUMB_GRAB, 0.0).contains(pos))
}

/// A drag of the scrollbar thumb: pointer movement becomes whole lines to scroll, the rest of a
/// line carried to the next move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThumbDrag {
    last_y: f32,
    rest: f64,
}

impl ThumbDrag {
    /// A drag that started with the pointer at `y` (logical px).
    pub fn start(y: f32) -> ThumbDrag {
        ThumbDrag {
            last_y: y,
            rest: 0.0,
        }
    }

    /// The pointer is now at `y`. Returns the lines to scroll, positive toward newer output, using
    /// the thumb's current geometry (a bar that vanished gives 0).
    pub fn moved(&mut self, y: f32, body: Rect, cell_h: f32, scroll: ScrollView) -> i64 {
        let dy = f64::from(y - self.last_y);
        self.last_y = y;
        let line = f64::from(cell_h);
        let Some(g) = scroll_geometry(body, cell_h, scroll) else {
            return 0;
        };
        if !(line.is_finite() && line > 0.0 && dy.is_finite()) {
            return 0;
        }
        let lines = self.rest + g.offset_delta(dy) / line;
        let whole = lines.trunc();
        self.rest = lines - whole;
        // The offset range is finite, so this is far inside i64.
        whole as i64
    }
}

/// One tab of the strip: the app's id and what the strip shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripTab<'a> {
    pub id: u64,
    pub title: &'a str,
    /// An OSC 9;4 report is active in this tab: its title shines in the tone.
    pub progress: Option<Tone>,
    /// The tab has an unread notice and is not the active one: luneui draws its attention cue (a
    /// dot before the title, a bright title). Independent of `progress`: a tab may have both.
    pub attention: bool,
    /// The profile the tab runs in: the strip draws its mark before the title (after the dot);
    /// `None` for a Default tab, which has no mark.
    pub profile: Option<BandProfile<'a>>,
}

/// The arrow beside a New Tab button (the strip's `+`, the pane caption's New Tab) that opens the
/// New Tab picker. There is one only while a profile exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewTabArrow<'a> {
    /// The arrow's accessible name.
    pub name: &'a str,
    /// The picker it opened is open: the arrow rests on its hover fill.
    pub open: bool,
}

/// The title of the question before a running session is closed (Lunegit's copy).
pub const CLOSE_SESSION_TITLE: &str = "Close Terminal Session";

/// The dialog the frame shows over everything, if any. The text and the colour are the app's
/// state: the dialog edits them in place.
pub enum Modal<'a> {
    /// A close question: its title, message and confirm button ("Close", or "Delete Profile" for
    /// a profile's delete), and the "Don't ask again" box when the answer may be remembered.
    Confirm {
        title: &'a str,
        message: &'a str,
        confirm: &'a str,
        dont_ask: Option<&'a mut bool>,
    },
    /// Rename Tab: the field's text. `focus` asks to put the caret in the field (once, a frame
    /// after the dialog opened: the open focus goes to the confirm button).
    Rename { text: &'a mut String, focus: bool },
    /// New Group (`editing` false) or Edit Group: the name's field and the nine colours.
    GroupEditor {
        editing: bool,
        text: &'a mut String,
        color: &'a mut GroupColor,
        /// The names of the other open groups: the field's name may be none of them.
        taken: &'a [String],
        /// The look the colours are drawn for.
        look: LookTheme,
        focus: bool,
    },
    /// New Profile: the draft the dialog edits (step 9).
    NewProfile(ProfileForm<'a>),
}

impl std::fmt::Debug for Modal<'_> {
    /// The variant only: its texts hold tab and group names, which a program can choose.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Modal::Confirm { .. } => "Confirm",
            Modal::Rename { .. } => "Rename",
            Modal::GroupEditor { .. } => "GroupEditor",
            Modal::NewProfile(_) => "NewProfile",
        })
    }
}

/// A colour swatch of the group editor: its diameter, the gap between two, and how far the ring
/// of the chosen one reaches outside it (a 2 px gap, then the 2 px ring).
pub const SWATCH: f32 = 24.0;
pub const SWATCH_GAP: f32 = 14.0;
pub const SWATCH_RING: f32 = 4.0;
/// The width of the chosen swatch's ring.
const SWATCH_RING_WIDTH: f32 = 2.0;
/// The editor's parts, below the body's top: the hint line under the field (its room is always
/// kept), the colour label, and the top of the swatches.
const EDITOR_HINT_Y: f32 = 74.0;
const EDITOR_COLOR_LABEL_Y: f32 = 100.0;
const EDITOR_SWATCH_Y: f32 = 122.0;
/// The editor's body height: its footer gap under the swatches' rings is the rename dialog's
/// under its field.
const EDITOR_EXTRA_H: f32 = 142.0;

/// The circle of the `i`-th swatch in a row whose left end and top are `x` and `y`.
pub fn swatch_rect(i: usize, x: f32, y: f32) -> Rect {
    Rect::new(x + i as f32 * (SWATCH + SWATCH_GAP), y, SWATCH, SWATCH)
}

/// The words under the editor's field for `problem`; `None` when there is nothing to say.
fn name_hint(problem: Option<NameProblem>) -> Option<&'static str> {
    match problem? {
        NameProblem::Empty => None,
        NameProblem::Taken => Some("group.editor.taken"),
        NameProblem::TooLong => Some("group.editor.tooLong"),
        NameProblem::EdgeSpace => Some("group.editor.edgeSpace"),
        NameProblem::Control => Some("group.editor.control"),
    }
}

/// The string key of a colour's accessible name.
fn color_name_key(color: GroupColor) -> String {
    format!("group.color.{}", color.as_str())
}

/// Every string key the group dialogs ask for.
pub fn group_required_keys() -> Vec<String> {
    [
        "group.defaultName",
        "group.editor.newTitle",
        "group.editor.editTitle",
        "group.editor.message",
        "group.editor.nameLabel",
        "group.editor.name",
        "group.editor.colorLabel",
        "group.editor.create",
        "group.editor.save",
        "group.editor.taken",
        "group.editor.tooLong",
        "group.editor.edgeSpace",
        "group.editor.control",
        "group.close.title",
        "group.close.confirm",
        "group.close.message",
        "group.close.messageOne",
    ]
    .iter()
    .map(|k| (*k).to_owned())
    .chain(GroupColor::ALL.into_iter().map(color_name_key))
    .collect()
}

/// The question before the group `name` and its `tabs` tabs are closed.
pub fn close_group_message(
    strings: &lune_ui::strings::StringTable,
    name: &str,
    tabs: usize,
) -> String {
    use lune_ui::strings::DisplayFormat;
    if tabs == 1 {
        strings.tr_fmt("group.close.messageOne", &[&name], &DisplayFormat)
    } else {
        strings.tr_fmt("group.close.message", &[&name, &tabs], &DisplayFormat)
    }
}

/// A notification toast's `Go to tab` button: the number its action reports.
pub const TOAST_GO_TO_TAB: u64 = 1;
/// A notification toast's `Dismiss` button.
pub const TOAST_DISMISS: u64 = 2;
/// The gap between the toast stack and the card's right and bottom edges (the mockup's 22 px).
pub const TOAST_MARGIN: f32 = 22.0;
/// The bell glyph of a notification toast.
pub const TOAST_GLYPH: &str = "\u{eaa2}";

/// The toolkit toast of a program notification (D16): the header names the tab (`source`, the
/// tab's title now) with the age `now_text`; `title` (when not empty) is the bold line; `body` is
/// the message. Two buttons, `Dismiss` (plain) then `Go to tab` (primary); it lives `life` with
/// the drain line, and its hold on hover is the toolkit's. The one place a notification toast is
/// built, for the app and for the dump scenes. The texts are the sanitised ones.
pub fn notice_toast(
    source: &str,
    title: &str,
    body: &str,
    texts: &NoticeTexts<'_>,
    accent: Rgba,
    life: Duration,
) -> (ToastSpec, ToastExtras) {
    let mut spec = ToastSpec::new(ToastKind::Info, body);
    spec.actions = vec![
        ToastAction {
            label: texts.dismiss.to_owned(),
            primary: false,
            id: TOAST_DISMISS,
        },
        ToastAction {
            label: texts.go_to_tab.to_owned(),
            primary: true,
            id: TOAST_GO_TO_TAB,
        },
    ];
    let mut extras = ToastExtras::new()
        .with_source(source)
        .with_age(texts.now)
        .with_glyph(TOAST_GLYPH)
        .with_accent(accent)
        .with_timeout(life)
        .with_drain(true);
    if !title.is_empty() {
        extras = extras.with_title(title);
    }
    (spec, extras)
}

/// An update toast's `Update` button (the one that starts the download).
pub const TOAST_UPDATE: u64 = 3;
/// An update toast's `Restart to update` button.
pub const TOAST_RESTART: u64 = 4;
/// How long an update toast lives: longer than a program's notification, it asks a decision.
pub const UPDATE_TOAST_LIFE: Duration = Duration::from_secs(20);

/// Which of the two update toasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateToastKind {
    /// A new version was found: `Dismiss` and `Update`.
    Available,
    /// The new version is downloaded and staged: `Dismiss` and `Restart to update`.
    Ready,
}

/// The toolkit toast of the update flow (D7): no tab, so no source tab name; the source is the
/// app's. `version` is the dotted version text.
pub fn update_toast(
    kind: UpdateToastKind,
    version: &str,
    strings: &lune_ui::strings::StringTable,
    accent: Rgba,
) -> (ToastSpec, ToastExtras) {
    use lune_ui::strings::DisplayFormat;
    let (title, body, label, action) = match kind {
        UpdateToastKind::Available => (
            "toast.update.title",
            "toast.update.body",
            "toast.update.action",
            TOAST_UPDATE,
        ),
        UpdateToastKind::Ready => (
            "toast.update.readyTitle",
            "toast.update.readyBody",
            "toast.update.restart",
            TOAST_RESTART,
        ),
    };
    let mut spec = ToastSpec::new(
        ToastKind::Info,
        strings.tr_fmt(body, &[&version], &DisplayFormat),
    );
    spec.actions = vec![
        ToastAction {
            label: strings.tr("toast.dismiss").to_owned(),
            primary: false,
            id: TOAST_DISMISS,
        },
        ToastAction {
            label: strings.tr(label).to_owned(),
            primary: true,
            id: action,
        },
    ];
    let extras = ToastExtras::new()
        .with_source(strings.tr("toast.update.source"))
        .with_age(strings.tr("toast.now"))
        .with_title(strings.tr(title))
        .with_glyph(icon::ARROW_DOWN)
        .with_accent(accent)
        .with_timeout(UPDATE_TOAST_LIFE)
        .with_drain(true);
    (spec, extras)
}

/// The words of a notification toast, from the string table.
#[derive(Debug, Clone, Copy)]
pub struct NoticeTexts<'a> {
    pub go_to_tab: &'a str,
    pub dismiss: &'a str,
    pub now: &'a str,
}

impl<'a> NoticeTexts<'a> {
    pub fn of(strings: &'a lune_ui::strings::StringTable) -> Self {
        NoticeTexts {
            go_to_tab: strings.tr("toast.goToTab"),
            dismiss: strings.tr("toast.dismiss"),
            now: strings.tr("toast.now"),
        }
    }
}

/// What the shell draws a frame from.
#[derive(Debug)]
pub struct ShellView<'a> {
    /// The active tab's own label (name or program title); `None` shows the app's name alone.
    pub title: Option<&'a str>,
    /// The profile the active tab runs in, for the band's title; `None` for a Default tab.
    pub profile: Option<BandProfile<'a>>,
    pub maximized: bool,
    /// The window has keyboard focus (inactive caption glyphs are dimmer).
    pub focused: bool,
    /// The terminal's scroll state, for the thumb.
    pub scroll: Option<ScrollView>,
    /// One terminal line in logical px.
    pub cell_h: f32,
    pub chrome: Chrome,
    /// The view the frame is laid out in.
    pub view: View,
    /// The top bar draws its show-pane button ([`crate::pane::offers_show_button`]).
    pub show_pane_button: bool,
    /// The accessible name of the button the view has: show the side pane, or hide it.
    pub pane_button_name: &'a str,
    pub tabs: &'a [StripTab<'a>],
    pub active_tab: Option<u64>,
    /// The arrow beside the view's New Tab button; `None` while no profile exists (the strip is
    /// then drawn as without profiles).
    pub new_tab_arrow: Option<NewTabArrow<'a>>,
    /// The side pane's tab list, drawn in the pane view; `None` draws no list.
    pub pane_list: Option<PaneList<'a>>,
    pub modal: Option<Modal<'a>>,
    /// The app's toasts, drawn last, over the dialog.
    pub toasts: Option<&'a mut Toasts>,
    /// The settings page covers the card: no terminal, no thumb, no strip and no `⋯`.
    pub page_open: bool,
    /// The cue the outline runs (the strip's round the active tab and the card, or the pane
    /// view's card's), `None` when nothing runs (plan M10 step 6: the settings decide the cue,
    /// the tab decides whether it is busy).
    pub busy: Option<BusyCue>,
    /// The outline's colour while it runs: the active tab's progress tone (error, warning), else
    /// neutral.
    pub busy_tone: Tone,
    /// The accessible name of the `⋯` button.
    pub overflow_name: &'a str,
    /// The inbox button: `Some` while the inbox has entries. The bar view draws it left of `⋯`
    /// and only while no page is open; the pane view always draws it, in the caption.
    pub inbox_button: Option<InboxButton<'a>>,
    /// The wash over the card that makes the tab header: the look's own (`render::header_tint`).
    pub header_tint: [u8; 4],
    /// Grids fading out under the terminal's (a tab-switch crossfade): custom slots
    /// `TERM_SLOT + 1 ..= TERM_SLOT + fading_slots`, drawn first so the active grid is over them.
    pub fading_slots: usize,
}

/// The inbox button of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxButton<'a> {
    /// The accessible name: "Notifications", and the unread count when there is one.
    pub name: &'a str,
    /// Something is unread: the bell is drawn in the attention colour; at rest (all read) it has
    /// the look of the `⋯` button's glyph.
    pub unread: bool,
    /// The start of the bell's ring (the app's clock) while one is running, else `None`. The
    /// shell draws it only under `MotionTier::Full`, and only while `unread`.
    pub ring: Option<Duration>,
    /// The list is open: the button rests on its hover fill.
    pub open: bool,
}

/// The bell's angle `elapsed` after a ring began, radians (clockwise positive): three swings
/// shrinking to still over [`RING_LEN`]; `None` once the ring is over.
pub fn ring_angle(elapsed: Duration) -> Option<f32> {
    if elapsed >= RING_LEN {
        return None;
    }
    let t = elapsed.as_secs_f32() / RING_LEN.as_secs_f32();
    Some(
        RING_PEAK_DEGREES.to_radians()
            * (1.0 - t)
            * (std::f32::consts::TAU * RING_SWINGS * t).sin(),
    )
}

/// Whether a ring may start at `now`: no ring before, or the last one began [`RING_GAP`] ago or more.
pub fn ring_due(last_start: Option<Duration>, now: Duration) -> bool {
    last_start.is_none_or(|last| now.saturating_sub(last) >= RING_GAP)
}

/// The inbox button's accessible name: `name`, and the unread count when there is one.
pub fn inbox_button_name(name: &str, unread: usize) -> String {
    if unread == 0 {
        name.to_owned()
    } else {
        format!("{name} ({unread})")
    }
}

/// What the dialog of a frame asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModalOut {
    pub confirmed: bool,
    pub cancelled: bool,
}

/// What a drawn frame hands back.
#[derive(Debug, Clone, PartialEq)]
pub struct ShellOut {
    /// The terminal body, logical px.
    pub body: Rect,
    /// Window operations the chrome asks for this frame, in order.
    pub commands: Vec<WindowCommand>,
    /// What the user asked of the tabs this frame; the app applies them.
    pub tab_events: Vec<TabEvent>,
    /// The dialog's answer; `None` while none is shown.
    pub modal: Option<ModalOut>,
    /// Where the dialog's text field edits, for the IME; `None` without one.
    pub ime_area: Option<Rect>,
    /// The `⋯` button was pressed: its rect, to anchor the app menu to.
    pub overflow: Option<Rect>,
    /// The inbox button was pressed this frame.
    pub inbox_clicked: bool,
    /// A tab asked for its context menu (a right-click or the assistive "show menu" action).
    pub tab_context: Option<TabContext>,
    /// The strip asked for the New Tab picker, to open at this rect: its arrow (the arrow's
    /// rect), or a right-click on the `+` or the arrow (the whole button's).
    pub strip_menu: Option<Rect>,
    /// What the toasts reported: the button pressed (the toast leaves with it).
    pub toast: ToastResponse,
    /// The show or hide button of the side pane was pressed.
    pub pane_toggle: bool,
    /// What the pane's edge zone saw; `None` in the bar view.
    pub pane_edge: Option<PaneEdge>,
    /// What the user asked of the pane's list this frame; a tab's menu is `tab_context`.
    pub pane_events: Vec<PaneEvent>,
    /// The layout this frame was drawn with: the places of its buttons, which popovers anchor to.
    pub layout: Layout,
}

/// A tab's request for its context menu: the app opens the menu (the strip owns none).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabContext {
    /// The tab the menu is for.
    pub id: u64,
    /// Where the menu's top left goes, logical px: the pointer when it is over the tab, else the
    /// tab's bottom-left (a request that did not come from a pointer).
    pub at: (f32, f32),
}

/// Whether the tabs can be closed (the strip's Close button and the tab menu's Close row).
pub const TAB_CLOSABLE: bool = true;

/// The cursor for resizing from `edge`.
pub fn resize_cursor(edge: ResizeEdge) -> CursorIcon {
    match edge {
        ResizeEdge::North | ResizeEdge::South => CursorIcon::NsResize,
        ResizeEdge::East | ResizeEdge::West => CursorIcon::EwResize,
        ResizeEdge::NorthEast | ResizeEdge::SouthWest => CursorIcon::NeswResize,
        ResizeEdge::NorthWest | ResizeEdge::SouthEast => CursorIcon::NwseResize,
    }
}

/// The edge a primary press of this frame landed on, for a window of `size` (logical).
pub fn edge_press(events: &[Event], size: (f32, f32)) -> Option<ResizeEdge> {
    events.iter().find_map(|e| match e {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            ..
        } => edge_at(*pos, size.0, size.1),
        _ => None,
    })
}

/// The resize zone of a borderless window (D40): the four strips [`edge_at`] tests, as regions
/// that take no click and block the widgets under them, so a press there only starts the resize.
/// Register it after every other base-layer widget of the frame. Without it the press also presses
/// the widget under it, and winit's Windows backend ends the OS resize loop with a synthetic release
/// at the last known pointer position, which then clicks it: a corner drag closed the app (Q22).
fn resize_zone(ui: &mut Ui<'_>, win: Rect) {
    let b = EDGE_BORDER;
    let strips = [
        ("resize-west", Rect::new(win.x, win.y, b, win.h)),
        ("resize-east", Rect::new(win.right() - b, win.y, b, win.h)),
        ("resize-north", Rect::new(win.x, win.y, win.w, b)),
        ("resize-south", Rect::new(win.x, win.bottom() - b, win.w, b)),
    ];
    ui.painter().on(LayerId::Base);
    for (name, rect) in strips {
        let id = ui.id(name);
        ui.interact(id, rect, Sense::HOVER);
    }
}

/// The window command of a caption button.
pub fn caption_command(button: CaptionButton) -> WindowCommand {
    match button {
        CaptionButton::Minimize => WindowCommand::Minimize,
        CaptionButton::Maximize => WindowCommand::ToggleMaximize,
        CaptionButton::Close => WindowCommand::Close,
    }
}

/// What a press in the title band does: a double click (the second press; a third drags like a single one) runs `double` (where the app answers it:
/// [`Chrome::band_double_click`]; `None` = the OS setting says do nothing), any other press drags
/// the window.
pub fn band_command(
    press_count: u8,
    chrome: Chrome,
    double: impl FnOnce() -> Option<WindowCommand>,
) -> Option<WindowCommand> {
    if press_count == 2 && chrome.band_double_click {
        double()
    } else {
        Some(WindowCommand::DragMove)
    }
}

/// The profile a tab runs in, as the window shows it: in the band's title for the active tab
/// (D24), and as the mark on the tab's pane row or on its tab in the top bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BandProfile<'a> {
    pub name: &'a str,
    /// The profile's colour, opaque.
    pub color: Rgba,
}

impl<'a> BandProfile<'a> {
    /// `profile`'s name and colour.
    pub fn of(profile: &'a Profile) -> BandProfile<'a> {
        let [r, g, b] = profile.color.rgb();
        BandProfile {
            name: &profile.name,
            color: [r, g, b, 0xFF],
        }
    }
}

/// The band's title: `<tab>  ·  Luneterm` in two runs when the tab has a label of its own, the
/// app's name alone otherwise. In a profile (D24) the profile's name, in its colour, follows the
/// label: `<tab>  ·  <profile>  ·  Luneterm` in four runs; with no label of its own
/// `<profile>  ·  Luneterm` in two.
fn band_title(
    label: Option<&str>,
    profile: Option<BandProfile<'_>>,
    theme: &lune_ui::theme::Theme,
) -> Spec {
    let label_style = Style::ui(12.0, theme.fg_secondary).medium();
    let dim = Style::ui(12.0, theme.fg_tertiary);
    match (label, profile) {
        (Some(name), None) => Spec {
            runs: vec![
                (name.to_owned(), label_style),
                ("  \u{b7}  Luneterm".to_owned(), dim),
            ],
            wrap: None,
        },
        (None, None) => Spec::plain("Luneterm", label_style),
        (Some(name), Some(p)) => Spec {
            runs: vec![
                (name.to_owned(), label_style),
                ("  \u{b7}  ".to_owned(), dim),
                (p.name.to_owned(), Style::ui(12.0, p.color)),
                ("  \u{b7}  Luneterm".to_owned(), dim),
            ],
            wrap: None,
        },
        (None, Some(p)) => Spec {
            runs: vec![
                (p.name.to_owned(), Style::ui(12.0, p.color)),
                ("  \u{b7}  Luneterm".to_owned(), dim),
            ],
            wrap: None,
        },
    }
}

/// The treatment of the running-command cue on the pane view's card (D37) in this frame; `None`
/// for a still outline, for the settings page (it covers the card) and in the bar view, whose
/// strip draws its own.
fn pane_cue(
    layout: &Layout,
    page_open: bool,
    busy: Option<BusyCue>,
    tier: MotionTier,
) -> Option<BusyCue> {
    if layout.pane.is_none() || page_open {
        return None;
    }
    busy.and_then(|cue| tab_strip::busy_treatment(cue, tier))
}

/// The running-command cue on a card with no strip. `cue_color` and `paint_busy` are copied from
/// luneui-rs 638703c `crates/lune-ui-core/src/widgets/tab_strip.rs:307-314` and `:328-356`,
/// private there: drop the copy if luneui makes them public. The loop is the strip's
/// ([`chrome::outline`]) with no tab's notch.
mod card_cue {
    use lune_ui::chrome;
    use lune_ui::color::{Rgba, with_alpha};
    use lune_ui::motion::Time;
    use lune_ui::paint::{Painter, Rect, StrokeStyle};
    use lune_ui::ui::WidgetId;
    use lune_ui::widgets::progress::{breath_opacity, travel_phase};
    use lune_ui::widgets::tab_strip::{BusyCue, COMET_FRACTION, SWEEP_PASSES};
    use lune_ui::widgets::tone::Tone;

    /// The closed loop round `card`, half a stroke inside its edges: a seam at the card's
    /// bottom leaves a plain rounded rect.
    pub(super) fn outline(card: Rect) -> Vec<[f32; 2]> {
        chrome::outline(card.w, card.h, card.h, None)
            .iter()
            .map(|q| [q[0] + card.x, q[1] + card.y])
            .collect()
    }

    /// Draws `treatment` in `tone` over the outline of `card` at time `t`.
    pub(super) fn paint(
        p: &mut Painter<'_, WidgetId>,
        card: Rect,
        treatment: BusyCue,
        tone: Tone,
        t: Time,
    ) {
        if card.w <= 0.0 || card.h <= 0.0 {
            return;
        }
        let pts = outline(card);
        let center = [card.x + card.w / 2.0, card.y + card.h / 2.0];
        let color = cue_color(p, tone);
        paint_busy(p, &pts, center, treatment, color, t);
    }

    /// `tone`'s colour for the busy cue: `Neutral` is `accent`, `Warn` and `Err` are the light
    /// status brushes the source names for the cue (D132).
    fn cue_color(p: &Painter<'_, WidgetId>, tone: Tone) -> Rgba {
        match tone {
            Tone::Neutral => p.theme.accent,
            Tone::Warn => p.theme.status_warning_light,
            Tone::Err => p.theme.status_error_light,
            _ => tone.color(&p.theme),
        }
    }

    /// Draws `treatment` over the loop `pts` around `center` at time `t`.
    fn paint_busy(
        p: &mut Painter<'_, WidgetId>,
        pts: &[[f32; 2]],
        center: [f32; 2],
        treatment: BusyCue,
        color: Rgba,
        t: Time,
    ) {
        match treatment {
            BusyCue::Sweep => {
                for (width, opacity) in SWEEP_PASSES {
                    p.stroke_sweep(
                        pts,
                        with_alpha(color, opacity),
                        width,
                        travel_phase(t),
                        center,
                    );
                }
            }
            BusyCue::Comet => {
                p.stroke_comet(pts, color, chrome::STROKE, COMET_FRACTION, travel_phase(t));
            }
            BusyCue::Breath => {
                let style =
                    StrokeStyle::solid(with_alpha(color, breath_opacity(t)), chrome::STROKE);
                p.stroke(pts, true, style);
            }
        }
    }
}

/// Draws the shell into `ui` and returns the terminal body, the chrome's window commands, the
/// tab events and the dialog's answer.
///
/// The glass layers go on the fixed base layer (panel over the window, card on top); the
/// terminal's custom slot sits in the body, below the thumb. In the bar view the strip heads the
/// card and its outline wraps it; in the pane view the pane stands left of the card and its caption
/// row holds the TABS label and the inbox, `⋯` and New Tab buttons. The dialogs come last, on the
/// modal layer.
pub fn draw(ui: &mut Ui<'_>, view: ShellView<'_>) -> ShellOut {
    let theme = *ui.theme();
    let win = ui.painter().window;
    // The bar hides its strip buttons under a page; the pane's caption buttons stay (D31).
    let inbox_shown = view.inbox_button.is_some() && (!view.page_open || view.view != View::Bar);
    let layout = Layout::for_view(win, inbox_shown, view.new_tab_arrow.is_some(), view.view);
    let show_pane_button = layout.pane.is_none() && view.show_pane_button;
    let cue = pane_cue(&layout, view.page_open, view.busy, ui.tier());
    if cue.is_some() {
        ui.request_busy_frame(layout.card);
    }
    let now = ui.time();
    let pane_label = ui.tr("pane.tabs");
    {
        let p = ui.painter();
        p.on(LayerId::Base);
        let panel = theme.glass.panel.premultiplied();
        let card = theme.glass.card.premultiplied();
        p.acrylic(win, 0.0, panel, [0.0; 4], true);
        p.acrylic(layout.card, CARD_RADIUS, card, panel, true);

        if let Some(pane) = &layout.pane {
            pane::paint(p, pane, &theme, pane_label);
        }
        // The title, centred in the band and kept clear of the window buttons: on the window in
        // the bar view, on the card in the pane view.
        let (clip, centre) = match layout.title {
            Some(title) => (title, title),
            None => {
                let mut side = view.chrome.title_inset;
                if show_pane_button {
                    side = side.max(pane::show_button(win, view.chrome).right() + 4.0);
                }
                let clip = Rect::new(side, 0.0, (win.w - 2.0 * side).max(0.0), TITLE_BAND);
                (clip, Rect::new(0.0, 0.0, win.w, TITLE_BAND))
            }
        };
        let spec = band_title(view.title, view.profile, &theme);
        p.set_clip(Some(clip));
        // Optically centred: the line box's centre is 2 pt above the cap block's (room for
        // descenders), so the box moves down 2 pt. Measured on a 2x screenshot: caps 9 pt from
        // the band's top and 13.5 pt from the card before; with descenders the lower gap filled
        // in.
        let line = Rect::new(
            centre.x,
            centre.y + TITLE_DROP,
            centre.w,
            TITLE_BAND - TITLE_DROP,
        );
        p.text_centered(&spec, line);
        p.set_clip(None);

        // With no strip to draw it, the card's outline is the app's: the strip's colours (a
        // dialog or an unfocused window takes the subtle one). The page draws its own.
        if layout.pane.is_some() && !view.page_open {
            let color = if view.focused && view.modal.is_none() {
                theme.border
            } else {
                theme.border_subtle
            };
            p.ring(layout.card, CARD_RADIUS, 1.0, color, false);
        }
        if let Some(treatment) = cue {
            card_cue::paint(p, layout.card, treatment, view.busy_tone, now);
        }

        if !view.page_open {
            for slot in 1..=view.fading_slots {
                p.custom(TERM_SLOT + slot, layout.body);
            }
            p.custom(TERM_SLOT, layout.body);
            if let Some(thumb) = view
                .scroll
                .and_then(|s| scroll_thumb(layout.body, view.cell_h, s))
            {
                let color = premul(with_alpha(theme.accent, THUMB_ALPHA));
                p.fill_over(thumb, scrollbar::RADIUS, color);
            }
        }
    }

    let mut commands = Vec::new();
    let mut window_edge = false;
    // A borderless window that is not maximized is resized by its edges.
    let resizable = view.chrome.drawn_caption && !view.maximized;
    let pressed_edge = if resizable {
        if let Some(edge) = ui.pointer_pos().and_then(|p| edge_at(p, win.w, win.h)) {
            window_edge = true;
            ui.set_cursor(resize_cursor(edge));
        }
        edge_press(&ui.input().events, (win.w, win.h))
    } else {
        None
    };
    if let Some(edge) = pressed_edge {
        commands.push(WindowCommand::DragResize(edge));
    }

    // The drag regions first, so the buttons registered after them sit on top: the band, and in
    // the pane view the pane's header.
    let mut drag_regions = vec![("title-band", layout.band)];
    if let Some(pane) = &layout.pane {
        drag_regions.push(("pane-header", pane.header));
    }
    for (name, rect) in drag_regions {
        let id = ui.id(name);
        let region = ui.interact(id, rect, Sense::CLICK);
        if region.press_started && pressed_edge.is_none() {
            // A borderless window maximizes; a native one (macOS) does what the OS setting asks.
            let double: fn() -> Option<WindowCommand> = if view.chrome.drawn_caption {
                || Some(WindowCommand::ToggleMaximize)
            } else {
                crate::double_click::system_action
            };
            commands.extend(band_command(region.press_count, view.chrome, double));
        }
    }
    if view.chrome.drawn_caption {
        let opts = CaptionOptions {
            height: TITLE_BAND,
            maximized: view.maximized,
            active: view.focused,
        };
        if let Some(button) = ui.caption_buttons("caption", win, opts) {
            commands.push(caption_command(button));
        }
    }

    let mut tab_events = Vec::new();
    let mut overflow = None;
    let mut inbox_clicked = false;
    let mut tab_context = None;
    let mut strip_menu = None;
    let mut pane_toggle = false;
    let mut pane_edge = None;
    let mut pane_events = Vec::new();
    if let Some(pane) = &layout.pane {
        let out = pane::controls(
            ui,
            pane,
            view.chrome,
            view.pane_button_name,
            window_edge,
            pressed_edge.is_some(),
        );
        pane_toggle = out.toggle;
        pane_edge = out.edge;
        (overflow, inbox_clicked) =
            header_buttons(ui, &layout, view.overflow_name, view.inbox_button);
        // The caption's New Tab button comes before the list, so Tab visits it first (D7).
        let caption = pane::new_tab_button(ui, pane, view.new_tab_arrow);
        if let Some(list) = &view.pane_list {
            let out = pane::list(ui, pane, list, view.new_tab_arrow.is_some());
            pane_events = out.events;
            tab_context = out.tab_context;
        }
        if caption.clicked {
            pane_events.push(PaneEvent::NewTab);
        }
        if let Some(rect) = caption.menu {
            pane_events.push(PaneEvent::ProfileMenu(rect));
        }
    } else if !view.page_open {
        // The header of the card drags the window where no tab or button is: its region goes in
        // before the strip's, so what the strip registers sits on top of it.
        let header = Rect::new(
            layout.card.x,
            layout.card.y,
            layout.card.w,
            STRIP_HEIGHT.min(layout.card.h),
        );
        let header_id = ui.id("strip-drag");
        // Since the luneui-rs pin 32d1904 (D290) the strip's viewport is as wide as its tabs and the
        // `+` follows the last tab, so the empty space is no region of the strip and a press there
        // reaches this one: no app-side detection of an "empty press" is needed. Each press drags
        // (count 1): the band is where a double press maximizes.
        let drag = ui.interact(header_id, header, Sense::CLICK);
        if drag.press_started && pressed_edge.is_none() {
            commands.push(WindowCommand::DragMove);
        }

        let modal_open = view.modal.is_some();
        let tabs: Vec<StripItem<'_>> = view
            .tabs
            .iter()
            .map(|t| StripItem {
                key: TabKey(t.id),
                title: t.title,
                closable: TAB_CLOSABLE,
                progress: t.progress,
            })
            .collect();
        let opts = TabStripOptions {
            active: view.active_tab.map(TabKey),
            panel_focused: view.focused && !modal_open,
            busy: view.busy,
            busy_tone: view.busy_tone,
            card: layout.card,
            name: "Terminal sessions",
            header_tint: Some(view.header_tint),
        };
        // The keys of the cued tabs; luneui draws the cue in its attention colour.
        let attention: Vec<TabKey> = view
            .tabs
            .iter()
            .filter(|t| t.attention)
            .map(|t| TabKey(t.id))
            .collect();
        // The marked tabs and their letters, which the toolkit's marks borrow.
        let marked: Vec<(TabKey, Rgba, String)> = view
            .tabs
            .iter()
            .filter_map(|t| {
                let profile = t.profile?;
                let letter = mark_letter(profile.name)
                    .map(String::from)
                    .unwrap_or_default();
                Some((TabKey(t.id), profile.color, letter))
            })
            .collect();
        let marks: Vec<(TabKey, MenuMark<'_>)> = marked
            .iter()
            .map(|(key, color, letter)| (*key, menus::swatch_mark(*color, letter)))
            .collect();
        let mut extras = TabStripExtras::new()
            .with_attention(&attention)
            .with_marks(&marks);
        if let Some(arrow) = view.new_tab_arrow {
            extras = extras
                .with_new_menu(arrow.name)
                .with_new_menu_open(arrow.open);
        }
        // A click on the `+` is `TabEvent::New`, a plain new tab. An activation of the arrow
        // (`new_menu`) and a right-click on the `+` or the arrow (`new_context`, also while no
        // profile exists) ask for the picker.
        let report = ui.tab_strip_report("strip", layout.strip, &tabs, &opts, &extras);
        strip_menu = report.new_menu.or(report.new_context);
        let strip = report.response;
        tab_events = strip.events;
        tab_context = strip.context.map(|(key, rect)| TabContext {
            id: key.0,
            at: ui
                .pointer_pos()
                .filter(|q| rect.contains(*q))
                .unwrap_or((rect.x, rect.bottom())),
        });
        (overflow, inbox_clicked) =
            header_buttons(ui, &layout, view.overflow_name, view.inbox_button);
    }
    if show_pane_button {
        let button = IconButton {
            glyph: pane::TOGGLE_GLYPH,
            glyph_size: 16.0,
            color: None,
            radius: theme.item_radius,
            name: view.pane_button_name,
        };
        pane_toggle = ui
            .icon_button("pane-show", pane::show_button(win, view.chrome), &button)
            .clicked;
    }
    if resizable {
        resize_zone(ui, win);
    }

    let (modal, ime_area) = match view.modal {
        Some(m) => {
            let (out, ime) = draw_modal(ui, m);
            (Some(out), ime)
        }
        None => (None, None),
    };
    // Inside the card, for every toast of the app (the warning toasts too).
    let toast = match view.toasts {
        Some(toasts) => ui.toasts_with(
            "toasts",
            toasts,
            &ToastStackOptions::new()
                .with_area(layout.card)
                .with_margin(TOAST_MARGIN),
        ),
        None => ToastResponse::default(),
    };
    ShellOut {
        body: layout.body,
        commands,
        tab_events,
        modal,
        ime_area,
        overflow,
        inbox_clicked,
        tab_context,
        strip_menu,
        toast,
        pane_toggle,
        pane_edge,
        pane_events,
        layout,
    }
}

/// The `⋯` button and, with entries, the inbox button at the places the layout gives them:
/// whether `⋯` was pressed (its rect) and whether the inbox button was.
fn header_buttons(
    ui: &mut Ui<'_>,
    layout: &Layout,
    overflow_name: &str,
    inbox: Option<InboxButton<'_>>,
) -> (Option<Rect>, bool) {
    let theme = *ui.theme();
    let more = IconButton {
        glyph: icon::ELLIPSIS,
        glyph_size: 16.0,
        color: None,
        radius: theme.item_radius,
        name: overflow_name,
    };
    let overflow = ui
        .icon_button("overflow", layout.overflow, &more)
        .clicked
        .then_some(layout.overflow);
    let Some(button) = inbox else {
        return (overflow, false);
    };
    // Unread: the attention colour; all read: the `⋯` button's own (`color: None`).
    let color = button.unread.then(|| theme.attention());
    // The swing replaces the button's own glyph for its 1 s; the fill, hover, press, open
    // state, focus ring and name stay the button's, and its rect never moves (D19).
    let swing = button
        .ring
        .filter(|_| button.unread && ui.tier() == MotionTier::Full)
        .and_then(|start| ring_angle(ui.time().saturating_sub(start)));
    let bell = IconButton {
        glyph: if swing.is_some() { "" } else { INBOX_GLYPH },
        glyph_size: 16.0,
        color,
        radius: theme.item_radius,
        name: button.name,
    };
    let extras = IconButtonExtras::new().with_open(button.open);
    let clicked = ui
        .icon_button_with("inbox-button", layout.inbox, &bell, &extras)
        .clicked;
    if let (Some(theta), Some(color)) = (swing, color) {
        let r = layout.inbox;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        // Turned about the bell's top: the centre swings round the pivot above it.
        let centre = (
            cx - RING_PIVOT * theta.sin(),
            cy - RING_PIVOT + RING_PIVOT * theta.cos(),
        );
        ui.painter()
            .text_rotated(&icon::glyph(INBOX_GLYPH, 16.0, color), centre, theta);
        let next = ui.time() + Duration::from_millis(1);
        ui.request_repaint_at(next);
    }
    (overflow, clicked)
}

/// What the inbox list shows: the words and the rows (D16 maps entries onto them).
#[derive(Debug)]
pub struct InboxList<'a> {
    /// The list's accessible name.
    pub name: &'a str,
    /// The header's title.
    pub title: &'a str,
    /// The header's text button.
    pub clear_all: &'a str,
    /// Newest first.
    pub rows: &'a [MessageRow<'a>],
}

/// What the inbox list reported.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InboxOut {
    /// Where the popover is, logical px.
    pub rect: Rect,
    /// Escape, a press outside or a focus loss asked it to close.
    pub dismissed: Option<Dismissal>,
    /// The row a press, Enter or Space activated (an index into the rows).
    pub clicked: Option<usize>,
    /// The header's "Clear all" was pressed.
    pub clear_all: bool,
}

/// The popover of the inbox: below the button, right edges aligned, in the bar view; below it too,
/// left edges aligned, from the pane's caption (D28). [`INBOX_GAP`] between, [`INBOX_WIDTH`] wide,
/// as tall as its content up to the smaller of [`INBOX_MAX_HEIGHT`] and the body's height, then it
/// scrolls. `layout` is the frame's. Text is drawn as plain text by the toolkit's rows: never
/// markup, never a link.
pub fn draw_inbox(ui: &mut Ui<'_>, layout: &Layout, list: &InboxList<'_>) -> InboxOut {
    let most = INBOX_MAX_HEIGHT.min(layout.body.h).max(HEADER_HEIGHT);
    let list_h = message_list::height(ui.painter(), list.rows, INBOX_WIDTH, most - HEADER_HEIGHT);
    let size = (INBOX_WIDTH, HEADER_HEIGHT + list_h);
    let mut options = PopoverOptions::new(layout.inbox, size);
    options.anchor_id = Some(ui.id("inbox-button"));
    (options.side, options.align) = match layout.pane {
        Some(_) => (Side::Bottom, PlaceAlign::Start),
        None => (Side::Bottom, PlaceAlign::End),
    };
    options.gap = INBOX_GAP;
    let (frame, placement, (clear_all, clicked)) =
        ui.popover("inbox-list", &options, |ui, rect| {
            let head = Rect::new(rect.x, rect.y, rect.w, HEADER_HEIGHT);
            let clear =
                ui.message_list_header("inbox-head", head, list.title, Some(list.clear_all));
            let body = Rect::new(rect.x, rect.y + HEADER_HEIGHT, rect.w, list_h);
            let opts = MessageListOptions::new(list.name).with_max_height(list_h);
            let response = ui.message_list("inbox-rows", body, list.rows, &opts);
            (clear, response.clicked)
        });
    InboxOut {
        rect: placement.rect,
        dismissed: frame.dismissed,
        clicked,
        clear_all,
    }
}

/// One inbox row as owned text: what [`inbox_rows`] makes of an entry (D16), borrowed by
/// [`RowText::row`] for the toolkit's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowText {
    pub title: String,
    pub age: String,
    pub body: Option<String>,
    pub meta: Option<String>,
    pub unread: bool,
}

impl RowText {
    /// The toolkit's row over this text.
    pub fn row(&self) -> MessageRow<'_> {
        let mut row = MessageRow::new(&self.title)
            .with_age(&self.age)
            .with_unread(self.unread);
        if let Some(body) = &self.body {
            row = row.with_body(body);
        }
        if let Some(meta) = &self.meta {
            row = row.with_meta(meta);
        }
        row
    }
}

/// The age label of an entry: "now" under a minute, then "2 min", "1 h", "3 d".
pub fn age_label(strings: &lune_ui::strings::StringTable, age: Age) -> String {
    let (key, n) = match age {
        Age::Now => return strings.tr("toast.now").to_owned(),
        Age::Minutes(n) => ("inbox.minutes", n),
        Age::Hours(n) => ("inbox.hours", n),
        Age::Days(n) => ("inbox.days", n),
    };
    strings.tr_fmt(key, &[&n], &lune_ui::strings::DisplayFormat)
}

/// The rows of the list, newest first, with the tab each one belongs to (a row press activates
/// it). `now` is the app clock the entries' times come from; `tab_name` is a tab's title now
/// (D17). The mapping is D16: a bell is "Bell" or "Bell ×N" with the tab name as meta; a titled
/// message shows its title, its body and the tab name; a message without a title shows the tab
/// name as its first line and the message under it, with no meta; a read row's meta ends in
/// "seen" (alone, for a row with no other meta). Only the sanitised text of the inbox is used.
pub fn inbox_rows(
    inbox: &Inbox,
    now: Duration,
    strings: &lune_ui::strings::StringTable,
    tab_name: impl Fn(u64) -> Option<String>,
) -> Vec<(u64, RowText)> {
    let seen = strings.tr("inbox.seen");
    inbox
        .entries()
        .map(|n| {
            let name = tab_name(n.tab).unwrap_or_default();
            let age = age_label(strings, notices::age(now.saturating_sub(n.at)));
            let (title, body, meta) = match &n.kind {
                NoticeKind::Bell => {
                    let bell = strings.tr("inbox.bell");
                    let title = if n.count > 1 {
                        format!("{bell} \u{d7}{}", n.count)
                    } else {
                        bell.to_owned()
                    };
                    (title, None, Some(name))
                }
                NoticeKind::Message { title, body } if title.is_empty() => {
                    (name, Some(body.clone()).filter(|b| !b.is_empty()), None)
                }
                NoticeKind::Message { title, body } => (
                    title.clone(),
                    Some(body.clone()).filter(|b| !b.is_empty()),
                    Some(name),
                ),
            };
            let meta = match (n.unread, meta) {
                (true, meta) => meta.filter(|m| !m.is_empty()),
                (false, Some(m)) if !m.is_empty() => Some(format!("{m} \u{b7} {seen}")),
                (false, _) => Some(seen.to_owned()),
            };
            (
                n.tab,
                RowText {
                    title,
                    age,
                    body,
                    meta,
                    unread: n.unread,
                },
            )
        })
        .collect()
}

/// Every string key the inbox asks for (the toast's "now" is the notices module's).
pub fn inbox_required_keys() -> Vec<String> {
    [
        "inbox.name",
        "inbox.title",
        "inbox.clearAll",
        "inbox.bell",
        "inbox.seen",
        "inbox.minutes",
        "inbox.hours",
        "inbox.days",
    ]
    .iter()
    .map(|k| (*k).to_owned())
    .collect()
}

/// The close-confirm or rename dialog (Lunegit's copy, `en.json`; layout as the spike's), or the
/// group editor.
fn draw_modal(ui: &mut Ui<'_>, modal: Modal<'_>) -> (ModalOut, Option<Rect>) {
    // The card is the menus' glass (the theme's `menu_glass`, raised by Window opacity), frosted
    // over an unblurred scrim: the card blurs what is under it (luneui D411, since v0.7.3, under
    // `scrim_blur: false`), the terminal around it stays readable (director verdict, step 2
    // batch 1). The near-opaque fill of before (alpha 235) hid the frost entirely.
    let glass = DialogGlass::of(ui.theme());
    let options = DialogOptions {
        scrim_blur: false,
        ..DialogOptions::default()
    };
    match modal {
        Modal::Confirm {
            title,
            message,
            confirm,
            dont_ask,
        } => {
            let dialog = Dialog {
                title,
                message,
                extra_h: if dont_ask.is_some() { 34.0 } else { 0.0 },
                confirm,
                cancel: Cancel::Default,
            };
            let r = ui.dialog_with("confirm-close", &dialog, &options, &glass, |ui, x, y, w| {
                if let Some(dont_ask) = dont_ask {
                    let rect = Rect::new(x, y + 12.0, w, 22.0);
                    ui.checkbox("dont-ask", rect, dont_ask, "Don't ask again");
                }
            });
            (
                ModalOut {
                    confirmed: r.confirmed,
                    cancelled: r.cancelled,
                },
                None,
            )
        }
        Modal::Rename { text, focus } => {
            let dialog = Dialog {
                title: "Rename Tab",
                message: "Enter a new name for this terminal tab.",
                extra_h: 22.0 + 34.0 + 4.0,
                confirm: "Rename",
                cancel: Cancel::Default,
            };
            let mut submitted = false;
            let mut ime = None;
            let r = ui.dialog_with("rename-tab", &dialog, &options, &glass, |ui, x, y, w| {
                let theme = *ui.theme();
                let label = Spec::plain(
                    "TAB NAME",
                    Style::ui(theme.font_s, theme.fg_tertiary).medium(),
                );
                ui.painter().text(&label, x, y + 18.0);
                let field = Rect::new(x, y + 36.0, w, 32.0);
                let id = ui.id("rename-field");
                if focus {
                    ui.request_focus(id);
                }
                let opts = FieldOptions {
                    placeholder: "Tab name",
                    max_chars: Some(crate::title::MAX_NAME_CHARS),
                    label: Some("Tab name"),
                    ..FieldOptions::default()
                };
                let out = ui.text_field_with("rename-field", field, text, &opts);
                submitted = out.submitted;
                ime = out.ime_area;
            });
            (
                ModalOut {
                    confirmed: r.confirmed || submitted,
                    cancelled: r.cancelled && !submitted,
                },
                ime,
            )
        }
        Modal::NewProfile(form) => profile_form::draw(ui, form, &options, &glass),
        Modal::GroupEditor {
            editing,
            text,
            color,
            taken,
            look,
            focus,
        } => {
            let (title, confirm, message) = {
                let (title, confirm) = if editing {
                    ("group.editor.editTitle", "group.editor.save")
                } else {
                    ("group.editor.newTitle", "group.editor.create")
                };
                (
                    ui.tr(title).to_owned(),
                    ui.tr(confirm).to_owned(),
                    ui.tr("group.editor.message").to_owned(),
                )
            };
            let dialog = Dialog {
                title: &title,
                message: &message,
                extra_h: EDITOR_EXTRA_H,
                confirm: &confirm,
                cancel: Cancel::Default,
            };
            // The button is drawn from the text as the frame began.
            let was_ok = groups::name_problem(text, taken).is_none();
            let options = DialogOptions {
                confirm_enabled: was_ok,
                ..options
            };
            let mut submitted = false;
            let mut ime = None;
            let r = ui.dialog_with("group-editor", &dialog, &options, &glass, |ui, x, y, w| {
                let theme = *ui.theme();
                editor_label(ui, "group.editor.nameLabel", (x, y + 18.0));
                let field = Rect::new(x, y + 36.0, w, 32.0);
                let id = ui.id("group-field");
                if focus {
                    ui.request_focus(id);
                }
                let name = ui.tr("group.editor.name").to_owned();
                let opts = FieldOptions {
                    placeholder: &name,
                    label: Some(&name),
                    // No `max_chars`: it would cut a long paste without a word.
                    ..FieldOptions::default()
                };
                let out = ui.text_field_with("group-field", field, text, &opts);
                submitted = out.submitted;
                ime = out.ime_area;
                if let Some(key) = name_hint(groups::name_problem(text, taken)) {
                    let spec = Spec::plain(
                        ui.tr(key).to_owned(),
                        Style::ui(theme.font_s, theme.status_error),
                    );
                    ui.painter().text(&spec, x, y + EDITOR_HINT_Y);
                }
                editor_label(ui, "group.editor.colorLabel", (x, y + EDITOR_COLOR_LABEL_Y));
                swatches(ui, x, y + EDITOR_SWATCH_Y, color, look);
            });
            let ok = groups::name_problem(text, taken).is_none();
            if ok != was_ok {
                let now = ui.time();
                ui.request_repaint_at(now + Duration::from_millis(1));
            }
            (
                ModalOut {
                    // Judged on the text as it is after this frame's typing.
                    confirmed: ok && (r.confirmed || submitted),
                    cancelled: r.cancelled && !submitted,
                },
                ime,
            )
        }
    }
}

/// A small label of the group editor, as the rename dialog's.
fn editor_label(ui: &mut Ui<'_>, key: &str, (x, y): (f32, f32)) {
    let theme = *ui.theme();
    let style = Style::ui(theme.font_s, theme.fg_tertiary).medium();
    let spec = Spec::plain(ui.tr(key).to_owned(), style);
    ui.painter().text(&spec, x, y);
}

/// The nine colours in a row from `(x, y)`: filled circles, the chosen one ringed. A press, Space
/// or Enter on one chooses it.
fn swatches(ui: &mut Ui<'_>, x: f32, y: f32, chosen: &mut GroupColor, look: LookTheme) {
    let theme = *ui.theme();
    let group = ui.id("group-colors");
    let row = Rect::new(
        x,
        y,
        swatch_rect(GroupColor::ALL.len() - 1, x, y).right() - x,
        SWATCH,
    );
    let name = ui.tr("group.editor.colorLabel").to_owned();
    let node = Node::new(group, Role::RadioGroup, &name, row);
    ui.node_container(node, |ui| {
        // The input first, so every swatch is drawn knowing the choice of this frame.
        let before = *chosen;
        let at: Vec<_> = GroupColor::ALL
            .into_iter()
            .enumerate()
            .map(|(i, color)| {
                let rect = swatch_rect(i, x, y);
                let id = ui.id(("group-color", i));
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
            let [red, green, blue] = color.tone(look).fill;
            let fill = [red, green, blue, 0xFF];
            let p = ui.painter();
            p.fill(rect, SWATCH / 2.0, fill);
            if *chosen == color {
                p.ring(outer, outer.w / 2.0, SWATCH_RING_WIDTH, fill, true);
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
            node.states.insert(State::Focusable);
            node.actions.insert(Action::Default);
            ui.node(node);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts;
    use crate::pane::{DragItem, PaneRow, TabRow};
    use lune_ui::input::{Modifiers, RawInput, Repaint, keymap};
    use lune_ui::lunegit_dark::THEME;
    use lune_ui::motion::{Cadence, MotionTier};
    use lune_ui::shortcuts::Shortcuts;
    use lune_ui::strings::{DisplayFormat, StringTable};
    use lune_ui::text::TextCache;
    use lune_ui::ui::{FrameConfig, UiStore};
    use std::time::Duration;

    fn metrics(cell_w: u32, cell_h: u32, scale: f32) -> CellMetrics {
        CellMetrics {
            cell_w,
            cell_h,
            char_h: cell_h - 2,
            char_top: 1,
            baseline: 13,
            font_size: 13.0,
            scale,
        }
    }

    /// The card, body and grid rects for the first window size (1040 x 660), at scales 1 and 2.
    #[test]
    fn layout_pins_the_card_the_body_and_the_grid() {
        let win = Rect::new(0.0, 0.0, 1040.0, 660.0);
        let l = Layout::new(win);
        assert_eq!(l.band, Rect::new(0.0, 0.0, 1040.0, 34.0));
        assert_eq!(l.card, Rect::new(10.0, 34.0, 1020.0, 616.0));
        assert_eq!(l.strip, Rect::new(10.0, 34.0, 980.0, 32.0));
        assert_eq!(l.overflow, Rect::new(998.0, 38.0, 24.0, 24.0));
        assert_eq!(l.body, Rect::new(20.0, 76.0, 1000.0, 564.0));

        // Scale 1: an 8 x 17 cell; scale 2: 16 x 34 (the same cell in logical px).
        let one = place_grid(l.body, metrics(8, 17, 1.0));
        assert_eq!(
            one,
            GridPlacement {
                origin: (20.0, 76.0),
                cols: 125,
                rows: 33
            }
        );
        let two = place_grid(l.body, metrics(16, 34, 2.0));
        assert_eq!(
            two,
            GridPlacement {
                origin: (20.0, 76.0),
                cols: 125,
                rows: 33
            }
        );
    }

    #[test]
    fn the_grid_origin_snaps_to_a_device_pixel() {
        // A body at 20.3 logical px is 40.6 -> 41 device px at scale 2: 20.5 logical.
        let body = Rect::new(20.3, 44.0, 400.0, 300.0);
        let p = place_grid(body, metrics(16, 34, 2.0));
        assert_eq!(p.origin, (20.5, 44.0));
        // A bad scale counts as 1.
        let p = place_grid(body, metrics(8, 17, 0.0));
        assert_eq!(p.origin, (20.0, 44.0));
    }

    #[test]
    fn a_tiny_window_has_empty_rects_not_negative_ones() {
        let l = Layout::new(Rect::new(0.0, 0.0, 15.0, 20.0));
        assert_eq!((l.card.w, l.card.h), (0.0, 0.0));
        assert_eq!((l.strip.w, l.strip.h), (0.0, 0.0));
        assert_eq!((l.body.w, l.body.h), (0.0, 0.0));
        assert_eq!(l.band.h, 20.0);
    }

    /// The pane view at 1040 x 660 and width 248: the same on every chrome, the card under a title
    /// band over the terminal column.
    #[test]
    fn layout_pins_the_pane_view() {
        let win = Rect::new(0.0, 0.0, 1040.0, 660.0);
        for chrome in [MACOS_CHROME, LINUX_CHROME, WINDOWS_CHROME] {
            let view = pane::resolve(true, 248, win.w, chrome);
            let l = Layout::for_view(win, true, false, view);
            assert_eq!(l.card, Rect::new(248.0, 34.0, 782.0, 616.0));
            assert_eq!(l.body, Rect::new(258.0, 44.0, 762.0, 596.0));
            assert_eq!(l.band, Rect::new(248.0, 0.0, 792.0, 34.0));
            assert_eq!((l.strip.w, l.strip.h), (0.0, 0.0), "no strip");
            let pane = l.pane.expect("the pane");
            assert_eq!(pane.rect, Rect::new(0.0, 0.0, 248.0, 660.0));
            assert_eq!((l.overflow, l.inbox), (pane.menu, pane.bell));
            // The inbox button changes no rect of the pane view.
            assert_eq!(l, Layout::for_view(win, false, false, view));
            // The picker arrow moves `⋯` and the bell 16 px left, whatever else is shown, and
            // nothing else; the caption is the pane's, under the title band.
            let arrow = Layout::for_view(win, true, true, view);
            assert_eq!(arrow, Layout::for_view(win, false, true, view));
            let with = arrow.pane.expect("the pane");
            assert_eq!((arrow.overflow, arrow.inbox), (with.menu, with.bell));
            assert_eq!(
                with.menu.x,
                pane.menu.x - lune_ui::widgets::split_button::ARROW_WIDTH
            );
            assert_eq!(
                with.bell.x,
                pane.bell.x - lune_ui::widgets::split_button::ARROW_WIDTH
            );
            assert_eq!(
                (arrow.card, arrow.body, arrow.band),
                (l.card, l.body, l.band)
            );
            assert_eq!(pane.caption, Rect::new(0.0, 34.0, 248.0, 28.0));
        }
    }

    /// The pane view's title is centred on the card, never over the pane, 12 inside the card's
    /// edges, and where the app draws the caption buttons short of them.
    #[test]
    fn the_pane_views_title_is_centred_on_the_card() {
        let title = |window_w: f32, width: u32, chrome: Chrome| {
            let win = Rect::new(0.0, 0.0, window_w, 660.0);
            let l = Layout::for_view(
                win,
                false,
                false,
                pane::resolve(true, width, window_w, chrome),
            );
            let title = l.title.expect("the pane view's title");
            assert_eq!(title.x + title.w / 2.0, l.card.x + l.card.w / 2.0);
            assert_eq!((title.y, title.h), (l.band.y, l.band.h));
            assert!(title.x >= l.card.x + 12.0, "{title:?}");
            assert!(title.right() <= l.card.right() - 12.0, "{title:?}");
            if chrome.drawn_caption {
                // The caption buttons are three of 46 at the window's right.
                assert!(title.right() < window_w - 3.0 * 46.0, "{title:?}");
            }
            assert!(title.w > 0.0, "{title:?}");
            title
        };
        for chrome in [MACOS_CHROME, LINUX_CHROME] {
            assert_eq!(
                title(1040.0, 248, chrome),
                Rect::new(260.0, 0.0, 758.0, 34.0)
            );
        }
        assert_eq!(
            title(1040.0, 248, WINDOWS_CHROME),
            Rect::new(384.0, 0.0, 510.0, 34.0)
        );
        // The widest pane in the narrowest window that shows it, and a wide window.
        for chrome in [MACOS_CHROME, LINUX_CHROME, WINDOWS_CHROME] {
            for (window_w, width) in [(910.0, 420), (690.0, 200), (3840.0, 248), (911.0, 248)] {
                title(window_w, width, chrome);
            }
        }
        // The bar view centres its title on the window.
        assert_eq!(Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0)).title, None);
        // A window with no room for a card has an empty title, not a negative one.
        let tiny = Layout::for_view(
            Rect::new(0.0, 0.0, 20.0, 20.0),
            false,
            false,
            View::Pane {
                width: 248.0,
                drawn_caption: true,
            },
        );
        assert_eq!(tiny.title.map(|t| t.w), Some(0.0));
    }

    #[test]
    fn the_bar_view_is_todays_layout() {
        let win = Rect::new(0.0, 0.0, 1040.0, 660.0);
        for inbox in [false, true] {
            for arrow in [false, true] {
                assert_eq!(
                    Layout::for_view(win, inbox, arrow, View::Bar),
                    Layout::with_inbox(win, inbox)
                );
            }
        }
        assert_eq!(Layout::new(win).pane, None);
    }

    /// The grid `place()` sends to a session follows the view's body (D26): the pane takes columns
    /// and gives the strip's rows back.
    #[test]
    fn each_views_body_gives_the_grid_its_own_size() {
        let win = Rect::new(0.0, 0.0, 1040.0, 660.0);
        let grid = |view| {
            let body = Layout::for_view(win, false, false, view).body;
            let g = place_grid(body, metrics(8, 17, 1.0));
            (g.origin, g.cols, g.rows)
        };
        assert_eq!(grid(View::Bar), ((20.0, 76.0), 125, 33));
        for chrome in [MACOS_CHROME, WINDOWS_CHROME] {
            assert_eq!(
                grid(pane::resolve(true, 248, win.w, chrome)),
                ((258.0, 44.0), 95, 35)
            );
        }
        assert_eq!(
            grid(pane::resolve(true, 420, win.w, MACOS_CHROME)),
            ((430.0, 44.0), 73, 35)
        );
    }

    #[test]
    fn the_thumb_shows_only_with_scrollback() {
        let body = Rect::new(20.0, 44.0, 1000.0, 595.0);
        let none = ScrollView {
            viewport_top: 0,
            base_y: 0,
            total_lines: 35,
        };
        assert_eq!(scroll_thumb(body, 17.0, none), None);
        // 500 lines, 35 shown, scrolled to the bottom: the thumb is at the bottom of the track.
        let bottom = ScrollView {
            viewport_top: 465,
            base_y: 465,
            total_lines: 500,
        };
        let t = scroll_thumb(body, 17.0, bottom).expect("thumb");
        assert_eq!(t.w, scrollbar::THUMB);
        assert!((t.y + t.h - (body.y + body.h)).abs() < 1.0, "{t:?}");
        let top = ScrollView {
            viewport_top: 0,
            ..bottom
        };
        let t = scroll_thumb(body, 17.0, top).expect("thumb");
        assert!((t.y - body.y).abs() < 1.0, "{t:?}");
        assert!(t.h >= scrollbar::MIN_LENGTH);
    }

    #[test]
    fn auto_hide_shows_the_thumb_only_while_scrolled_up_or_dragged() {
        let up = ScrollView {
            viewport_top: 100,
            base_y: 465,
            total_lines: 500,
        };
        let bottom = ScrollView {
            viewport_top: 465,
            ..up
        };
        for (auto_hide, dragging) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(shown_scroll(None, auto_hide, dragging), None);
        }
        // Off: today's rule, the input unchanged.
        assert_eq!(shown_scroll(Some(up), false, false), Some(up));
        assert_eq!(shown_scroll(Some(bottom), false, false), Some(bottom));
        // On, not dragging: only while scrolled up.
        assert_eq!(shown_scroll(Some(up), true, false), Some(up));
        assert_eq!(shown_scroll(Some(bottom), true, false), None);
        // On, dragging: the input unchanged, even at the bottom.
        assert_eq!(shown_scroll(Some(up), true, true), Some(up));
        assert_eq!(shown_scroll(Some(bottom), true, true), Some(bottom));
        // No scrollback: the thumb path gives no rect either way.
        let body = Rect::new(20.0, 44.0, 1000.0, 595.0);
        let none = ScrollView {
            viewport_top: 0,
            base_y: 0,
            total_lines: 35,
        };
        let shown = shown_scroll(Some(none), true, false);
        assert_eq!(shown, None);
        assert_eq!(shown_scroll(Some(none), false, false), Some(none));
        assert_eq!(scroll_thumb(body, 17.0, none), None);
        // A hidden thumb is not grabbed: the hit test sees no scroll at the bottom.
        let t = scroll_thumb(body, 17.0, bottom).expect("thumb");
        let pos = (t.x + 1.0, t.y + t.h / 2.0);
        assert!(thumb_hit(body, 17.0, bottom, pos));
        assert!(
            !shown_scroll(Some(bottom), true, false).is_some_and(|s| thumb_hit(body, 17.0, s, pos))
        );
    }

    #[test]
    fn dragging_the_thumb_scrolls_in_whole_lines_and_carries_the_rest() {
        let body = Rect::new(20.0, 44.0, 1000.0, 595.0);
        let scroll = ScrollView {
            viewport_top: 100,
            base_y: 465,
            total_lines: 500,
        };
        let g = scroll_geometry(body, 17.0, scroll).expect("bar");
        // A full travel is the whole range: base_y lines.
        let mut drag = ThumbDrag::start(100.0);
        let all = drag.moved(100.0 + g.travel as f32, body, 17.0, scroll);
        assert!((all - 465).abs() <= 1, "{all}");
        // Up is negative; small moves add up without losing the remainder.
        let mut drag = ThumbDrag::start(300.0);
        assert!(drag.moved(290.0, body, 17.0, scroll) < 0);
        let mut drag = ThumbDrag::start(300.0);
        let per_px = 465.0 / g.travel;
        let mut total = 0;
        for i in 1..=200 {
            total += drag.moved(300.0 + i as f32 * 0.1, body, 17.0, scroll);
        }
        let want = (20.0 * per_px).floor() as i64;
        assert!(
            (total - want).abs() <= 1,
            "total {total}, want about {want}"
        );
        // No bar, no scroll.
        let none = ScrollView {
            base_y: 0,
            ..scroll
        };
        assert_eq!(ThumbDrag::start(0.0).moved(50.0, body, 17.0, none), 0);
    }

    #[test]
    fn a_press_grabs_the_thumb_a_little_outside_its_6_px() {
        let body = Rect::new(20.0, 44.0, 1000.0, 595.0);
        let scroll = ScrollView {
            viewport_top: 0,
            base_y: 465,
            total_lines: 500,
        };
        let t = scroll_thumb(body, 17.0, scroll).expect("thumb");
        let mid = t.y + t.h / 2.0;
        assert!(thumb_hit(body, 17.0, scroll, (t.x + 1.0, mid)));
        assert!(thumb_hit(body, 17.0, scroll, (t.x - 2.0, mid)));
        assert!(!thumb_hit(body, 17.0, scroll, (t.x - 10.0, mid)));
        assert!(!thumb_hit(body, 17.0, scroll, (t.x + 1.0, t.y + t.h + 5.0)));
        let none = ScrollView {
            base_y: 0,
            ..scroll
        };
        assert!(!thumb_hit(body, 17.0, none, (t.x + 1.0, mid)));
    }

    #[test]
    fn the_caption_buttons_and_the_band_map_to_window_commands() {
        assert_eq!(
            caption_command(CaptionButton::Minimize),
            WindowCommand::Minimize
        );
        assert_eq!(
            caption_command(CaptionButton::Maximize),
            WindowCommand::ToggleMaximize
        );
        assert_eq!(caption_command(CaptionButton::Close), WindowCommand::Close);
        let drawn = Chrome {
            drawn_caption: true,
            title_inset: 146.0,
            band_double_click: true,
            native_lights: false,
        };
        let native = Chrome {
            drawn_caption: false,
            band_double_click: false,
            ..drawn
        };
        let mac = Chrome {
            drawn_caption: false,
            ..drawn
        };
        let max = || Some(WindowCommand::ToggleMaximize);
        let min = || Some(WindowCommand::Minimize);
        let drag = Some(WindowCommand::DragMove);
        assert_eq!(band_command(1, drawn, max), drag);
        assert_eq!(band_command(2, drawn, max), max());
        assert_eq!(band_command(3, drawn, max), drag, "a third press drags");
        assert_eq!(band_command(2, native, max), drag);
        assert_eq!(band_command(1, mac, min), drag);
        assert_eq!(band_command(2, mac, min), min());
        assert_eq!(band_command(2, mac, || None), None);
    }

    /// One toolkit frame of the shell at 1040 x 660, scale 1, no GPU: what `draw` asks of the window.
    fn frame(
        store: &mut UiStore,
        text: &mut TextCache,
        events: Vec<Event>,
        chrome: Chrome,
        maximized: bool,
    ) -> ShellOut {
        frame_with(store, text, events, chrome, maximized, &[TAB_A, TAB_B])
    }

    const TAB_A: StripTab<'static> = StripTab {
        id: 1,
        title: "zsh",
        progress: None,
        attention: false,
        profile: None,
    };
    const TAB_B: StripTab<'static> = StripTab {
        id: 2,
        title: "cargo build",
        progress: None,
        attention: false,
        profile: None,
    };

    fn frame_with(
        store: &mut UiStore,
        text: &mut TextCache,
        events: Vec<Event>,
        chrome: Chrome,
        maximized: bool,
        tabs: &[StripTab<'_>],
    ) -> ShellOut {
        frame_tree(store, text, events, chrome, maximized, tabs).0
    }

    /// `frame_with`, and the frame's semantic tree too.
    fn frame_tree(
        store: &mut UiStore,
        text: &mut TextCache,
        events: Vec<Event>,
        chrome: Chrome,
        maximized: bool,
        tabs: &[StripTab<'_>],
    ) -> (ShellOut, String) {
        let input = RawInput {
            size: (1040.0, 660.0),
            scale: 1.0,
            time: Duration::ZERO,
            focused: true,
            events,
        };
        let (strings, shortcuts) = (StringTable::default(), Shortcuts::default());
        let config = FrameConfig {
            theme: THEME,
            tier: MotionTier::Off,
            busy_cadence: Cadence::BUSY,
            strings: &strings,
            arg_format: &DisplayFormat,
            keymap: keymap(),
            shortcuts: &shortcuts,
        };
        let view = ShellView {
            title: None,
            profile: None,
            maximized,
            focused: true,
            scroll: None,
            cell_h: 17.0,
            chrome,
            view: View::Bar,
            show_pane_button: false,
            pane_button_name: "Pane",
            new_tab_arrow: None,
            pane_list: None,
            tabs,
            active_tab: tabs.first().map(|t| t.id),
            modal: None,
            toasts: None,
            page_open: false,
            busy: None,
            busy_tone: Tone::Neutral,
            overflow_name: "More",
            inbox_button: None,
            header_tint: HEADER_TINT,
            fading_slots: 0,
        };
        let mut ui = Ui::begin(store, &input, config, text);
        let out = draw(&mut ui, view);
        let (_, frame) = ui.finish();
        (out, format!("{:?}", frame.tree))
    }

    /// One frame with `toasts` drawn, at `ms` (tier Off: nothing animates), and what it handed back.
    fn toast_frame(
        store: &mut UiStore,
        text: &mut TextCache,
        toasts: &mut Toasts,
        ms: u64,
    ) -> ShellOut {
        let input = RawInput {
            size: (1040.0, 660.0),
            scale: 1.0,
            time: Duration::from_millis(ms),
            focused: true,
            events: Vec::new(),
        };
        let (strings, shortcuts) = (StringTable::default(), Shortcuts::default());
        let config = FrameConfig {
            theme: THEME,
            tier: MotionTier::Off,
            busy_cadence: Cadence::BUSY,
            strings: &strings,
            arg_format: &DisplayFormat,
            keymap: keymap(),
            shortcuts: &shortcuts,
        };
        let tabs = [TAB_A, TAB_B];
        let view = ShellView {
            title: None,
            profile: None,
            maximized: false,
            focused: true,
            scroll: None,
            cell_h: 17.0,
            chrome: HOST,
            view: View::Bar,
            show_pane_button: false,
            pane_button_name: "Pane",
            new_tab_arrow: None,
            pane_list: None,
            tabs: &tabs,
            active_tab: Some(1),
            modal: None,
            toasts: Some(toasts),
            page_open: false,
            busy: None,
            busy_tone: Tone::Neutral,
            overflow_name: "More",
            inbox_button: None,
            header_tint: HEADER_TINT,
            fading_slots: 0,
        };
        let mut ui = Ui::begin(store, &input, config, text);
        let out = draw(&mut ui, view);
        let _ = ui.finish();
        out
    }

    const TEXTS: NoticeTexts<'static> = NoticeTexts {
        go_to_tab: "Go to tab",
        dismiss: "Dismiss",
        now: "now",
    };

    /// The two update toasts carry their version, a Dismiss and one primary button with the id the
    /// app acts on; one drawn through a real frame is listed, in the card's corner.
    #[test]
    fn the_update_toasts_name_the_version_and_carry_their_button() {
        let strings = crate::strings::english();
        let accent = THEME.attention();
        for (kind, body, label, id) in [
            (
                UpdateToastKind::Available,
                "Luneterm 0.9.0 is available.",
                "Update",
                TOAST_UPDATE,
            ),
            (
                UpdateToastKind::Ready,
                "Luneterm 0.9.0 is ready. Restarting closes all shells.",
                "Restart to update",
                TOAST_RESTART,
            ),
        ] {
            let (spec, extras) = update_toast(kind, "0.9.0", &strings, accent);
            assert_eq!(spec.message, body);
            let actions: Vec<(&str, bool, u64)> = spec
                .actions
                .iter()
                .map(|a| (a.label.as_str(), a.primary, a.id))
                .collect();
            assert_eq!(
                actions,
                [("Dismiss", false, TOAST_DISMISS), (label, true, id)]
            );
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let mut toasts = Toasts::default();
            let toast = toasts.push_with(spec, extras, Duration::from_millis(1_000));
            toast_frame(&mut store, &mut text, &mut toasts, 1_100);
            let live = toasts.live();
            assert_eq!(live.len(), 1, "{kind:?} is drawn");
            assert_eq!(live[0].0, toast);
        }
    }

    /// A real `Toasts` through real frames: a notification toast is listed once drawn, sits in
    /// the card's corner 22 px in, leaves the list when its 6 s are up, and the slots follow.
    #[test]
    fn a_notice_toast_is_listed_when_drawn_sits_in_the_card_corner_and_leaves_with_its_timeout() {
        use crate::notices::{Admit, TOAST_LIFE, ToastSlots};
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut toasts = Toasts::default();
        let mut slots: ToastSlots<_, Rect> = ToastSlots::new();
        let (spec, extras) = notice_toast(
            "claude",
            "Claude Code",
            "Claude needs your permission to use Bash",
            &TEXTS,
            THEME.attention(),
            TOAST_LIFE,
        );
        let id = toasts.push_with(spec, extras, Duration::from_millis(1_000));
        slots.shown(id, 3, Duration::from_millis(1_000));
        // Not drawn yet: live for the toolkit, in no list, slot kept.
        assert!(toasts.is_live(id) && toasts.live().is_empty());
        assert!(
            slots
                .sync(toasts.live(), Duration::from_millis(1_010), |i| toasts
                    .is_live(i))
                .is_empty()
        );
        assert!(!slots.seen(id));

        let layout = Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0));
        let out = toast_frame(&mut store, &mut text, &mut toasts, 1_100);
        assert_eq!(out.toast, ToastResponse::default());
        let live = toasts.live().to_vec();
        assert_eq!(live.len(), 1, "one toast listed");
        assert_eq!(live[0].0, id);
        let r = live[0].1;
        assert!(
            (layout.card.right() - r.right() - TOAST_MARGIN).abs() <= 1.0
                && (layout.card.bottom() - r.bottom() - TOAST_MARGIN).abs() <= 1.0,
            "{r:?} in {:?}",
            layout.card
        );
        slots.sync(&live, Duration::from_millis(1_100), |i| toasts.is_live(i));
        assert!(slots.seen(id));
        // Still listed, same place, 400 ms later: armed.
        toast_frame(&mut store, &mut text, &mut toasts, 1_500);
        slots.sync(toasts.live(), Duration::from_millis(1_500), |i| {
            toasts.is_live(i)
        });
        assert_eq!(
            slots.press_target(id, Duration::from_millis(1_500)),
            Some(3)
        );
        assert_eq!(slots.press_target(id, Duration::from_millis(1_499)), None);
        // 6 s after the push the toast times out: the next frames drop it from the list.
        for ms in [6_900, 7_000, 7_500] {
            toast_frame(&mut store, &mut text, &mut toasts, ms);
        }
        assert!(toasts.live().is_empty(), "{:?}", toasts.live());
        assert!(!toasts.is_live(id));
        assert_eq!(
            slots.sync(toasts.live(), Duration::from_millis(7_500), |i| toasts
                .is_live(i)),
            [id]
        );
        // The P1 case: the tab's next message gets a toast again.
        assert_eq!(
            slots.admit(3, Duration::from_millis(7_600)),
            Admit::New { evict: None }
        );
    }

    #[test]
    fn a_tab_with_attention_is_cued_and_the_others_are_not() {
        let mut cued = TAB_B;
        cued.attention = true;
        let draw_tabs = |tabs: &[StripTab<'_>]| {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            frame_tree(&mut store, &mut text, Vec::new(), HOST, false, tabs).1
        };
        let plain = draw_tabs(&[TAB_A, TAB_B]);
        let with = draw_tabs(&[TAB_A, cued]);
        assert!(!plain.contains("Needs attention"), "no tab is cued");
        assert_eq!(
            with.matches("Needs attention").count(),
            1,
            "only the cued tab"
        );
        // Both at once: a progress report and the cue are both passed (no app-side priority).
        let mut both = cued;
        both.progress = Some(Tone::Warn);
        assert_eq!(
            draw_tabs(&[TAB_A, both]).matches("Needs attention").count(),
            1
        );
    }

    fn button(pos: (f32, f32), pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        }
    }

    const BORDERLESS: Chrome = Chrome {
        drawn_caption: true,
        title_inset: 146.0,
        band_double_click: true,
        native_lights: false,
    };

    /// The chrome through a real `Ui` frame: the first frame registers the hit regions, later
    /// frames carry the input (the toolkit resolves input against the previous frame's regions).
    #[test]
    fn a_borderless_window_drags_by_the_band_and_maximizes_on_a_double_press() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut go = |events, maximized| {
            frame(&mut store, &mut text, events, BORDERLESS, maximized).commands
        };
        assert_eq!(go(vec![], false), vec![]);
        let at = (500.0, 17.0);
        assert_eq!(
            go(vec![button(at, true)], false),
            vec![WindowCommand::DragMove]
        );
        assert_eq!(go(vec![button(at, false)], false), vec![]);
        assert_eq!(
            go(vec![button(at, true)], false),
            vec![WindowCommand::ToggleMaximize]
        );
    }

    #[test]
    fn a_native_window_only_drags_by_the_band() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let native = Chrome {
            drawn_caption: false,
            band_double_click: false,
            ..BORDERLESS
        };
        let mut go = |events| frame(&mut store, &mut text, events, native, false).commands;
        go(vec![]);
        let at = (500.0, 17.0);
        for _ in 0..2 {
            assert_eq!(go(vec![button(at, true)]), vec![WindowCommand::DragMove]);
            go(vec![button(at, false)]);
        }
        // No resize edges and no caption buttons: a press at the corner is just the band.
        assert_eq!(
            go(vec![button((1030.0, 17.0), true)]),
            vec![WindowCommand::DragMove]
        );
    }

    #[test]
    fn the_caption_buttons_ask_for_minimize_maximize_and_close() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut go = |events| frame(&mut store, &mut text, events, BORDERLESS, false).commands;
        go(vec![]);
        // Three 46 px buttons along the top right: 902..948, 948..994 and 994..1040.
        for (x, want) in [
            (925.0, WindowCommand::Minimize),
            (971.0, WindowCommand::ToggleMaximize),
            (1017.0, WindowCommand::Close),
        ] {
            let press = go(vec![button((x, 17.0), true)]);
            assert!(!press.contains(&WindowCommand::DragMove), "{press:?}");
            assert_eq!(go(vec![button((x, 17.0), false)]), vec![want]);
        }
    }

    #[test]
    fn a_press_on_the_border_resizes_and_a_maximized_window_does_not() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut go = |events, maximized| {
            frame(&mut store, &mut text, events, BORDERLESS, maximized).commands
        };
        go(vec![], false);
        assert_eq!(
            go(vec![button((2.0, 300.0), true)], false),
            vec![WindowCommand::DragResize(ResizeEdge::West)]
        );
        go(vec![button((2.0, 300.0), false)], false);
        // The top border lies in the band: the resize wins over the band's drag.
        assert_eq!(
            go(vec![button((500.0, 2.0), true)], false),
            vec![WindowCommand::DragResize(ResizeEdge::North)]
        );
        go(vec![button((500.0, 2.0), false)], false);
        // Maximized: the same press on the left border asks for nothing.
        assert_eq!(go(vec![button((2.0, 300.0), true)], true), vec![]);
    }

    #[test]
    fn an_edge_press_is_a_primary_press_on_the_border() {
        let size = (1040.0, 660.0);
        let press = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::default(),
        };
        let on_edge = press((2.0, 300.0), PointerButton::Primary, true);
        assert_eq!(
            edge_press(std::slice::from_ref(&on_edge), size),
            Some(ResizeEdge::West)
        );
        assert_eq!(
            edge_press(
                &[press((1039.0, 659.0), PointerButton::Primary, true)],
                size
            ),
            Some(ResizeEdge::SouthEast)
        );
        // A release, a secondary press and a press inside the window are not edge presses.
        for e in [
            press((2.0, 300.0), PointerButton::Primary, false),
            press((2.0, 300.0), PointerButton::Secondary, true),
            press((500.0, 300.0), PointerButton::Primary, true),
            Event::PointerMoved { pos: (2.0, 300.0) },
        ] {
            assert_eq!(edge_press(&[e], size), None);
        }
        assert_eq!(resize_cursor(ResizeEdge::NorthWest), CursorIcon::NwseResize);
        assert_eq!(resize_cursor(ResizeEdge::South), CursorIcon::NsResize);
    }

    /// One frame of the shell at 1040 x 660 in `view`, with the inbox button and the page as
    /// given.
    #[derive(Clone, Copy)]
    struct PaneShell {
        chrome: Chrome,
        view: View,
        show_pane_button: bool,
        inbox: bool,
        page_open: bool,
        list: Option<&'static [PaneRow<'static>]>,
        busy: Option<BusyCue>,
        tier: MotionTier,
        maximized: bool,
        size: (f32, f32),
        /// A profile exists: the New Tab buttons have their arrows.
        arrow: bool,
    }

    impl PaneShell {
        fn pane(chrome: Chrome) -> PaneShell {
            PaneShell {
                chrome,
                view: pane::resolve(true, 248, 1040.0, chrome),
                show_pane_button: false,
                inbox: true,
                page_open: false,
                list: None,
                busy: None,
                tier: MotionTier::Off,
                maximized: false,
                size: (1040.0, 660.0),
                arrow: false,
            }
        }

        fn run(self, store: &mut UiStore, text: &mut TextCache, events: Vec<Event>) -> ShellOut {
            self.frame(store, text, events).0
        }

        /// A frame: what the shell reported and when it asks for the next one.
        fn frame(
            self,
            store: &mut UiStore,
            text: &mut TextCache,
            events: Vec<Event>,
        ) -> (ShellOut, Repaint) {
            let (out, output) = self.frame_output(store, text, events);
            (out, output.repaint)
        }

        /// A frame: what the shell reported and what the toolkit made of the frame (its
        /// semantic tree among it).
        fn frame_output(
            self,
            store: &mut UiStore,
            text: &mut TextCache,
            events: Vec<Event>,
        ) -> (ShellOut, lune_ui::input::FrameOutput) {
            let input = RawInput {
                size: self.size,
                scale: 1.0,
                time: Duration::ZERO,
                focused: true,
                events,
            };
            let (strings, shortcuts) = (StringTable::default(), Shortcuts::default());
            let config = FrameConfig {
                theme: THEME,
                tier: self.tier,
                busy_cadence: Cadence::BUSY,
                strings: &strings,
                arg_format: &DisplayFormat,
                keymap: keymap(),
                shortcuts: &shortcuts,
            };
            let tabs = [TAB_A, TAB_B];
            let view = ShellView {
                title: None,
                profile: None,
                maximized: self.maximized,
                focused: true,
                scroll: None,
                cell_h: 17.0,
                chrome: self.chrome,
                view: self.view,
                show_pane_button: self.show_pane_button,
                pane_button_name: "Pane",
                new_tab_arrow: self.arrow.then_some(NewTabArrow {
                    name: "New Tab in Profile",
                    open: false,
                }),
                pane_list: self.list.map(|rows| PaneList {
                    rows,
                    look: LookTheme::Luneterm,
                    reveal: false,
                }),
                tabs: &tabs,
                active_tab: Some(1),
                modal: None,
                toasts: None,
                page_open: self.page_open,
                busy: self.busy,
                busy_tone: Tone::Neutral,
                overflow_name: "More",
                inbox_button: self.inbox.then_some(InboxButton {
                    name: "Notifications",
                    unread: true,
                    ring: None,
                    open: false,
                }),
                header_tint: HEADER_TINT,
                fading_slots: 0,
            };
            let mut ui = Ui::begin(store, &input, config, text);
            let out = draw(&mut ui, view);
            let (_, output) = ui.finish();
            (out, output)
        }

        /// A press and a release at `at` after the pointer got there: what each reported.
        fn press(
            self,
            store: &mut UiStore,
            text: &mut TextCache,
            at: (f32, f32),
        ) -> (ShellOut, ShellOut) {
            self.run(store, text, vec![]);
            self.run(store, text, vec![Event::PointerMoved { pos: at }]);
            self.run(store, text, vec![]);
            let down = self.run(store, text, vec![button(at, true)]);
            let up = self.run(store, text, vec![button(at, false)]);
            (down, up)
        }
    }

    fn centre(r: Rect) -> (f32, f32) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    /// The pane view's drag regions: the header's empty part and the title band over the terminal
    /// column drag; no button and no edge zone does.
    #[test]
    fn the_pane_header_and_the_title_band_drag_the_window() {
        for chrome in [MACOS_CHROME, LINUX_CHROME, WINDOWS_CHROME] {
            let layout = Layout::for_view(
                Rect::new(0.0, 0.0, 1040.0, 660.0),
                true,
                false,
                PaneShell::pane(chrome).view,
            );
            let pane = layout.pane.expect("pane");
            let hide = pane::hide_button(&pane, chrome);
            // The header right of the hide button (to where that button once stood) and the band,
            // the title's place included.
            for at in [
                (hide.right() + 8.0, 17.0),
                (150.0, 17.0),
                (228.0, 17.0),
                (300.0, 17.0),
                (639.0, 17.0),
                (600.0, 31.0),
            ] {
                let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
                let (down, _) = PaneShell::pane(chrome).press(&mut store, &mut text, at);
                assert_eq!(down.commands, vec![WindowCommand::DragMove], "{at:?}");
                // The second press does what the band's double press does on this chrome.
                let again =
                    PaneShell::pane(chrome).run(&mut store, &mut text, vec![button(at, true)]);
                let double = if chrome.drawn_caption {
                    Some(WindowCommand::ToggleMaximize)
                } else {
                    crate::double_click::system_action()
                };
                let want: Vec<_> = band_command(2, chrome, || double).into_iter().collect();
                assert_eq!(again.commands, want, "{at:?}");
            }
            for at in [
                centre(hide),
                centre(layout.overflow),
                centre(layout.inbox),
                NEW_TAB_POINT,
                (245.0, 17.0),
                (245.0, 300.0),
                // The list area, the card and the body are no drag regions either.
                (100.0, 50.0),
                (100.0, 300.0),
                (600.0, 36.0),
                (600.0, 300.0),
            ] {
                let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
                let scene = PaneShell {
                    list: Some(TWO_ROWS),
                    ..PaneShell::pane(chrome)
                };
                let (down, up) = scene.press(&mut store, &mut text, at);
                assert!(
                    down.commands.is_empty() && up.commands.is_empty(),
                    "{at:?}: {:?} {:?}",
                    down.commands,
                    up.commands
                );
            }
        }
    }

    /// A point on the caption's New Tab button, with the bell or without it, with the picker
    /// arrow or without: its main part is 196..220 with the arrow and 212..236 without.
    const NEW_TAB_POINT: (f32, f32) = (216.0, 48.0);

    /// A list of two loose tabs.
    const TWO_ROWS: &[PaneRow<'static>] = &[
        PaneRow::Tab(TabRow {
            id: 7,
            title: "zsh",
            progress: None,
            unread: false,
            active: false,
            group: None,
            profile: None,
        }),
        PaneRow::Tab(TabRow {
            id: 8,
            title: "logs",
            progress: None,
            unread: false,
            active: false,
            group: None,
            profile: None,
        }),
    ];

    /// The caption's New Tab button asks for a tab, beside the bell or without it and over the
    /// settings page too (D31).
    #[test]
    fn the_panes_new_tab_button_asks_for_a_tab() {
        for chrome in [MACOS_CHROME, LINUX_CHROME, WINDOWS_CHROME] {
            for (inbox, page_open) in [(false, false), (true, false), (false, true), (true, true)] {
                let scene = PaneShell {
                    inbox,
                    page_open,
                    list: Some(TWO_ROWS),
                    ..PaneShell::pane(chrome)
                };
                let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
                let (down, up) = scene.press(&mut store, &mut text, NEW_TAB_POINT);
                assert!(down.pane_events.is_empty(), "{:?}", down.pane_events);
                assert_eq!(up.pane_events, [PaneEvent::NewTab], "{inbox} {page_open}");
                assert!(!up.pane_toggle && up.overflow.is_none() && !up.inbox_clicked);
                assert!(down.commands.is_empty() && up.commands.is_empty());
            }
        }
    }

    /// With a profile the strip's `+` is a split button: its main part is a plain new tab, its
    /// arrow asks for the picker at the arrow and opens no tab; without one the shell asks for
    /// neither.
    #[test]
    fn the_strips_arrow_asks_for_the_picker_and_its_plus_for_a_plain_tab() {
        let layout = Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0));
        let bar = |arrow| PaneShell {
            view: View::Bar,
            inbox: false,
            arrow,
            ..PaneShell::pane(LINUX_CHROME)
        };
        // Two tabs of 108 with a gap of 5 from the strip's left end at 231; the `+` is 20 wide,
        // 6 after them, and the arrow 14 after it.
        let plus = (layout.strip.x + 227.0 + 10.0, 50.0);
        let arrow = (layout.strip.x + 227.0 + 27.0, 50.0);
        for with in [true, false] {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let (_, up) = bar(with).press(&mut store, &mut text, plus);
            assert_eq!(up.tab_events, [TabEvent::New], "{with}");
            assert_eq!(up.strip_menu, None, "{with}");
        }
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let (down, up) = bar(true).press(&mut store, &mut text, arrow);
        let rect = up.strip_menu.expect("the arrow asked");
        assert!(rect.contains(arrow) && rect.w == 14.0, "{rect:?}");
        assert!(down.tab_events.is_empty() && up.tab_events.is_empty());
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let (down, up) = bar(false).press(&mut store, &mut text, arrow);
        assert_eq!((down.strip_menu, up.strip_menu), (None, None));
    }

    /// A right-click on the strip's `+` asks for the picker at the whole button, with or without a
    /// profile, and opens no tab; with one the arrow's right-click asks for the same (15.3).
    #[test]
    fn a_right_click_on_the_strips_plus_or_arrow_asks_for_the_picker() {
        let layout = Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0));
        let bar = |arrow| PaneShell {
            view: View::Bar,
            inbox: false,
            arrow,
            ..PaneShell::pane(LINUX_CHROME)
        };
        let plus = (layout.strip.x + 227.0 + 10.0, 50.0);
        let arrow = (layout.strip.x + 227.0 + 27.0, 50.0);
        let ask = |with, at| {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let mut run = |events| bar(with).run(&mut store, &mut text, events);
            run(vec![]);
            run(vec![Event::PointerMoved { pos: at }]);
            run(vec![]);
            let frames = [true, false].map(|pressed| {
                run(vec![Event::PointerButton {
                    pos: at,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::default(),
                }])
            });
            assert!(frames.iter().all(|f| f.tab_events.is_empty()), "{with}");
            let asked: Vec<Rect> = frames.iter().filter_map(|f| f.strip_menu).collect();
            asked
        };
        let bare = ask(false, plus);
        let [bare] = bare[..] else {
            panic!("{bare:?}");
        };
        assert!(bare.contains(plus) && bare.w == 20.0, "{bare:?}");
        for at in [plus, arrow] {
            let asked = ask(true, at);
            let [whole] = asked[..] else {
                panic!("{at:?}: {asked:?}");
            };
            assert_eq!((whole.x, whole.w), (bare.x, bare.w + 14.0), "{at:?}");
        }
        // Without a profile nothing stands where the arrow would.
        assert!(ask(false, arrow).is_empty());
    }

    /// A profile tab is given its mark: its tab is the mark and its gap wider, so the `+` stands
    /// 22 further right; a Default tab's strip is the one without profiles (15.2).
    #[test]
    fn a_profile_tab_in_the_strip_has_room_for_its_mark() {
        // Wide enough that the mark is not hidden by a tab's smallest width.
        const LONG: StripTab<'static> = StripTab {
            title: "cargo build --release --locked",
            ..TAB_B
        };
        let marked = StripTab {
            profile: Some(BandProfile {
                name: "Work",
                color: [0x4f, 0xb8, 0xb0, 0xFF],
            }),
            ..LONG
        };
        let layout = Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0));
        // Where the `+` stands: the first spot along the strip's row that answers a right-click.
        let plus_left = |second: StripTab<'static>| {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let mut run = |events| {
                frame_with(
                    &mut store,
                    &mut text,
                    events,
                    LINUX_CHROME,
                    false,
                    &[TAB_A, second],
                )
            };
            run(vec![]);
            let mut x = layout.strip.x;
            while x < layout.strip.right() {
                let at = (x, 50.0);
                run(vec![Event::PointerMoved { pos: at }]);
                let secondary = |pressed| Event::PointerButton {
                    pos: at,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::default(),
                };
                let down = run(vec![secondary(true)]).strip_menu;
                let up = run(vec![secondary(false)]).strip_menu;
                if let Some(rect) = down.or(up) {
                    return rect.x;
                }
                x += 4.0;
            }
            panic!("no `+` on the strip");
        };
        let moved = plus_left(marked) - plus_left(LONG);
        assert!((moved - 22.0).abs() < 0.01, "{moved}");
    }

    /// The pane caption's picker asks reach the app: a secondary click on the button with or
    /// without a profile, the arrow's click only with one.
    #[test]
    fn the_panes_caption_picker_asks_reach_the_app() {
        let scene = |arrow| PaneShell {
            inbox: false,
            list: Some(TWO_ROWS),
            arrow,
            ..PaneShell::pane(MACOS_CHROME)
        };
        // The button's whole rect, as its secondary click reports it.
        let whole = |with| {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let secondary = |pressed| Event::PointerButton {
                pos: NEW_TAB_POINT,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::default(),
            };
            let mut run = |events| scene(with).run(&mut store, &mut text, events);
            run(vec![]);
            run(vec![Event::PointerMoved { pos: NEW_TAB_POINT }]);
            run(vec![]);
            let asked: Vec<PaneEvent> = [true, false]
                .into_iter()
                .flat_map(|down| run(vec![secondary(down)]).pane_events)
                .collect();
            let [PaneEvent::ProfileMenu(at)] = asked[..] else {
                panic!("{with}: {asked:?}");
            };
            at
        };
        let (with, without) = (whole(true), whole(false));
        assert_eq!(
            (with.x, without.x, with.w),
            (196.0, 212.0, without.w + 16.0)
        );
        assert_eq!((with.right(), without.right()), (236.0, 236.0));
        // The arrow is the button's last 16: its click asks for the picker there, and without a
        // profile the same point is the plain button's: a new tab, no picker.
        let arrow = (with.right() - 8.0, NEW_TAB_POINT.1);
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let (down, up) = scene(true).press(&mut store, &mut text, arrow);
        assert!(down.pane_events.is_empty(), "{:?}", down.pane_events);
        let [PaneEvent::ProfileMenu(at)] = up.pane_events[..] else {
            panic!("{:?}", up.pane_events);
        };
        assert_eq!((at.w, at.right()), (16.0, with.right()));
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let (down, up) = scene(false).press(&mut store, &mut text, arrow);
        assert!(down.pane_events.is_empty());
        assert_eq!(up.pane_events, [PaneEvent::NewTab]);
    }

    /// A row dragged onto the caption's New Tab button and released there makes no tab: it drops
    /// at the top edge of the list, as anywhere on the caption (D6).
    #[test]
    fn a_drag_released_on_the_new_tab_button_makes_no_tab() {
        let scene = PaneShell {
            list: Some(TWO_ROWS),
            ..PaneShell::pane(MACOS_CHROME)
        };
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut go = |events| scene.run(&mut store, &mut text, events).pane_events;
        let moved = |pos| Event::PointerMoved { pos };
        // The second row, so that the top edge is another place than its own.
        let row = (100.0, 116.0);
        go(vec![]);
        go(vec![moved(row)]);
        go(vec![]);
        assert_eq!(go(vec![button(row, true)]), [PaneEvent::Activate(8)]);
        assert_eq!(go(vec![moved(NEW_TAB_POINT)]), [PaneEvent::Dragging]);
        assert_eq!(go(vec![]), [PaneEvent::Dragging]);
        assert_eq!(
            go(vec![button(NEW_TAB_POINT, false)]),
            [PaneEvent::Drop {
                item: DragItem::Tab(8),
                index: 0,
                group: None,
            }]
        );
        assert!(go(vec![]).is_empty());
    }

    /// A list of one loose tab.
    const ONE_ROW: &[PaneRow<'static>] = &[PaneRow::Tab(TabRow {
        id: 7,
        title: "zsh",
        progress: None,
        unread: false,
        active: false,
        group: None,
        profile: None,
    })];

    /// The tab list is the pane view's: in it a row reports itself, over the settings page too
    /// (D31), and the bar view draws none of it.
    #[test]
    fn the_tab_list_is_drawn_in_the_pane_view_only() {
        let at = (100.0, 78.0);
        for page_open in [false, true] {
            let scene = PaneShell {
                page_open,
                list: Some(ONE_ROW),
                ..PaneShell::pane(MACOS_CHROME)
            };
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let (down, up) = scene.press(&mut store, &mut text, at);
            assert_eq!(down.pane_events, [PaneEvent::Activate(7)], "{page_open}");
            assert!(up.pane_events.is_empty() && down.commands.is_empty());
            assert!(down.tab_events.is_empty());
        }
        let bar = PaneShell {
            view: View::Bar,
            list: Some(ONE_ROW),
            ..PaneShell::pane(MACOS_CHROME)
        };
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let (down, up) = bar.press(&mut store, &mut text, at);
        assert!(down.pane_events.is_empty() && up.pane_events.is_empty());
    }

    #[test]
    fn the_panes_buttons_report_what_they_are() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        for (chrome, page_open) in [MACOS_CHROME, LINUX_CHROME, WINDOWS_CHROME]
            .into_iter()
            .flat_map(|c| [(c, false), (c, true)])
        {
            let scene = PaneShell {
                page_open,
                ..PaneShell::pane(chrome)
            };
            let layout = Layout::for_view(
                Rect::new(0.0, 0.0, 1040.0, 660.0),
                true,
                scene.arrow,
                scene.view,
            );
            let pane = layout.pane.expect("pane");
            let (down, up) = scene.press(
                &mut store,
                &mut text,
                centre(pane::hide_button(&pane, chrome)),
            );
            assert!(up.pane_toggle && up.overflow.is_none() && !up.inbox_clicked);
            assert!(down.commands.is_empty() && up.commands.is_empty());
            let (_, up) = scene.press(&mut store, &mut text, centre(layout.overflow));
            assert_eq!(up.overflow, Some(layout.overflow), "page {page_open}");
            assert!(!up.pane_toggle);
            // The caption's bell works over the page too (D31).
            let (_, up) = scene.press(&mut store, &mut text, centre(layout.inbox));
            assert!(up.inbox_clicked && !up.pane_toggle, "page {page_open}");
            assert!(up.tab_events.is_empty() && up.tab_context.is_none());
        }
    }

    /// With the drawn caption buttons the band over the terminal column maximizes on a double
    /// press, the buttons work, and the window's edges resize as in the bar view.
    #[test]
    fn a_borderless_pane_view_keeps_the_caption_buttons_and_the_resize_edges() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let scene = PaneShell::pane(WINDOWS_CHROME);
        let go = |store: &mut UiStore, text: &mut TextCache, events| {
            scene.run(store, text, events).commands
        };
        go(&mut store, &mut text, vec![]);
        for at in [(600.0, 17.0), (150.0, 17.0)] {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            go(&mut store, &mut text, vec![]);
            assert_eq!(
                go(&mut store, &mut text, vec![button(at, true)]),
                vec![WindowCommand::DragMove]
            );
            go(&mut store, &mut text, vec![button(at, false)]);
            assert_eq!(
                go(&mut store, &mut text, vec![button(at, true)]),
                vec![WindowCommand::ToggleMaximize],
                "{at:?}"
            );
        }
        for (x, want) in [
            (925.0, WindowCommand::Minimize),
            (971.0, WindowCommand::ToggleMaximize),
            (1017.0, WindowCommand::Close),
        ] {
            let (down, up) = scene.press(&mut store, &mut text, (x, 17.0));
            assert!(!down.commands.contains(&WindowCommand::DragMove));
            assert_eq!(up.commands, vec![want]);
        }
        for (at, edge) in [
            ((2.0, 300.0), ResizeEdge::West),
            ((100.0, 2.0), ResizeEdge::North),
            ((245.0, 658.0), ResizeEdge::South),
        ] {
            let (down, _) = scene.press(&mut store, &mut text, at);
            assert_eq!(down.commands, vec![WindowCommand::DragResize(edge)]);
            let held = down.pane_edge.is_some_and(|e| e.held || e.started);
            assert!(!held, "{at:?}: the window's edge, not the pane's");
        }
    }

    /// Winit 0.30.13's Windows resize: the press at `at`; the OS loop, in which the app sees no
    /// pointer move; a frame at the window's new size; then the synthetic release at the last
    /// known position (or at where a late move put it). The press frame and the later ones.
    fn os_resize(
        scene: PaneShell,
        at: (f32, f32),
        size: (f32, f32),
        moved: Option<(f32, f32)>,
    ) -> (ShellOut, Vec<ShellOut>) {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        scene.run(&mut store, &mut text, vec![]);
        scene.run(&mut store, &mut text, vec![Event::PointerMoved { pos: at }]);
        scene.run(&mut store, &mut text, vec![]);
        let down = scene.run(&mut store, &mut text, vec![button(at, true)]);
        let resized = PaneShell { size, ..scene };
        let mut later = vec![resized.run(&mut store, &mut text, vec![])];
        let mut release = Vec::new();
        if let Some(to) = moved {
            release.push(Event::PointerMoved { pos: to });
        }
        release.push(button(moved.unwrap_or(at), false));
        later.push(resized.run(&mut store, &mut text, release));
        later.push(resized.run(&mut store, &mut text, vec![]));
        (down, later)
    }

    /// Nothing a widget of the shell reports.
    fn assert_no_widget_acted(out: &ShellOut, context: &str) {
        assert!(!out.pane_toggle, "{context}: pane toggle");
        assert_eq!(out.overflow, None, "{context}: overflow");
        assert!(!out.inbox_clicked, "{context}: inbox");
        assert!(out.tab_events.is_empty(), "{context}: {:?}", out.tab_events);
        assert!(out.tab_context.is_none(), "{context}: tab menu");
        assert!(
            out.pane_events.is_empty(),
            "{context}: {:?}",
            out.pane_events
        );
    }

    /// The press is the resize and nothing else, and no later release clicks anything.
    fn assert_only_resizes(
        scene: PaneShell,
        at: (f32, f32),
        edge: ResizeEdge,
        size: (f32, f32),
        moved: Option<(f32, f32)>,
    ) {
        let context = format!("{:?} press {at:?} moved {moved:?}", scene.view);
        let (down, later) = os_resize(scene, at, size, moved);
        assert_eq!(
            down.commands,
            vec![WindowCommand::DragResize(edge)],
            "{context}"
        );
        assert_no_widget_acted(&down, &context);
        for out in &later {
            assert_eq!(out.commands, vec![], "{context}");
            assert_no_widget_acted(out, &context);
        }
    }

    /// The borderless window in the bar view (with its show button) and in the pane view.
    fn borderless_views() -> [PaneShell; 2] {
        let pane = PaneShell::pane(WINDOWS_CHROME);
        let bar = PaneShell {
            view: View::Bar,
            show_pane_button: true,
            ..pane
        };
        [bar, pane]
    }

    /// Q22: a resize that starts over a widget in the window's edge zone clicks nothing when
    /// Windows ends its resize loop, the close button's corner included.
    #[test]
    fn a_resize_that_starts_over_a_widget_clicks_nothing() {
        use ResizeEdge::{East, North, NorthEast};
        let same = (1040.0, 660.0);
        for scene in borderless_views() {
            // The corner on Close, the window grown: with and without a move before the release.
            for moved in [None, Some((1059.0, 1.0))] {
                assert_only_resizes(scene, (1039.0, 1.0), NorthEast, (1060.0, 680.0), moved);
            }
            // Minimize and Maximize from the top edge, Close from the right one.
            for at in [(925.0, 2.0), (971.0, 2.0)] {
                assert_only_resizes(scene, at, North, (1040.0, 680.0), None);
            }
            assert_only_resizes(scene, (1037.0, 17.0), East, same, None);
            // The pane's hide button and the bar's show button (they share a place, from y = 5).
            let show = pane::show_button(Rect::new(0.0, 0.0, 1040.0, 660.0), WINDOWS_CHROME);
            for y in [2.0, 5.5] {
                assert_only_resizes(scene, (centre(show).0, y), North, (1040.0, 680.0), None);
            }
        }
    }

    /// Anywhere in the 6 px zone, in both views and with the settings page open.
    #[test]
    fn no_press_in_the_resize_zone_reaches_a_widget() {
        let size = (1040.0, 660.0);
        for scene in borderless_views() {
            for page_open in [false, true] {
                let scene = PaneShell { page_open, ..scene };
                let along = |len: u32| (0..len).step_by(13).map(|v| v as f32 + 0.5);
                let points = along(1040)
                    .flat_map(|x| [(x, 5.5), (x, 654.0)])
                    .chain(along(660).flat_map(|y| [(5.5, y), (1034.0, y)]))
                    .chain([(0.0, 0.0), (1039.5, 0.0), (0.0, 659.5), (1039.5, 659.5)]);
                for at in points {
                    let edge = edge_at(at, size.0, size.1).expect("in the zone");
                    assert_only_resizes(scene, at, edge, size, None);
                }
            }
        }
    }

    /// Outside the zone the widgets act as before; maximized or with native chrome there is no
    /// zone.
    #[test]
    fn the_resize_zone_ends_at_its_border_and_is_off_when_maximized_or_native() {
        for scene in borderless_views() {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            // One px below the zone, and one left of it.
            for at in [(1017.0, 6.0), (1033.5, 17.0)] {
                let (down, up) = scene.press(&mut store, &mut text, at);
                assert_eq!(down.commands, vec![], "{at:?}");
                assert_eq!(up.commands, vec![WindowCommand::Close], "{at:?}");
            }
            let maximized = PaneShell {
                maximized: true,
                ..scene
            };
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let (down, up) = maximized.press(&mut store, &mut text, (1039.0, 1.0));
            assert_eq!(down.commands, vec![]);
            assert_eq!(up.commands, vec![WindowCommand::Close]);
        }
        // macOS: the pane's hide button still answers where a borderless window has its zone.
        let mac = PaneShell::pane(MACOS_CHROME);
        let hide = pane::show_button(Rect::new(0.0, 0.0, 1040.0, 660.0), MACOS_CHROME);
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let (_, up) = mac.press(&mut store, &mut text, (centre(hide).0, 5.5));
        assert!(up.pane_toggle);
    }

    /// A drag of the pane's edge through real frames: the width follows the pointer, and the end
    /// of the drag asks for one save. A drag that wanders over the window's resize edge goes on.
    #[test]
    fn dragging_the_panes_edge_widens_it_and_saves_once() {
        for (chrome, y) in [(MACOS_CHROME, 300.0), (WINDOWS_CHROME, 659.0)] {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let scene = PaneShell::pane(chrome);
            let mut drag = None;
            let (mut width, mut saves) = (248u32, 0);
            let moved = |x, y| Event::PointerMoved { pos: (x, y) };
            let frames = [
                vec![],
                vec![moved(245.0, 300.0)],
                vec![],
                vec![button((245.0, 300.0), true)],
                vec![moved(275.0, 300.0)],
                vec![moved(345.0, y)],
                vec![],
                vec![button((345.0, y), false)],
                vec![],
            ];
            for events in frames {
                // The pane is where the width so far puts it.
                let scene = PaneShell {
                    view: pane::resolve(true, width, 1040.0, chrome),
                    ..scene
                };
                let out = scene.run(&mut store, &mut text, events);
                assert!(out.commands.is_empty(), "{:?}", out.commands);
                let step = pane::drag_step(&mut drag, out.pane_edge, width, 1040.0);
                width = step.width.unwrap_or(width);
                saves += usize::from(step.save);
            }
            assert_eq!((width, saves), (348, 1), "{chrome:?}");
            assert!(drag.is_none());
        }
    }

    /// The pane view asks for busy frames exactly while its card's cue runs: not with motion off,
    /// with nothing running or under the settings page.
    #[test]
    fn the_pane_view_asks_for_a_busy_frame_exactly_while_its_cue_runs() {
        let layout = Layout::for_view(
            Rect::new(0.0, 0.0, 1040.0, 660.0),
            false,
            false,
            PaneShell::pane(MACOS_CHROME).view,
        );
        let bar = Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0));
        let cues = [BusyCue::Sweep, BusyCue::Comet, BusyCue::Breath];
        for tier in [MotionTier::Full, MotionTier::Reduced, MotionTier::Off] {
            for busy in cues.map(Some).into_iter().chain([None]) {
                for page_open in [false, true] {
                    let treatment = match (busy, tier, page_open) {
                        (Some(cue), MotionTier::Full, false) => Some(cue),
                        (Some(_), MotionTier::Reduced, false) => Some(BusyCue::Breath),
                        _ => None,
                    };
                    let case = format!("{tier:?} {busy:?} page={page_open}");
                    assert_eq!(
                        pane_cue(&layout, page_open, busy, tier),
                        treatment,
                        "{case}"
                    );
                    // The bar view's strip draws its own.
                    assert_eq!(pane_cue(&bar, page_open, busy, tier), None, "{case}");
                    let scene = PaneShell {
                        busy,
                        tier,
                        page_open,
                        inbox: false,
                        ..PaneShell::pane(MACOS_CHROME)
                    };
                    let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
                    scene.frame(&mut store, &mut text, vec![]);
                    scene.frame(&mut store, &mut text, vec![]);
                    let (_, repaint) = scene.frame(&mut store, &mut text, vec![]);
                    if treatment.is_some() {
                        assert!(matches!(repaint, Repaint::At(_)), "{case}: {repaint:?}");
                    } else {
                        assert_eq!(repaint, Repaint::Idle, "{case}");
                    }
                }
            }
        }
    }

    /// The cue runs on the card's own rounded rect: a closed loop, half a stroke inside it.
    #[test]
    fn the_card_cues_loop_is_closed_and_just_inside_the_card() {
        for width in [200, 248, 420] {
            let win = Rect::new(0.0, 0.0, 1040.0, 660.0);
            let view = pane::resolve(true, width, win.w, MACOS_CHROME);
            let card = Layout::for_view(win, false, false, view).card;
            let pts = card_cue::outline(card);
            assert!(pts.len() > 8, "{}", pts.len());
            let ends = |axis: usize| {
                pts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
                    (lo.min(p[axis]), hi.max(p[axis]))
                })
            };
            let ((left, right), (top, bottom)) = (ends(0), ends(1));
            for (got, want) in [
                (left, card.x + 0.5),
                (right, card.right() - 0.5),
                (top, card.y + 0.5),
                (bottom, card.bottom() - 0.5),
            ] {
                assert!((got - want).abs() < 0.01, "{width}: {got} {want}");
            }
            // It ends where it began.
            let (first, last) = (pts[0], pts[pts.len() - 1]);
            let gap = (first[0] - last[0]).hypot(first[1] - last[1]);
            assert!(gap < 0.01, "{width}: {first:?} {last:?}");
        }
    }

    #[test]
    fn the_bar_views_show_button_toggles_and_does_not_drag() {
        for chrome in [MACOS_CHROME, WINDOWS_CHROME, LINUX_CHROME] {
            let at = centre(pane::show_button(
                Rect::new(0.0, 0.0, 1040.0, 660.0),
                chrome,
            ));
            let scene = PaneShell {
                chrome,
                view: View::Bar,
                show_pane_button: true,
                inbox: false,
                page_open: false,
                list: None,
                busy: None,
                tier: MotionTier::Off,
                maximized: false,
                size: (1040.0, 660.0),
                arrow: false,
            };
            for page_open in [false, true] {
                let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
                let scene = PaneShell { page_open, ..scene };
                let (down, up) = scene.press(&mut store, &mut text, at);
                assert!(down.commands.is_empty(), "{:?}", down.commands);
                assert!(up.pane_toggle);
                assert_eq!(up.pane_edge, None);
            }
            // Without the button (a narrow window) the same place is the band.
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let none = PaneShell {
                show_pane_button: false,
                ..scene
            };
            let (down, up) = none.press(&mut store, &mut text, at);
            assert_eq!(down.commands, vec![WindowCommand::DragMove]);
            assert!(!up.pane_toggle);
        }
    }

    /// From the pane's caption the inbox list opens downward, left edges aligned, over the
    /// terminal, with the picker arrow (which moves the bell) and without, anchored to the layout
    /// the frame itself drew with (`ShellOut::layout`).
    #[test]
    fn the_inbox_list_opens_downward_from_the_panes_caption() {
        let win = Rect::new(0.0, 0.0, 1040.0, 660.0);
        let mut places = Vec::new();
        for arrow in [false, true] {
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let scene = PaneShell {
                arrow,
                ..PaneShell::pane(MACOS_CHROME)
            };
            let layout = scene.run(&mut store, &mut text, vec![]).layout;
            assert_eq!(layout, Layout::for_view(win, true, arrow, scene.view));
            let input = RawInput {
                size: (1040.0, 660.0),
                scale: 1.0,
                time: Duration::ZERO,
                focused: true,
                events: vec![],
            };
            let (strings, shortcuts) = (StringTable::default(), Shortcuts::default());
            let config = FrameConfig {
                theme: THEME,
                tier: MotionTier::Off,
                busy_cadence: Cadence::BUSY,
                strings: &strings,
                arg_format: &DisplayFormat,
                keymap: keymap(),
                shortcuts: &shortcuts,
            };
            let rows = some_rows(3);
            let rows: Vec<_> = rows.iter().map(RowText::row).collect();
            let mut ui = Ui::begin(&mut store, &input, config, &mut text);
            let list = draw_inbox(
                &mut ui,
                &layout,
                &InboxList {
                    name: "Notifications",
                    title: "Notifications",
                    clear_all: "Clear all",
                    rows: &rows,
                },
            );
            let _ = ui.finish();
            assert_eq!(list.rect.x, layout.inbox.x, "{arrow}");
            assert_eq!(list.rect.y - layout.inbox.bottom(), INBOX_GAP, "{arrow}");
            assert!(
                list.rect.right() > layout.card.x,
                "over the terminal column"
            );
            assert!(list.rect.bottom() <= win.bottom());
            places.push(list.rect.x);
        }
        // The arrow moved the bell and the list with it.
        assert_eq!(
            places[0] - places[1],
            lune_ui::widgets::split_button::ARROW_WIDTH
        );
    }

    /// The caption's empty part, between its label and the bell, reaches no row and drags no
    /// window (D5); a row's place right under it is a row's.
    #[test]
    fn the_captions_empty_part_is_inert() {
        for arrow in [false, true] {
            let scene = PaneShell {
                arrow,
                list: Some(TWO_ROWS),
                ..PaneShell::pane(MACOS_CHROME)
            };
            let layout =
                Layout::for_view(Rect::new(0.0, 0.0, 1040.0, 660.0), true, arrow, scene.view);
            let pane = layout.pane.expect("pane");
            for x in [pane.label.right() + 1.0, pane.bell.x - 1.0] {
                let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
                let (down, up) = scene.press(&mut store, &mut text, (x, pane.caption.y + 14.0));
                assert!(
                    down.pane_events.is_empty() && up.pane_events.is_empty(),
                    "{x}"
                );
                assert!(down.commands.is_empty() && up.commands.is_empty(), "{x}");
                assert!(!up.pane_toggle && !up.inbox_clicked && up.overflow.is_none());
            }
            // A press where the first row stands, just under the caption, is the row's.
            let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
            let (down, _) = scene.press(&mut store, &mut text, (100.0, pane.list.y + 16.0));
            assert_eq!(down.pane_events, [PaneEvent::Activate(7)]);
        }
    }

    /// Tab from the hide button visits `⋯`, the bell and the New Tab button, in that order (D7:
    /// the New Tab button is registered before the list).
    #[test]
    fn tab_visits_the_captions_buttons_before_the_list() {
        let tab = |pressed| Event::Key {
            key: lune_ui::input::Key::Named(NamedKey::Tab),
            pressed,
            repeat: false,
            modifiers: Modifiers::default(),
        };
        let layout = Layout::for_view(
            Rect::new(0.0, 0.0, 1040.0, 660.0),
            true,
            false,
            PaneShell::pane(MACOS_CHROME).view,
        );
        let pane = layout.pane.expect("pane");
        let scene = PaneShell {
            list: Some(TWO_ROWS),
            ..PaneShell::pane(MACOS_CHROME)
        };
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        scene.run(&mut store, &mut text, vec![]);
        let mut focused = Vec::new();
        for _ in 0..5 {
            scene.run(&mut store, &mut text, vec![tab(true)]);
            let (_, output) = scene.frame_output(&mut store, &mut text, vec![tab(false)]);
            let nodes = output.tree.nodes;
            let on: Vec<_> = nodes
                .iter()
                .filter(|n| n.states.contains(State::Focused))
                .map(|n| n.bounds)
                .collect();
            assert_eq!(on.len(), 1, "{on:?}");
            focused.push(on[0]);
        }
        let hide = pane::hide_button(&pane, MACOS_CHROME);
        assert_eq!(
            &focused[..4],
            &[hide, pane.menu, pane.bell, pane.new_tab],
            "{focused:?}"
        );
        // The rows are drag regions, not tab stops (as before this change), so the New Tab button
        // is the last stop before the wrap.
        assert_eq!(focused[4], hide);
    }

    /// The strip's header: a press on empty space drags the window, a press on a tab activates it
    /// and does not drag.
    #[test]
    fn the_empty_strip_drags_the_window_and_a_tab_does_not() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut go = |events| frame(&mut store, &mut text, events, BORDERLESS, false);
        go(vec![]);
        go(vec![]);
        // Strip y is 34..66. Tab 1 is at x 10..118 (108 wide); far to the right is empty.
        let empty = (700.0, 50.0);
        // A real press follows a pointer move: the toolkit resolves what is under the pointer
        // from the frame before.
        go(vec![Event::PointerMoved { pos: empty }]);
        go(vec![]);
        let out = go(vec![button(empty, true)]);
        assert_eq!(out.commands, vec![WindowCommand::DragMove]);
        assert!(out.tab_events.is_empty(), "{:?}", out.tab_events);
        go(vec![button(empty, false)]);
        // Each press on empty space is a drag (the band is where a double press maximizes).
        let out = go(vec![button(empty, true)]);
        assert_eq!(out.commands, vec![WindowCommand::DragMove]);
        go(vec![button(empty, false)]);
        // The reserved right end drags too, beside the `⋯` button (998..1022).
        let out = go(vec![button((1026.0, 50.0), true)]);
        assert_eq!(out.commands, vec![WindowCommand::DragMove]);
        go(vec![button((1026.0, 50.0), false)]);
        // A press on the `⋯` button is the button's: it drags nothing, and the release asks for
        // the app menu at the button's rect.
        let more = (1010.0, 50.0);
        go(vec![Event::PointerMoved { pos: more }]);
        go(vec![]);
        let out = go(vec![button(more, true)]);
        assert!(out.commands.is_empty(), "{:?}", out.commands);
        let out = go(vec![button(more, false)]);
        assert_eq!(
            out.overflow,
            Some(Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0)).overflow)
        );
        go(vec![Event::PointerMoved { pos: (700.0, 50.0) }]);
        // A press on the second tab activates it; it must not also drag the window.
        let on_tab = (150.0, 50.0);
        go(vec![Event::PointerMoved { pos: on_tab }]);
        go(vec![]);
        let out = go(vec![button(on_tab, true)]);
        assert!(
            out.tab_events.contains(&TabEvent::Activate(TabKey(2))),
            "{:?}",
            out.tab_events
        );
        assert!(
            !out.commands.contains(&WindowCommand::DragMove),
            "{:?}",
            out.commands
        );
    }

    /// The traffic lights and the caption buttons live in the band, above the strip: nothing of
    /// the strip's header reaches into the band's rows.
    #[test]
    fn the_strip_stays_below_the_band_and_the_caption_buttons() {
        let l = Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0));
        assert!(l.strip.y >= l.band.bottom());
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut go = |events| frame(&mut store, &mut text, events, BORDERLESS, false);
        go(vec![]);
        go(vec![]);
        // A caption button press (band, top right) is the button's, not the header's.
        let press = go(vec![button((1017.0, 17.0), true)]);
        assert!(
            !press.commands.contains(&WindowCommand::DragMove),
            "{:?}",
            press.commands
        );
        assert_eq!(
            go(vec![button((1017.0, 17.0), false)]).commands,
            vec![WindowCommand::Close]
        );
    }

    #[test]
    fn the_new_tab_button_asks_for_a_tab() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut go = |events| frame(&mut store, &mut text, events, BORDERLESS, false);
        go(vec![]);
        go(vec![]);
        // The + button: 20 px, 6 px after the last tab (two tabs of 108 and a gap of 5 from x 10:
        // they end at 231), centred in its 32 px.
        let at = (10.0 + 108.0 + 5.0 + 108.0 + 6.0 + 10.0, 50.0);
        go(vec![Event::PointerMoved { pos: at }]);
        go(vec![]);
        let press = go(vec![button(at, true)]);
        assert!(
            press.commands.is_empty(),
            "no window drag from the + button: {:?}",
            press.commands
        );
        let out = go(vec![button(at, false)]);
        assert_eq!(out.tab_events, vec![TabEvent::New], "{:?}", out.tab_events);
        // The close glyph of the active tab (right end of tab 1: x 10..118, glyph 20 px, 8 from
        // the edge) closes, and is no drag either.
        let close = (118.0 - 8.0 - 10.0, 50.0);
        go(vec![Event::PointerMoved { pos: close }]);
        go(vec![]);
        let press = go(vec![button(close, true)]);
        assert!(
            press.commands.is_empty(),
            "no window drag from a close glyph: {:?}",
            press.commands
        );
        let out = go(vec![button(close, false)]);
        assert_eq!(
            out.tab_events,
            vec![TabEvent::Close(TabKey(1))],
            "{:?}",
            out.tab_events
        );
    }

    #[test]
    fn the_band_shows_the_app_name_alone_or_after_the_tab_label() {
        let theme = THEME;
        assert_eq!(band_title(None, None, &theme).runs.len(), 1);
        assert_eq!(band_title(None, None, &theme).runs[0].0, "Luneterm");
        let two = band_title(Some("zsh"), None, &theme);
        assert_eq!(two.runs.len(), 2);
        assert_eq!(two.runs[0].0, "zsh");
        assert_eq!(two.runs[1].0, "  \u{b7}  Luneterm");
    }

    #[test]
    fn a_profile_tabs_band_names_the_profile_in_its_colour_between_the_label_and_the_app() {
        let theme = THEME;
        let blue = [0x7a, 0xa2, 0xf7, 0xff];
        let profile = Some(BandProfile {
            name: "Work",
            color: blue,
        });
        let four = band_title(Some("zsh"), profile, &theme);
        let texts: Vec<&str> = four.runs.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(texts, ["zsh", "  \u{b7}  ", "Work", "  \u{b7}  Luneterm"]);
        let colours: Vec<_> = four.runs.iter().map(|r| r.1.color).collect();
        assert_eq!(
            colours,
            [
                theme.fg_secondary,
                theme.fg_tertiary,
                blue,
                theme.fg_tertiary
            ]
        );
        // The label keeps its medium weight, as in a Default tab.
        assert_eq!(
            four.runs[0].1,
            band_title(Some("zsh"), None, &theme).runs[0].1
        );
        // With no label of its own the profile leads.
        let two = band_title(None, profile, &theme);
        let texts: Vec<&str> = two.runs.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(texts, ["Work", "  \u{b7}  Luneterm"]);
        assert_eq!(two.runs[0].1.color, blue);
        // A Default tab is exactly today's.
        assert_eq!(band_title(Some("zsh"), None, &theme).runs.len(), 2);
    }

    // -------------------------------------------------------------------------- the inbox

    #[test]
    fn the_inbox_button_narrows_only_the_strip() {
        for win in [
            Rect::new(0.0, 0.0, 1040.0, 660.0),
            Rect::new(0.0, 0.0, 640.0, 400.0),
        ] {
            let (off, on) = (
                Layout::with_inbox(win, false),
                Layout::with_inbox(win, true),
            );
            assert_eq!(off, Layout::new(win), "hidden = today's layout");
            assert_eq!(
                on.body, off.body,
                "the terminal never resizes for the button"
            );
            assert_eq!(
                (on.band, on.card, on.overflow),
                (off.band, off.card, off.overflow)
            );
            assert_eq!(on.inbox, off.inbox);
            assert_eq!(on.strip.w, off.strip.w - (on.inbox.w + INBOX_GAP));
            assert_eq!(
                (on.strip.x, on.strip.y, on.strip.h),
                (off.strip.x, off.strip.y, off.strip.h)
            );
            // Same size as `⋯`, 4 px to its left, on its row.
            assert_eq!((on.inbox.w, on.inbox.h), (on.overflow.w, on.overflow.h));
            assert_eq!(on.overflow.x - on.inbox.right(), INBOX_GAP);
            assert_eq!(on.inbox.y, on.overflow.y);
            assert!(
                on.strip.right() <= on.inbox.x,
                "the strip stops before the button"
            );
        }
        // The first window: the exact numbers.
        let on = Layout::with_inbox(Rect::new(0.0, 0.0, 1040.0, 660.0), true);
        assert_eq!(on.inbox, Rect::new(970.0, 38.0, 24.0, 24.0));
        assert_eq!(on.strip, Rect::new(10.0, 34.0, 952.0, 32.0));
    }

    #[test]
    fn the_button_name_carries_the_count_and_is_plain_at_zero() {
        assert_eq!(inbox_button_name("Notifications", 0), "Notifications");
        assert_eq!(inbox_button_name("Notifications", 3), "Notifications (3)");
    }

    #[test]
    fn the_ring_swings_three_times_and_dies_out_in_one_second() {
        let ms = Duration::from_millis;
        assert_eq!(ring_angle(ms(0)), Some(0.0));
        // The first peak at a quarter of the first swing (83 ms): about 14 degrees times (1 - t).
        let peak = ring_angle(ms(83)).expect("inside the ring").to_degrees();
        let want = 14.0 * (1.0 - 0.083);
        assert!(peak > 0.0 && (peak - want).abs() < 1.0, "peak {peak}");
        // Three swings: the sign flips six times between 0 and 1000 ms.
        let flips = (1..1000u64)
            .map(|t| ring_angle(ms(t)).expect("inside the ring").signum())
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|w| w[0] != w[1])
            .count();
        assert_eq!(flips, 5, "five zero crossings inside the ring");
        // It shrinks to still, and is over at 1 s.
        let late = ring_angle(ms(999)).expect("inside the ring").to_degrees();
        assert!(late.abs() < 0.2, "late {late}");
        assert_eq!(ring_angle(ms(1000)), None);
        assert_eq!(ring_angle(ms(5000)), None);
    }

    #[test]
    fn a_ring_starts_with_no_ring_before_or_three_seconds_after_the_last() {
        let ms = Duration::from_millis;
        let t = ms(10_000);
        assert!(ring_due(None, t));
        assert!(!ring_due(Some(t), t));
        assert!(!ring_due(Some(t), t + ms(2999)));
        assert!(ring_due(Some(t), t + ms(3000)));
        // A clock that did not move forward never underflows.
        assert!(!ring_due(Some(t), ms(5)));
    }

    fn english() -> StringTable {
        crate::strings::english()
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn age_labels_are_now_minutes_hours_days() {
        let t = english();
        let label = |s: u64| age_label(&t, notices::age(secs(s)));
        assert_eq!(label(0), "now");
        assert_eq!(label(59), "now");
        assert_eq!(label(120), "2 min");
        assert_eq!(label(3600), "1 h");
        assert_eq!(label(3 * 86_400), "3 d");
    }

    /// D16: bell, titled message, untitled message; read rows end in "seen".
    #[test]
    fn rows_follow_d16() {
        let t = english();
        let mut inbox = Inbox::new();
        let now = secs(10_000);
        inbox.message(4, "Build finished".into(), String::new(), secs(6_400));
        inbox.message(3, String::new(), "Plain message".into(), secs(9_000));
        inbox.bell(2, 1, secs(9_500));
        inbox.bell(5, 2, secs(9_700));
        inbox.message(3, "Claude Code".into(), "Needs Bash".into(), secs(9_950));
        inbox.settle(Some(4), true, |_| true);
        let names =
            |id: u64| Some(["", "zsh", "cargo build", "claude", "colors"][id as usize].to_owned());
        let mut rows = inbox_rows(&inbox, now, &t, |id| match id {
            5 => Some("five".to_owned()),
            id => names(id),
        });
        let texts: Vec<_> = rows
            .drain(..)
            .map(|(tab, r)| (tab, r.title, r.age, r.body, r.meta, r.unread))
            .collect();
        let row = |tab, title: &str, age: &str, body: Option<&str>, meta: Option<&str>, unread| {
            (
                tab,
                title.to_owned(),
                age.to_owned(),
                body.map(str::to_owned),
                meta.map(str::to_owned),
                unread,
            )
        };
        assert_eq!(
            texts,
            vec![
                row(
                    3,
                    "Claude Code",
                    "now",
                    Some("Needs Bash"),
                    Some("claude"),
                    true
                ),
                row(5, "Bell \u{d7}2", "5 min", None, Some("five"), true),
                row(2, "Bell", "8 min", None, Some("cargo build"), true),
                // No title: the tab's name is the first line, no meta while unread.
                row(3, "claude", "16 min", Some("Plain message"), None, true),
                // Read: dimmed by the toolkit, meta ends in "seen".
                row(
                    4,
                    "Build finished",
                    "1 h",
                    None,
                    Some("colors \u{b7} seen"),
                    false
                ),
            ]
        );
        // A read row with no other meta: "seen" alone.
        let mut one = Inbox::new();
        one.message(3, String::new(), "Plain".into(), secs(1));
        one.settle(Some(3), true, |_| true);
        let rows = inbox_rows(&one, secs(2), &t, |_| Some("claude".to_owned()));
        assert_eq!(rows[0].1.meta.as_deref(), Some("seen"));
        assert!(!rows[0].1.unread);
        // The tab's name is read now (D17): a rename shows.
        let rows = inbox_rows(&one, secs(2), &t, |_| Some("renamed".to_owned()));
        assert_eq!(rows[0].1.title, "renamed");
    }

    /// One frame of the shell with the inbox button, and the list when `open`, at `ms`.
    fn inbox_frame(
        store: &mut UiStore,
        text: &mut TextCache,
        rows: &[MessageRow<'_>],
        open: bool,
        events: Vec<Event>,
        ms: u64,
    ) -> (ShellOut, Option<InboxOut>) {
        let button = InboxButton {
            name: "Notifications (3)",
            unread: true,
            ring: None,
            open,
        };
        let (out, inbox, _, _) =
            button_frame(store, text, rows, Some(button), events, ms, MotionTier::Off);
        (out, inbox)
    }

    /// One frame of the shell with `button` (the list is drawn when it is `open`), at `ms`, under
    /// motion tier `tier`; returns the frame's scene and output too.
    fn button_frame(
        store: &mut UiStore,
        text: &mut TextCache,
        rows: &[MessageRow<'_>],
        button: Option<InboxButton<'_>>,
        events: Vec<Event>,
        ms: u64,
        tier: MotionTier,
    ) -> (
        ShellOut,
        Option<InboxOut>,
        lune_ui::scene::Scene,
        lune_ui::input::FrameOutput,
    ) {
        let open = button.is_some_and(|b| b.open);
        let input = RawInput {
            size: (1040.0, 660.0),
            scale: 1.0,
            time: Duration::from_millis(ms),
            focused: true,
            events,
        };
        let (strings, shortcuts) = (StringTable::default(), Shortcuts::default());
        let config = FrameConfig {
            theme: THEME,
            tier,
            busy_cadence: Cadence::BUSY,
            strings: &strings,
            arg_format: &DisplayFormat,
            keymap: keymap(),
            shortcuts: &shortcuts,
        };
        let tabs = [TAB_A, TAB_B];
        let view = ShellView {
            title: None,
            profile: None,
            maximized: false,
            focused: true,
            scroll: None,
            cell_h: 17.0,
            chrome: HOST,
            view: View::Bar,
            show_pane_button: false,
            pane_button_name: "Pane",
            new_tab_arrow: None,
            pane_list: None,
            tabs: &tabs,
            active_tab: Some(1),
            modal: None,
            toasts: None,
            page_open: false,
            busy: None,
            busy_tone: Tone::Neutral,
            overflow_name: "More",
            inbox_button: button,
            header_tint: HEADER_TINT,
            fading_slots: 0,
        };
        let mut ui = Ui::begin(store, &input, config, text);
        let out = draw(&mut ui, view);
        let layout = Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0));
        let list = InboxList {
            name: "Notifications",
            title: "Notifications",
            clear_all: "Clear all",
            rows,
        };
        let inbox = open.then(|| draw_inbox(&mut ui, &layout, &list));
        let (scene, frame) = ui.finish();
        (out, inbox, scene, frame)
    }

    fn some_rows(n: usize) -> Vec<RowText> {
        (0..n)
            .map(|i| RowText {
                title: format!("Title {i}"),
                age: "now".to_owned(),
                body: Some(format!("Body {i}")),
                meta: Some("claude".to_owned()),
                unread: true,
            })
            .collect()
    }

    /// Real frames: the button toggles through `inbox_clicked`; the popover sits 4 px under the
    /// button with its right edge on the button's, 360 wide, as tall as its content up to the
    /// smaller of 480 and the body's height; a row press, Clear all, an outside press and
    /// Escape each report what they are.
    #[test]
    fn the_inbox_button_and_list_report_presses_and_sit_under_the_button() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let layout = Layout::new(Rect::new(0.0, 0.0, 1040.0, 660.0));
        let centre = |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
        // The first frame registers the regions; a press and release on the button click it.
        let go = |store: &mut UiStore, text: &mut TextCache, open, events, ms| {
            let rows = some_rows(3);
            let rows: Vec<_> = rows.iter().map(RowText::row).collect();
            inbox_frame(store, text, &rows, open, events, ms)
        };
        let (out, _) = go(&mut store, &mut text, false, vec![], 0);
        assert!(!out.inbox_clicked);
        go(
            &mut store,
            &mut text,
            false,
            vec![button(centre(layout.inbox), true)],
            10,
        );
        let (out, _) = go(
            &mut store,
            &mut text,
            false,
            vec![button(centre(layout.inbox), false)],
            20,
        );
        assert!(out.inbox_clicked, "a press on the button");

        // Open: geometry of the popover.
        let (_, list) = go(&mut store, &mut text, true, vec![], 100);
        let list = list.expect("the list is drawn");
        assert_eq!(list.rect.right(), layout.inbox.right());
        assert_eq!(list.rect.y - layout.inbox.bottom(), INBOX_GAP);
        assert_eq!(list.rect.w, INBOX_WIDTH);
        assert!(
            list.rect.h > HEADER_HEIGHT && list.rect.h < INBOX_MAX_HEIGHT,
            "{:?}",
            list.rect
        );
        assert!(list.dismissed.is_none() && list.clicked.is_none() && !list.clear_all);

        // A row press: the first row's middle.
        let row0 = (list.rect.x + 100.0, list.rect.y + HEADER_HEIGHT + 20.0);
        go(&mut store, &mut text, true, vec![button(row0, true)], 110);
        let (_, hit) = go(&mut store, &mut text, true, vec![button(row0, false)], 120);
        assert_eq!(hit.expect("list").clicked, Some(0));

        // Clear all, in the header's right end.
        let clear = (list.rect.right() - 40.0, list.rect.y + HEADER_HEIGHT / 2.0);
        go(&mut store, &mut text, true, vec![button(clear, true)], 130);
        let (_, hit) = go(&mut store, &mut text, true, vec![button(clear, false)], 140);
        assert!(hit.expect("list").clear_all);

        // A press outside closes it (and is not a click on anything).
        let outside = (300.0, 400.0);
        let (_, hit) = go(
            &mut store,
            &mut text,
            true,
            vec![button(outside, true)],
            150,
        );
        let hit = hit.expect("list");
        assert!(hit.dismissed.is_some(), "an outside press dismisses");
        assert!(hit.clicked.is_none() && !hit.clear_all);
    }

    #[test]
    fn the_list_is_as_tall_as_its_rows_up_to_the_cap_then_scrolls() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let many = some_rows(50);
        let rows: Vec<_> = many.iter().map(RowText::row).collect();
        let (_, list) = inbox_frame(&mut store, &mut text, &rows, true, vec![], 0);
        assert_eq!(list.expect("list").rect.h, INBOX_MAX_HEIGHT);
        // The body's height is the other cap.
        let few = some_rows(1);
        let rows: Vec<_> = few.iter().map(RowText::row).collect();
        let (_, list) = inbox_frame(&mut store, &mut text, &rows, true, vec![], 0);
        assert!(list.expect("list").rect.h < 120.0);
    }

    fn bell_button(unread: bool, ring: Option<Duration>) -> InboxButton<'static> {
        InboxButton {
            name: "Notifications (3)",
            unread,
            ring,
            open: false,
        }
    }

    /// Two warm frames (the second is the one judged), the button as given, tier and time as given.
    fn bell_frames(
        button: Option<InboxButton<'_>>,
        tier: MotionTier,
        ms: u64,
    ) -> (ShellOut, lune_ui::scene::Scene, lune_ui::input::FrameOutput) {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let _ = button_frame(&mut store, &mut text, &[], button, vec![], ms, tier);
        let (out, _, scene, frame) =
            button_frame(&mut store, &mut text, &[], button, vec![], ms, tier);
        (out, scene, frame)
    }

    fn texts_in(scene: &lune_ui::scene::Scene) -> usize {
        scene.in_order().iter().map(|l| l.texts.len()).sum()
    }

    /// No badge (D19): the button adds one text to the frame (its glyph), not a pill with a count;
    /// the accessible name still carries the count.
    #[test]
    fn the_bell_has_no_badge_and_its_name_keeps_the_count() {
        let tier = MotionTier::Full;
        let (_, hidden, _) = bell_frames(None, tier, 5000);
        let (_, shown, frame) = bell_frames(Some(bell_button(true, None)), tier, 5000);
        assert_eq!(texts_in(&shown), texts_in(&hidden) + 1);
        assert!(
            frame
                .tree
                .nodes
                .iter()
                .any(|n| n.name == "Notifications (3)"),
            "the count stays in the name"
        );
        // Read: the same one text, the same name.
        let (_, read, _) = bell_frames(Some(bell_button(false, None)), tier, 5000);
        assert_eq!(texts_in(&read), texts_in(&hidden) + 1);
    }

    /// The ring draws the swinging glyph over the button (one more text, the button's own glyph
    /// is empty) and asks for the next frame; at rest, read, past the ring and under Reduced or
    /// Off nothing is asked and the glyph is the button's own. The button's rect never moves.
    #[test]
    fn the_ring_asks_for_frames_only_while_it_runs_and_never_moves_the_button() {
        let ms = Duration::from_millis;
        let start = Some(ms(5000));
        let full = MotionTier::Full;
        let rest = bell_frames(Some(bell_button(true, None)), full, 5083);
        assert_eq!(
            rest.2.repaint,
            lune_ui::input::Repaint::Idle,
            "yellow at rest"
        );
        let ringing = bell_frames(Some(bell_button(true, start)), full, 5083);
        match ringing.2.repaint {
            lune_ui::input::Repaint::At(t) => assert!(t <= ms(5084), "asked for {t:?}"),
            other => panic!("a ringing bell asks for the next frame, got {other:?}"),
        }
        assert_eq!(texts_in(&ringing.1), texts_in(&rest.1), "one glyph, turned");
        assert_eq!(ringing.0.body, rest.0.body);
        let node = |f: &lune_ui::input::FrameOutput| {
            f.tree
                .nodes
                .iter()
                .find(|n| n.name == "Notifications (3)")
                .map(|n| n.bounds)
        };
        assert_eq!(node(&ringing.2), node(&rest.2));
        assert!(node(&rest.2).is_some());
        // Over (1 s after the start), read mid-ring, and the other tiers: nothing asked.
        for (button, tier, at) in [
            (bell_button(true, start), full, 6000),
            (bell_button(false, start), full, 5083),
            (bell_button(true, start), MotionTier::Reduced, 5083),
            (bell_button(true, start), MotionTier::Off, 5083),
        ] {
            let (_, _, frame) = bell_frames(Some(button), tier, at);
            assert_eq!(
                frame.repaint,
                lune_ui::input::Repaint::Idle,
                "{button:?} {tier:?} {at}"
            );
        }
    }

    // --------------------------------------------------------------------- the group dialogs

    /// One frame of the shell with `modal` over it, with the app's strings: its answer and tree.
    fn modal_frame(
        store: &mut UiStore,
        text: &mut TextCache,
        events: Vec<Event>,
        modal: Modal<'_>,
    ) -> (ModalOut, lune_ui::access::SemanticTree) {
        let input = RawInput {
            size: (1040.0, 660.0),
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
        let tabs = [TAB_A];
        let view = ShellView {
            title: None,
            profile: None,
            maximized: false,
            focused: true,
            scroll: None,
            cell_h: 17.0,
            chrome: HOST,
            view: View::Bar,
            show_pane_button: false,
            pane_button_name: "Pane",
            new_tab_arrow: None,
            pane_list: None,
            tabs: &tabs,
            active_tab: Some(1),
            modal: Some(modal),
            toasts: None,
            page_open: false,
            busy: None,
            busy_tone: Tone::Neutral,
            overflow_name: "More",
            inbox_button: None,
            header_tint: HEADER_TINT,
            fading_slots: 0,
        };
        let mut ui = Ui::begin(store, &input, config, text);
        let out = draw(&mut ui, view);
        let (_, frame) = ui.finish();
        (out.modal.expect("a dialog is drawn"), frame.tree)
    }

    /// The group editor held open over frames, as the app holds it.
    struct Editor {
        store: UiStore,
        text: TextCache,
        name: String,
        color: GroupColor,
        taken: Vec<String>,
        editing: bool,
    }

    impl Editor {
        fn new(editing: bool, name: &str, taken: &[&str]) -> Editor {
            let mut e = Editor {
                store: UiStore::default(),
                text: fonts::bundled_text_cache(),
                name: name.to_owned(),
                color: GroupColor::Grey,
                taken: taken.iter().map(|t| (*t).to_owned()).collect(),
                editing,
            };
            // As the app: the open focus, then the caret into the field.
            e.go(vec![], false);
            e.go(vec![], true);
            e.go(vec![], false);
            e
        }

        fn go(
            &mut self,
            events: Vec<Event>,
            focus: bool,
        ) -> (ModalOut, lune_ui::access::SemanticTree) {
            let modal = Modal::GroupEditor {
                editing: self.editing,
                text: &mut self.name,
                color: &mut self.color,
                taken: &self.taken,
                look: LookTheme::Luneterm,
                focus,
            };
            modal_frame(&mut self.store, &mut self.text, events, modal)
        }

        /// A click at the middle of the node called `name`, and the answer of the release.
        fn click(&mut self, name: &str) -> ModalOut {
            let (_, tree) = self.go(vec![], false);
            let b = tree
                .nodes
                .iter()
                .find(|n| n.name == name)
                .unwrap_or_else(|| panic!("no node {name}"))
                .bounds;
            let at = (b.x + b.w / 2.0, b.y + b.h / 2.0);
            self.go(vec![Event::PointerMoved { pos: at }], false);
            self.go(vec![button(at, true)], false);
            let out = self.go(vec![button(at, false)], false).0;
            self.go(vec![], false);
            out
        }

        fn key(&mut self, key: NamedKey) -> ModalOut {
            let events = [true, false]
                .map(|pressed| Event::Key {
                    key: lune_ui::input::Key::Named(key),
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::default(),
                })
                .to_vec();
            self.go(events, false).0
        }
    }

    const NOTHING: ModalOut = ModalOut {
        confirmed: false,
        cancelled: false,
    };

    #[test]
    fn the_editor_confirms_a_free_name_by_button_and_by_enter() {
        for (editing, label) in [(false, "Create"), (true, "Save")] {
            let mut e = Editor::new(editing, "api", &["infra"]);
            assert!(e.click(label).confirmed, "{label}");
            let mut e = Editor::new(editing, "api", &["infra"]);
            assert!(e.key(NamedKey::Enter).confirmed, "Enter, {label}");
            assert!(e.click("Cancel").cancelled);
        }
    }

    #[test]
    fn the_editor_takes_no_name_it_cannot_use() {
        let long = "x".repeat(crate::ctl::MAX_GROUP_CHARS + 1);
        for bad in ["", "infra", " api", "api ", "a\u{202e}b", &long] {
            let mut e = Editor::new(false, bad, &["infra"]);
            assert_eq!(e.click("Create"), NOTHING, "{bad:?}");
            assert_eq!(e.key(NamedKey::Enter), NOTHING, "Enter, {bad:?}");
            assert_eq!(e.name, bad, "never trimmed or cut");
            assert!(e.click("Cancel").cancelled, "{bad:?}");
        }
    }

    #[test]
    fn typing_makes_the_name_usable_and_the_confirm_button_follows() {
        let mut e = Editor::new(false, "infr", &["infra"]);
        let (out, _) = e.go(vec![Event::Text("a".to_owned())], false);
        assert_eq!((e.name.as_str(), out), ("infra", NOTHING));
        let (_, tree) = e.go(vec![], false);
        let create = tree
            .nodes
            .iter()
            .find(|n| n.name == "Create")
            .expect("button");
        assert!(create.states.contains(State::Disabled), "taken");
        e.go(vec![Event::Text("2".to_owned())], false);
        assert!(e.click("Create").confirmed);
        assert_eq!(e.name, "infra2");
    }

    #[test]
    fn the_hint_says_why_the_name_cannot_be_used_and_nothing_for_an_empty_one() {
        for (problem, key) in [
            (Some(NameProblem::Taken), Some("group.editor.taken")),
            (Some(NameProblem::TooLong), Some("group.editor.tooLong")),
            (Some(NameProblem::EdgeSpace), Some("group.editor.edgeSpace")),
            (Some(NameProblem::Control), Some("group.editor.control")),
            (Some(NameProblem::Empty), None),
            (None, None),
        ] {
            assert_eq!(name_hint(problem), key, "{problem:?}");
        }
        let table = english();
        assert!(
            table
                .tr("group.editor.tooLong")
                .contains(&crate::ctl::MAX_GROUP_CHARS.to_string())
        );
        for key in group_required_keys() {
            assert_ne!(table.tr(&key), key, "{key} has no text");
        }
    }

    #[test]
    fn the_swatches_are_nine_radios_and_a_press_or_a_key_picks_one() {
        let mut e = Editor::new(false, "api", &[]);
        let (_, tree) = e.go(vec![], false);
        let names: Vec<(&str, bool)> = tree
            .nodes
            .iter()
            .filter(|n| n.role == Role::Radio)
            .map(|n| (n.name.as_str(), n.states.contains(State::Checked)))
            .collect();
        assert_eq!(
            names,
            [
                ("Grey", true),
                ("Blue", false),
                ("Red", false),
                ("Yellow", false),
                ("Green", false),
                ("Pink", false),
                ("Purple", false),
                ("Cyan", false),
                ("Orange", false),
            ]
        );
        assert_eq!(e.click("Purple"), NOTHING, "a colour is no answer");
        assert_eq!(e.color, GroupColor::Purple);
        // Space and Enter on the focused swatch choose it and do not answer the dialog.
        assert_eq!(e.click("Red"), NOTHING);
        for key in [NamedKey::Space, NamedKey::Enter] {
            e.color = GroupColor::Grey;
            assert_eq!(e.key(key), NOTHING, "{key:?}");
            assert_eq!(e.color, GroupColor::Red, "{key:?}");
        }
        assert_eq!(e.name, "api", "the keys went to the swatch, not the field");
    }

    #[test]
    fn the_swatch_row_is_as_wide_as_nine_circles_and_eight_gaps() {
        let first = swatch_rect(0, 100.0, 10.0);
        let last = swatch_rect(8, 100.0, 10.0);
        assert_eq!(first, Rect::new(100.0, 10.0, SWATCH, SWATCH));
        assert_eq!(last.right() - first.x, 9.0 * SWATCH + 8.0 * SWATCH_GAP);
        // The rings of neighbours do not touch.
        const { assert!(2.0 * SWATCH_RING < SWATCH_GAP) };
    }

    #[test]
    fn the_close_question_has_the_checkbox_only_when_the_answer_may_be_remembered() {
        let (mut store, mut text) = (UiStore::default(), fonts::bundled_text_cache());
        let mut remember = false;
        let mut count = |dont_ask: Option<&mut bool>| {
            let modal = Modal::Confirm {
                title: "Close Group",
                message: "m",
                confirm: "Close",
                dont_ask,
            };
            let (_, tree) = modal_frame(&mut store, &mut text, vec![], modal);
            tree.nodes
                .iter()
                .filter(|n| n.role == Role::Checkbox)
                .count()
        };
        assert_eq!(count(Some(&mut remember)), 1);
        assert_eq!(count(None), 0);
    }

    #[test]
    fn the_close_group_message_counts_the_tabs_and_names_the_group() {
        let t = english();
        assert_eq!(
            close_group_message(&t, "api", 3),
            "Close the group \u{201c}api\u{201d} and its 3 tabs?"
        );
        assert_eq!(
            close_group_message(&t, "{1}", 1),
            "Close the group \u{201c}{1}\u{201d} and its tab?"
        );
    }
}
