//! The app: the event loop, the window, the frame loop and the tabs' session wiring (plan M9 steps
//! 4 and 6, M10 step 2).
//!
//! Composition follows the toolkit's gallery (`apps/gallery/src/window.rs`): the app owns the event
//! loop, the window, the GPU stack and the clock. The window is created hidden and shown after its
//! first frame. A frame is `Translator::take` → [`Renderer::draw`] → `OutputState::apply` →
//! `Clipboard::service` → present. Every frame ask (the frame's `Repaint`, the cursor blink, the
//! crossfade, input, a session's Update) goes through the frame pacer (`crate::pacing`), and the
//! loop's control flow is set from its deadline after every callback, so an idle window waits with
//! no timer.
//!
//! The terminal owns the keyboard (D4): key and IME events go to the active tab's session (through
//! the shortcut table and the key router) and never reach the toolkit's translator, so `Ui::begin`
//! cannot eat Tab or Escape; while a dialog is open they are the toolkit's instead. Modifier,
//! pointer, wheel, focus, resize and scale events always reach it. Each tab's session runs on its
//! own threads; this thread only sends commands and takes the Updates, one per tab per frame
//! (D1, D2).

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::event::{
    ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{UserAttentionType, Window, WindowId};

use lune_pty::PortablePtyBackend;
use lune_termview::{Cell, Cursor, CursorShape, Grid, SelectionRange, TermTheme};
use lune_ui::clipboard::Clipboard;
use lune_ui::gpu::{self, Gpu};
use lune_ui::input::{ClipboardRequest, OutputState, Repaint, Translator, WindowCommand, keymap};
use lune_ui::material::{self, Material};
use lune_ui::motion::Cadence;
use lune_ui::paint::Rect;
use lune_ui::strings::{DisplayFormat, StringTable};
use lune_ui::surface::{Acquired, SurfaceOptions, WindowSurface};
use lune_ui::widgets::menu::MenuPlace;
use lune_ui::widgets::popover::{PlaceAlign, Side};
use lune_ui::widgets::split_button;
use lune_ui::widgets::tab_strip::{TabEvent, TabKey};
use lune_ui::widgets::toast::{ToastId, ToastKind, ToastSpec, Toasts};
use lune_ui::widgets::tone::Tone;
use lune_ui::window::glass_attributes;
use lune_vt::{
    CursorStyle, MouseEncoding, MouseTracking, TerminalModifiers, TerminalMouseButton,
    TerminalMouseEvent, ViewportCursor,
};

use crate::ctl::handler::{
    self as control, Call, ControlTab, Ctx, Effect as ControlEffect, INPUT_HOLD, OpenSpec, Outcome,
};
use crate::ctl::server::{Reply, Server};
use crate::ctl::{self, Code};
use crate::cwd;
use crate::dump;
use crate::efficiency::{Controller, HostOs};
use crate::fade::{self, Fade};
use crate::fonts;
use crate::groups::{self, GroupColor, GroupId};
use crate::input::{
    AppCommand, AppShortcuts, ClickCounter, KeyRoute, MouseCtx, MouseState, PointerEvent, RouteCtx,
    WheelAction, WheelCtx, WheelState, key_input, mouse_to_terminal, pointer_event, route_key,
    selection_position, selection_scroll, terminal_mods, wheel, wheel_delta, wheel_report,
};
use crate::links::{self, open::OpenError};
use crate::menus::{
    self, GroupOp, MenuAction, MenuGroups, MenuKind, MenuModel, MenuProfiles, MenuStep, TabOp,
};
use crate::notices::{self, Admit, DrawnRows, Inbox, PressClock, TOAST_LIFE, ToastSlots, route};
use crate::pacing::{self, EventKind, Pacer, PresentAsk};
use crate::palettes;
use crate::pane::{self, PaneEdge, PaneEvent, PaneList, WidthDrag};
use crate::persist::{
    Persist, SaveGuard, Startup, Store, TabInfo, TabState, Workspace, restorable, restore_dirs,
    restore_layout, snapshot,
};
use crate::profile_form::ProfileForm;
use crate::profiles::blocks::{self, Item};
use crate::profiles::create::{self, Draft};
use crate::profiles::delete;
use crate::profiles::home::{self, Outcome as FileOutcome, RealPaths, Why};
use crate::profiles::{self, Choice, ProfileId, Profiles};
use crate::raise;
use crate::render::{
    Content, FadingGrid, InboxDraw, LinkTip, MenuDraw, MenusDraw, Placed, Renderer, cell_bg_alpha,
};
use crate::session::{
    Command, CopyResult, HostPalette, MAX_COPY_BYTES, Scroll, SelectCmd, Session, SessionConfig,
    UpdateModes, view_range,
};
use crate::settings::{Effect, Settings, effects};
use crate::settings_page::{
    self, PageState, PageView, ProfileAsk, ProfilesView, Section, UpdateAsk,
};
use crate::shell::UpdateToastKind;
use crate::shell::{
    self, HOST, InboxButton, InboxList, Modal, ModalOut, ScrollView, StripTab, TAB_CLOSABLE,
    ThumbDrag,
};
use crate::spawn::{
    self, Os, Outcomes, ProfileStart, ProgramFailure, ProgramSpec, Refused, SpawnFailure,
};
use crate::tabs::{
    ClosePlan, CwdCheck, CwdState, Message, Origin, PasteState, Tab, TabId, TabSet,
    confirm_message, plan_close,
};
use crate::title::DEFAULT_TITLE;
use crate::update::auto::{AutoCheck, ToastRule, keeps_restart_toast};
use crate::update::{self, Launch, UpdateState, Updater};

/// The window's first size and its minimum, logical px.
const WINDOW_SIZE: (f64, f64) = (1040.0, 660.0);
const WINDOW_MIN: (f64, f64) = (560.0, 360.0);
/// The cursor blink half-period (xterm.js and Lunegit's 600 ms).
const BLINK_PERIOD: Duration = Duration::from_millis(600);
/// The IME's composing text is drawn up to this many chars.
const MAX_PREEDIT_CHARS: usize = 256;
/// The dock or taskbar attention request is repeated at most this often (D13).
const BELL_INTERVAL: Duration = Duration::from_secs(2);
/// How long closing waits for the session's threads before the process leaves anyway.
const CLOSE_WAIT: Duration = Duration::from_millis(500);
/// The stand-in tab of the update toast in its slot table (a toast of no tab; real tab ids count
/// up from 1).
const UPDATE_SLOT_TAB: TabId = TabId::MAX;
/// How long quitting waits for the update worker once its operation is cancelled.
const UPDATE_WAIT: Duration = Duration::from_secs(1);

/// Events other threads post to the event loop.
#[derive(Debug)]
pub enum UserEvent {
    /// The session has an Update for the UI: draw a frame.
    Wake,
    /// The update worker's new state (update.rs).
    Update(UpdateState),
    /// The update worker handed the staged version to lunepack's runtime: quit through the
    /// normal path so the runtime can apply it.
    UpdateRestart,
    /// `LUNETERM_TRACE_SWITCH_AUTO`: switch to the next tab, as the shortcut does; posted at the
    /// instant it carries, so the trace sees how long the event loop took to get to it.
    TraceSwitch(Instant),
    /// A `luneterm ctl` request from the control listener (`ctl::handler::Bridge`), answered on
    /// this thread.
    Control(Call),
    /// The profile delete's worker: the commit, then the end (`profiles::delete`).
    ProfileDelete(delete::Message),
}

/// The cursor blink phase. It runs only while the window is focused and the cursor blinks; when it
/// does not run the cursor is on and no timer is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blink {
    on: bool,
    next: Option<Instant>,
}

impl Default for Blink {
    fn default() -> Self {
        Blink {
            on: true,
            next: None,
        }
    }
}

impl Blink {
    /// Whether the cursor is drawn now.
    pub fn on(&self) -> bool {
        self.on
    }

    /// Advances the phase to `now`. `active` is "focused and the cursor blinks". Returns when the
    /// next toggle is due, `None` while not active.
    pub fn tick(&mut self, now: Instant, active: bool) -> Option<Instant> {
        if !active {
            *self = Blink::default();
            return None;
        }
        match self.next {
            None => self.next = Some(now + BLINK_PERIOD),
            Some(due) if now >= due => {
                self.on = !self.on;
                self.next = Some(now + BLINK_PERIOD);
            }
            Some(_) => {}
        }
        self.next
    }
}

/// The earlier of two control flows: polling beats a deadline, a deadline beats waiting.
pub fn merge_flow(a: ControlFlow, b: ControlFlow) -> ControlFlow {
    match (a, b) {
        (ControlFlow::Poll, _) | (_, ControlFlow::Poll) => ControlFlow::Poll,
        (ControlFlow::WaitUntil(x), ControlFlow::WaitUntil(y)) => ControlFlow::WaitUntil(x.min(y)),
        (ControlFlow::WaitUntil(t), ControlFlow::Wait)
        | (ControlFlow::Wait, ControlFlow::WaitUntil(t)) => ControlFlow::WaitUntil(t),
        (ControlFlow::Wait, ControlFlow::Wait) => ControlFlow::Wait,
    }
}

/// The control flow after a callback (I1): the pacer's deadline (app time, from `start`) merged
/// with the app's own deadlines (`pending`); waiting while the window is hidden, where no frame
/// would replace a deadline and a `WaitUntil` in the past makes the loop spin (un-occlusion asks
/// a frame, which sets them again). Reads no clock.
pub fn settled_flow(
    deadline: Option<Duration>,
    pending: ControlFlow,
    occluded: bool,
    start: Instant,
) -> ControlFlow {
    if occluded {
        return ControlFlow::Wait;
    }
    let paced = deadline
        .and_then(|d| start.checked_add(d))
        .map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
    merge_flow(paced, pending)
}

/// Whether `flow` waits for a moment at or before `now`.
pub fn flow_due(flow: ControlFlow, now: Instant) -> bool {
    match flow {
        ControlFlow::Poll => true,
        ControlFlow::WaitUntil(t) => t <= now,
        ControlFlow::Wait => false,
    }
}

/// Rate-limits the bell's attention request (D13): while unfocused, at most one per 2 s; while
/// focused, none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BellLimiter {
    last: Option<Instant>,
}

impl BellLimiter {
    /// Whether a bell heard at `now` asks for attention.
    pub fn due(&mut self, now: Instant, focused: bool) -> bool {
        if focused
            || self
                .last
                .is_some_and(|l| now.saturating_duration_since(l) < BELL_INTERVAL)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// A message that earned a toast (D6): the tab it came from and its sanitised text. `pump` turns
/// them into toasts at its end (`show_notice_toasts`).
struct ToastCandidate {
    tab: TabId,
    title: String,
    body: String,
}

/// What `hear` found in one tab's Update.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Heard {
    /// A row was recorded: the bell, a dot or the list changed.
    recorded: bool,
    /// A bell or an accepted message wants the OS attention request (the limiter still decides).
    attention: bool,
}

/// Routes one tab's bells and messages through the D6 table into the inbox. `messages_on` is the
/// "Notifications from programs" setting: off, the messages change nothing at all; bells are not
/// affected. Message texts are already sanitised (`Tab::apply`). Toast candidates are appended to
/// `candidates`. Nothing here logs or formats text.
#[allow(clippy::too_many_arguments)]
fn hear(
    inbox: &mut Inbox,
    candidates: &mut Vec<ToastCandidate>,
    tab: TabId,
    bells: u32,
    messages: Vec<Message>,
    focused: bool,
    active: bool,
    messages_on: bool,
    now: Duration,
) -> Heard {
    let mut heard = Heard::default();
    if bells > 0 {
        let r = route(true, focused, active);
        if r.record {
            inbox.bell(tab, bells, now);
            heard.recorded = true;
        }
        heard.attention |= r.os_attention;
    }
    if messages_on {
        for m in messages {
            let r = route(false, focused, active);
            heard.attention |= r.os_attention;
            if r.record {
                inbox.message(tab, m.title.clone(), m.body.clone(), now);
                heard.recorded = true;
            }
            if r.toast {
                candidates.push(ToastCandidate {
                    tab,
                    title: m.title,
                    body: m.body,
                });
            }
        }
    }
    heard
}

/// The start of the bell's last ring after a tab's Update was heard (D19): a new ring begins at
/// `now` when a row was recorded in a focused window and the last ring began [`shell::RING_GAP`]
/// ago or more; an unfocused window never starts one, and arrivals inside the gap change nothing.
fn ring_after(
    last: Option<Duration>,
    recorded: bool,
    focused: bool,
    now: Duration,
) -> Option<Duration> {
    if recorded && focused && shell::ring_due(last, now) {
        Some(now)
    } else {
        last
    }
}

/// The ring the button is handed for a frame at `now`: the start of the last ring while anything is
/// unread, the window is focused and the ring has not run its [`shell::RING_LEN`] out.
fn ring_for_frame(
    start: Option<Duration>,
    unread: usize,
    focused: bool,
    now: Duration,
) -> Option<Duration> {
    start.filter(|s| unread > 0 && focused && now < *s + shell::RING_LEN)
}

/// Whether the inbox list is open after a frame: a press on the button toggles it; Escape, a
/// press outside, a focus loss (all `dismissed`), Clear all and a row press close it.
fn inbox_open_after(was_open: bool, clicked: bool, out: Option<&shell::InboxOut>) -> bool {
    if clicked {
        return !was_open;
    }
    match out {
        Some(o) if o.dismissed.is_some() || o.clear_all || o.clicked.is_some() => false,
        _ => was_open,
    }
}

/// Whether an Escape key event is the side pane's drag's (D24), so the toolkit gets it and
/// neither the terminal nor the settings page does: a fresh press while a drag is under way, and
/// that press's repeats and release. `held` remembers which the last press was.
fn drag_takes_escape(held: &mut bool, dragging: bool, pressed: bool, repeat: bool) -> bool {
    if pressed && !repeat {
        *held = dragging;
    }
    let takes = *held;
    if !pressed {
        *held = false;
    }
    takes
}

/// Keeps the inbox true against the tab set (D13): rows of closed tabs go, and while the window is
/// focused the active tab has nothing unread. One call covers every way the active tab changes or
/// a tab closes. Returns whether anything changed.
fn settle_inbox<T>(inbox: &mut Inbox, tabs: &TabSet<T>, focused: bool) -> bool {
    inbox.settle(tabs.active(), focused, |id| tabs.get(id).is_some())
}

/// Whether `pos` is inside one of `rects` (the toasts of the last drawn frame).
fn over_any(rects: &[Rect], pos: (f32, f32)) -> bool {
    rects.iter().any(|r| r.contains(pos))
}

/// Whether the pointer at `pos` is the terminal's: inside the body and under no toast. Every
/// pointer path into the terminal (press, move report, selection start, link hover, the context
/// menu, the wheel) asks this; a drag that began in the terminal does not (it keeps its capture
/// across a toast).
fn terminal_hit(body: Rect, toasts: &[Rect], pos: (f32, f32)) -> bool {
    body.contains(pos) && !over_any(toasts, pos)
}

/// The termview cursor of the engine's. A pending wrap puts the column one past the last; the cursor
/// stays on the last cell.
pub fn cursor_of(c: &ViewportCursor, cols: usize) -> Cursor {
    Cursor {
        row: c.y,
        col: c.x.min(cols.saturating_sub(1)),
        shape: match c.style {
            CursorStyle::Block => CursorShape::Block,
            CursorStyle::Underline => CursorShape::Underline,
            CursorStyle::Bar => CursorShape::Bar,
        },
        blink: c.blink,
        visible: c.visible,
    }
}

/// `base` with the session palette's colours (a child's OSC 4/10/11/12 sets and restores). Alpha is
/// the base's.
pub fn theme_with_palette(base: &TermTheme, palette: &HostPalette) -> TermTheme {
    let mut theme = base.clone();
    for (dst, src) in theme.palette.iter_mut().zip(&palette.ansi) {
        dst[..3].copy_from_slice(src);
    }
    theme.foreground[..3].copy_from_slice(&palette.foreground);
    theme.background[..3].copy_from_slice(&palette.background);
    theme.cursor[..3].copy_from_slice(&palette.cursor);
    theme
}

/// The grid that tells why no shell started (D12): the lines from the top-left, no cursor.
pub fn failure_grid(cols: usize, rows: usize, failure: &SpawnFailure) -> Grid {
    let mut grid = Grid::new(cols, rows);
    for (row, line) in spawn::failure_lines(failure).iter().enumerate() {
        for (col, c) in line.chars().enumerate() {
            let mut cell = Cell::default();
            cell.set_char(c);
            if !grid.set(row, col, cell) {
                break;
            }
        }
    }
    grid
}

/// Runs the app: a frame dump when `LUNETERM_DUMP_FRAMES` is set (this is the only place the
/// variable is read), otherwise the window.
/// `launch` is what `update::startup` found.
pub fn run(launch: Launch) -> ExitCode {
    if let Some(dir) = std::env::var_os("LUNETERM_DUMP_FRAMES").filter(|v| !v.is_empty()) {
        return dump::run(Path::new(&dir));
    }
    run_window(launch)
}

fn run_window(launch: Launch) -> ExitCode {
    // The present mode knob (this is the only place the variable is read); checked before
    // anything is built, a value that is not UTF-8 is as wrong as any other.
    let present = {
        let var = match std::env::var(pacing::PRESENT_VAR) {
            Ok(v) => Some(v),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => Some(String::new()),
        };
        match pacing::present_from_env(var.as_deref()) {
            Ok(ask) => ask.unwrap_or(pacing::DEFAULT_PRESENT),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(2);
            }
        }
    };
    let mut builder = EventLoop::<UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_activate_ignoring_other_apps(true);
    }
    let event_loop = match builder.build() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("event loop: {e}");
            return ExitCode::from(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    // The config directory: the platform's, or the one `LUNETERM_CONFIG_DIR` names (tests and
    // trial runs use it to leave the real one alone); found as `luneterm ctl` finds it.
    let dir = ctl::client::config_dir();
    let config_dir = dir.clone();
    let (persist, start) = match dir {
        Some(dir) => Persist::load(Store::new(dir)),
        None => (
            Persist::none(),
            Startup {
                settings: Settings::default(),
                workspace: None,
                profiles: Profiles::default(),
                notices: Vec::new(),
                save_view: false,
            },
        ),
    };
    let mut app = App::new(
        start.settings.clamped(),
        event_loop.create_proxy(),
        persist,
        start.workspace,
        start.profiles,
        start.notices,
        config_dir,
    );
    app.present = present;
    // The view this start decided (D23) is saved now, so that a later start, which finds the
    // files this one writes, does not decide again.
    if start.save_view {
        app.persist.save_settings(&app.settings);
    }
    // The update worker (none for a copy lunepack did not install); it touches the network only
    // when a check or download is asked for.
    app.health_pending = launch.pending();
    let update_proxy = event_loop.create_proxy();
    // The channel this copy follows: recorded in the settings on the first run of an installed
    // copy and on the first start after a setup file installed it, then kept whatever a later
    // pack's own config says (Q17, update::channel). Saved now: lunepack delivers the setup's
    // event only once.
    let settled = update::channel::settle(&launch, &app.settings.update_channel);
    if settled.rewrite
        && let Some(channel) = &settled.channel
    {
        app.settings.update_channel.clone_from(channel);
        app.persist.save_settings(&app.settings);
    }
    app.update = Updater::spawn(&launch, settled.channel, move |event| {
        let _ = update_proxy.send_event(match event {
            update::Event::State(state) => UserEvent::Update(state),
            update::Event::Restart => UserEvent::UpdateRestart,
        });
    });
    app.update_state = app.update.initial_state();
    app.sync_auto_check();
    app.ctl = start_control(
        app.config_dir.as_deref(),
        &app.instance,
        event_loop.create_proxy(),
    );
    // The tab-switch trace (this is the only place the variable is read).
    if std::env::var_os("LUNETERM_TRACE_SWITCH").is_some_and(|v| v == "1") {
        app.trace = Some(Box::default());
        // A switch every <ms>, posted from a thread of its own like a session's wake (measures
        // the loop's latency without a hand on the mouse). Only read while the trace is on.
        if let Some(v) = std::env::var_os("LUNETERM_TRACE_SWITCH_AUTO") {
            match v.to_str().and_then(|v| v.parse::<u64>().ok()) {
                Some(ms @ 200..=60_000) => {
                    let proxy = event_loop.create_proxy();
                    let _ = std::thread::Builder::new()
                        .name("luneterm-trace-switch".into())
                        .spawn(move || {
                            loop {
                                std::thread::sleep(Duration::from_millis(ms));
                                let at = Instant::now();
                                if proxy.send_event(UserEvent::TraceSwitch(at)).is_err() {
                                    return;
                                }
                            }
                        });
                }
                _ => eprintln!("luneterm: LUNETERM_TRACE_SWITCH_AUTO must be ms in 200..=60000"),
            }
        }
        // A synthetic left click into the window every <ms> (macOS), posted into the app's own
        // event queue from a thread: the known answer for the OS-timestamp ages (os_event.rs).
        if let Some(v) = std::env::var_os("LUNETERM_TRACE_SWITCH_CLICK") {
            match v.to_str().and_then(|v| v.parse::<u64>().ok()) {
                Some(ms @ 50..=60_000) => {
                    if let Some(t) = &mut app.trace {
                        t.click_every = Some(Duration::from_millis(ms));
                    }
                }
                _ => eprintln!("luneterm: LUNETERM_TRACE_SWITCH_CLICK must be ms in 50..=60000"),
            }
        }
    }
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("event loop: {e}");
        return ExitCode::from(1);
    }
    ExitCode::from(app.exit_code)
}

/// The control listener for this run (D19): it runs whatever the setting says (`ctl status`
/// answers when control is off). When it cannot run, one line says why (never a path) and the
/// app runs without it.
fn start_control(
    config_dir: Option<&Path>,
    instance: &str,
    proxy: EventLoopProxy<UserEvent>,
) -> Option<Server> {
    let off = |why: &dyn std::fmt::Display| {
        eprintln!("luneterm: tab control is unavailable for this run: {why}");
    };
    if instance.is_empty() {
        off(&"no instance token (the OS gave no randomness)");
        return None;
    }
    let Some(dir) = config_dir else {
        off(&"no config directory");
        return None;
    };
    let bridge =
        control::Bridge::new(move |call| proxy.send_event(UserEvent::Control(call)).is_ok());
    match Server::start(dir, instance, bridge) {
        Ok(server) => Some(server),
        Err(e) => {
            off(&e);
            None
        }
    }
}

/// Whether input typed, pasted or composed into `tab` at `now` goes through: not while a control
/// request's hold lasts (D9; dropped, not queued). Input that goes through is the tab's latest
/// (`tab list`'s `input_idle_ms`).
fn admit_input(hold_until: Option<Instant>, tab: Option<&mut Tab>, now: Instant) -> bool {
    if hold_until.is_some_and(|until| now < until) {
        return false;
    }
    if let Some(tab) = tab {
        tab.note_input(now);
    }
    true
}

/// Takes tab `id` out of the list. Whoever closes it (the user, its child's exit, `ctl`), a tab
/// that is gone shows no failed start any more, so it holds back no save (ledger 12).
fn take_tab(tabs: &mut TabSet<Tab>, guard: &mut SaveGuard, id: TabId) -> Option<Tab> {
    let tab = tabs.close(id)?;
    guard.tab_closed(id);
    Some(tab)
}

/// Only the active tab of a shown window is visible; a hidden session's Updates come at most
/// every 100 ms.
fn show_only_active(tabs: &mut TabSet<Tab>, occluded: bool) {
    let active = tabs.active();
    for (id, tab) in tabs.iter_mut() {
        if let Some(session) = &tab.session {
            session.set_visible(!occluded && Some(id) == active);
        }
    }
}

/// Adds the tab a `tab new` started, where [`control::place`] puts it, and tells its session what
/// its place means: a new session starts visible and, in a focused window, focused, which a tab
/// added behind the active one is not.
fn place_control_tab(
    tabs: &mut TabSet<Tab>,
    tab: Tab,
    spec: &OpenSpec,
    occluded: bool,
) -> (Reply, Vec<ControlEffect>) {
    let id = tabs.next_id();
    let placed = control::place(tabs, tab, spec);
    debug_assert!(tabs.get(id).is_some(), "the id its child was told");
    if tabs.active() != Some(id)
        && let Some(tab) = tabs.get_mut(id)
    {
        tab.set_focus(false);
    }
    show_only_active(tabs, occluded);
    placed
}

/// What a save keeps of each tab, in order ([`snapshot`] decides which are written).
fn tab_infos(tabs: &TabSet<Tab>) -> Vec<TabInfo> {
    tabs.iter()
        .map(|(id, t)| TabInfo {
            started: t.session.is_some(),
            launch_dir: t.launch_dir.clone(),
            live_dir: t
                .cwd
                .as_deref()
                .filter(|c| cwd::syntax(c).is_some())
                .map(str::to_owned),
            title: t.manual_name().map(str::to_owned),
            program: t.program,
            group: tabs.group_of(id).and_then(|g| tabs.group(g)).cloned(),
            profile: t.profile().map(|p| p.as_str().to_owned()),
        })
        .collect()
}

/// What `luneterm ctl` reads of a tab (`ctl::handler`): never its session or what it shows.
impl ControlTab for Tab {
    fn origin(&self) -> Origin {
        self.origin
    }
    fn title(&self) -> &str {
        self.strip_title()
    }
    fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }
    fn pid(&self) -> Option<u32> {
        self.pid
    }
    fn last_input(&self) -> Option<Instant> {
        self.last_input
    }
}

/// The window and what turns its events into frames and its frames into window actions.
struct Win {
    window: Arc<Window>,
    translator: Translator,
    output: OutputState,
    clipboard: Clipboard,
}

/// Everything built on one GPU device. The device can be lost: all of it is rebuilt together.
struct Stack {
    surface: WindowSurface,
    renderer: Renderer,
    /// The concrete present mode the surface was given (never an `Auto*` mode).
    mode: wgpu::PresentMode,
    /// The installed curated system fonts the font combo offers, found once from the text cache
    /// the renderer was built with.
    system_fonts: Vec<&'static str>,
}

impl Stack {
    fn build(
        event_loop: &ActiveEventLoop,
        window: &Arc<Window>,
        settings: &Settings,
        glass: bool,
        theme: &TermTheme,
        trace: bool,
        present: PresentAsk,
    ) -> Result<Stack, String> {
        let instance = gpu::instance(Some(Box::new(event_loop.owned_display_handle())));
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| format!("surface: {e}"))?;
        let gpu = pollster::block_on(Gpu::new(instance, Some(&surface)))?;
        let size = window.inner_size();
        let caps = surface.get_capabilities(&gpu.adapter).present_modes;
        let mode = pacing::resolve(present, &caps);
        let options = SurfaceOptions {
            present_mode: mode,
            frame_latency: 2,
            // `Auto` depth on a glass window: the 8-bit format of 0.6 on every OS (luneui-rs D330).
            ..SurfaceOptions::default()
        };
        let surface =
            WindowSurface::with_options(&gpu, surface, (size.width, size.height), options)?;
        // Mode names and a rate only: what was asked, what the surface lists and what it was
        // given, and the frame grid (D8).
        let hz = pacing::grid_hz(mode, refresh_mhz(window));
        eprintln!(
            "luneterm: present {mode:?} (asked {}), frames <= {hz}/s, caps {caps:?}",
            present.name()
        );
        let (text, _took) = fonts::text_cache();
        let system_fonts = fonts::system_fonts(&text);
        let mut renderer = Renderer::new(gpu, text, surface.format(), settings, glass);
        if renderer.term_theme() != theme {
            renderer.set_term_theme(theme.clone());
        }
        renderer.set_phase_trace(trace);
        Ok(Stack {
            surface,
            renderer,
            mode,
            system_fonts,
        })
    }
}

/// The refresh rate of the display `window` is on, in mHz, when the OS says.
fn refresh_mhz(window: &Window) -> Option<u32> {
    window
        .current_monitor()
        .and_then(|m| m.refresh_rate_millihertz())
}

/// Puts the OS material the settings ask for on `window`. Returns whether the window has glass
/// behind it; when it does not (Linux, or the OS refused) the theme is opaque.
fn apply_material(window: &Window, settings: &Settings) -> bool {
    let wanted = if shell::HOST_GLASS {
        settings.material()
    } else {
        Material::Opaque
    };
    if wanted.is_glass() {
        match material::apply(window, wanted) {
            Ok(()) => return true,
            Err(e) => eprintln!("glass: {e}; continuing opaque"),
        }
    }
    if let Err(e) = material::apply(window, Material::Opaque) {
        eprintln!("glass: {e}");
    }
    false
}

/// A dialog over the window. It takes the keyboard (the toolkit's, not the terminal's) and the
/// pointer until it is answered.
#[derive(Debug)]
enum ModalState {
    /// Close-confirm over `ids` (the tabs to close if confirmed).
    Confirm {
        ids: Vec<TabId>,
        message: String,
        dont_ask: bool,
    },
    /// Rename Tab. `frames` counts the frames drawn: the caret goes into the field on the second
    /// (the dialog's own open focus lands on the confirm button).
    Rename {
        id: TabId,
        text: String,
        frames: u32,
    },
    /// The group editor, for a new group or an open one. `frames` as for the rename dialog.
    GroupEditor {
        target: GroupTarget,
        text: String,
        color: GroupColor,
        frames: u32,
    },
    /// The New Profile dialog (step 9). `frames` as for the rename dialog.
    NewProfile { draft: Box<Draft>, frames: u32 },
    /// The one question before a profile is deleted (step 10): its title and text as asked.
    DeleteProfile {
        id: ProfileId,
        title: String,
        message: String,
    },
    /// The question before a group is closed: `ids` are the tabs it had when asked that are
    /// still in it, the ones the answer closes.
    CloseGroup {
        group: GroupId,
        ids: Vec<TabId>,
        message: String,
    },
}

/// What the group editor edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupTarget {
    /// A new group with a new tab in it.
    NewTab,
    /// A new group for this tab, which leaves its own.
    Tab(TabId),
    /// This open group: its name on Save, its colour as soon as it is picked.
    Edit(GroupId),
}

/// The profiles a restore batch has reconciled already (6.4a): restoring many tabs of one profile
/// brings its dotfiles in line once. Outside a batch every call is needed.
#[derive(Debug, Default)]
struct ReconcileBatch {
    seen: Option<HashSet<ProfileId>>,
}

impl ReconcileBatch {
    fn begin(&mut self) {
        self.seen = Some(HashSet::new());
    }

    fn end(&mut self) {
        self.seen = None;
    }

    /// Whether `id` is to be reconciled now: the first time in a batch, always outside one.
    fn needed(&mut self, id: &ProfileId) -> bool {
        match &mut self.seen {
            Some(seen) => seen.insert(id.clone()),
            None => true,
        }
    }
}

/// The two shortcut tables (with and without Copy) for `count` profiles (D14): the position keys
/// and the picker's chord are bound only while a profile exists.
fn shortcut_tables(macos: bool, count: usize) -> (AppShortcuts, AppShortcuts) {
    let with_copy = AppShortcuts::standard(macos).with_profiles(count);
    let without_copy = with_copy.without_copy();
    (with_copy, without_copy)
}

/// The OS window title: the active tab's label (the app's name when it has none), and for a tab in
/// a profile ` \u{b7} <profile name>` after it (D24).
fn os_title_of(label: Option<&str>, profile: Option<&str>) -> String {
    let label = label.unwrap_or(DEFAULT_TITLE);
    match profile {
        Some(name) => format!("{label} \u{b7} {name}"),
        None => label.to_owned(),
    }
}

/// Who asked for a new tab (D15): the profile it runs in follows from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NewTabSource {
    /// The app menu's and the terminal menu's New Tab.
    Menu,
    /// The New Tab shortcut.
    Shortcut,
    /// The tab strip's +.
    Strip,
    /// A group header's + in the side pane.
    GroupHeader,
    /// The group editor's confirm for a new group.
    GroupEditor,
    /// The side pane's caption button.
    PaneCaption,
    /// The restart after an update.
    UpdateRestart,
    /// Duplicate Tab.
    Duplicate,
}

#[cfg(test)]
impl NewTabSource {
    const ALL: [NewTabSource; 8] = [
        NewTabSource::Menu,
        NewTabSource::Shortcut,
        NewTabSource::Strip,
        NewTabSource::GroupHeader,
        NewTabSource::GroupEditor,
        NewTabSource::PaneCaption,
        NewTabSource::UpdateRestart,
        NewTabSource::Duplicate,
    ];
}

/// What applying an ask of the Profiles page needs of the app (11.4).
struct ProfileApply<'a> {
    profiles: &'a mut Profiles,
    outcomes: &'a mut HashMap<ProfileId, Outcomes>,
    /// Without one nothing is made on disk.
    config_dir: Option<&'a Path>,
    real: Option<&'a RealPaths>,
    os: Os,
    /// Writes the list.
    save: &'a dyn Fn(&Profiles),
    /// Shows a folder in the system's file manager.
    open: &'a dyn Fn(&Path) -> Result<(), OpenError>,
}

/// What an applied ask leaves for the app, which owns the window.
#[derive(Debug, PartialEq, Eq)]
enum AfterAsk {
    Nothing,
    /// The model or a file changed: a new frame.
    Changed,
    Select(Choice),
    NewDialog,
    /// Ask the one question before the delete (10.4).
    ConfirmDelete(ProfileId),
    RevealFailed,
}

/// One ask of the Profiles page (11.4). A profile that is not listed, or is being deleted, takes
/// none (11.3a). A sharing toggle updates the list, saves it, then prepares the profile's home
/// and brings its dotfiles in line at once, keeping what happened to each file.
fn apply_profile_ask(ask: &ProfileAsk, env: ProfileApply<'_>) -> AfterAsk {
    let ProfileApply {
        profiles,
        outcomes,
        config_dir,
        real,
        os,
        save,
        open,
    } = env;
    let target = match ask {
        ProfileAsk::Select(choice) => return AfterAsk::Select(choice.clone()),
        ProfileAsk::New => return AfterAsk::NewDialog,
        ProfileAsk::SetNewTab(None) => {
            profiles.set_new_tab(None);
            save(profiles);
            return AfterAsk::Changed;
        }
        ProfileAsk::SetNewTab(Some(id))
        | ProfileAsk::Rename(id, _)
        | ProfileAsk::Recolour(id, _)
        | ProfileAsk::SetShare(id, ..)
        | ProfileAsk::Reveal(id)
        | ProfileAsk::Delete(id) => id,
    };
    let Some(share) = profiles.usable(target).map(|p| p.share) else {
        return AfterAsk::Nothing;
    };
    let changed = match ask {
        ProfileAsk::Delete(id) => return AfterAsk::ConfirmDelete(id.clone()),
        ProfileAsk::Reveal(id) => {
            let shown = config_dir
                .and_then(|config| home::prepare(config, id).ok())
                .is_some_and(|dir| open(&dir).is_ok());
            return if shown {
                AfterAsk::Nothing
            } else {
                AfterAsk::RevealFailed
            };
        }
        ProfileAsk::Rename(id, name) => profiles.rename(id, name) == Ok(true),
        ProfileAsk::Recolour(id, color) => profiles.recolour(id, *color),
        ProfileAsk::SetNewTab(Some(id)) => profiles.set_new_tab(Some(id)),
        ProfileAsk::SetShare(id, row, on) => {
            let mut next = share;
            next.set(*row, *on);
            profiles.set_share(id, next)
        }
        ProfileAsk::Select(_) | ProfileAsk::New | ProfileAsk::SetNewTab(None) => false,
    };
    if !changed {
        return AfterAsk::Nothing;
    }
    save(profiles);
    if let ProfileAsk::SetShare(id, ..) = ask
        && let Some(config) = config_dir
        && let Some(share) = profiles.get(id).map(|p| p.share)
    {
        let done = match home::prepare(config, id) {
            Ok(dir) => home::reconcile(&dir, share, real, os),
            // The home cannot be made or checked: no file of it was changed.
            Err(_) => unwritten(os),
        };
        outcomes.insert(id.clone(), done);
    }
    AfterAsk::Changed
}

/// Every target of every item, none of them written: what the page says when the profile's home
/// cannot be prepared.
fn unwritten(os: Os) -> Outcomes {
    [Item::Shell, Item::Powershell, Item::Git]
        .into_iter()
        .flat_map(|item| blocks::targets(item, os))
        .map(|t| {
            let why = Why::Io(std::io::ErrorKind::Other);
            (*t, FileOutcome::Skipped(why))
        })
        .collect()
}

/// The commit of a delete takes the profile out of the list: a page that shows it selects the row
/// above (11.3a). `list` is as it was before the commit.
fn move_selection_on_commit(selected: &mut Choice, list: &Profiles, message: &delete::Message) {
    if let delete::Message::Committed(id) = message
        && *selected == Choice::Profile(id.clone())
    {
        *selected = settings_page::selection_after_removal(list, id);
    }
}

/// The profile a tab asked for by `source` runs in (D15): Duplicate keeps the active tab's
/// (`active`); every plain new tab takes the profile marked "Use for new tabs" while it is still
/// listed, else Default (`None`). A tab never changes profile, and a restored tab keeps its own.
fn profile_for_new_tab(
    source: NewTabSource,
    profiles: &Profiles,
    active: Option<&ProfileId>,
) -> Option<ProfileId> {
    match source {
        NewTabSource::Duplicate => active.cloned(),
        NewTabSource::Menu
        | NewTabSource::Shortcut
        | NewTabSource::Strip
        | NewTabSource::GroupHeader
        | NewTabSource::GroupEditor
        | NewTabSource::PaneCaption
        | NewTabSource::UpdateRestart => profiles.new_tab_profile(),
    }
}

/// Where a tab the user asked for goes (D22).
#[derive(Clone, PartialEq, Eq)]
enum NewTabPlace {
    /// Asked for from this tab (the active one, or the one a menu is about): after the last tab
    /// of its group, else at the end.
    From(Option<TabId>),
    /// After the last tab of this group.
    InGroup(GroupId),
    /// Into a new group of this name and colour.
    NewGroup { name: String, color: GroupColor },
}

/// Adds `item` where `place` says, active, and returns its id. A tab or group that is gone by now
/// puts it at the end, in no group; a new group's name that was taken meanwhile joins that group
/// and leaves its colour. A group the tab joins is expanded, so the side pane shows it.
fn place_new_tab<T>(tabs: &mut TabSet<T>, item: T, place: &NewTabPlace) -> TabId {
    let id = match place {
        NewTabPlace::From(reference) => tabs.insert_by_hand(item, *reference),
        NewTabPlace::InGroup(g) => {
            let last = tabs.members(*g).last().copied();
            tabs.insert_by_hand(item, last)
        }
        NewTabPlace::NewGroup { name, color } => {
            let id = tabs.push(item);
            let existed = tabs.group_named(name).is_some();
            let g = tabs.set_group(id, name);
            if !existed {
                tabs.recolor_group(g, *color);
            }
            id
        }
    };
    tabs.expand_for(id);
    id
}

/// The open group the editor of `target` edits.
fn edited_group(target: GroupTarget) -> Option<GroupId> {
    match target {
        GroupTarget::Edit(g) => Some(g),
        GroupTarget::NewTab | GroupTarget::Tab(_) => None,
    }
}

/// Why `text` cannot be saved by the editor of `target`.
fn editor_name_problem<T>(
    tabs: &TabSet<T>,
    target: GroupTarget,
    text: &str,
) -> Option<groups::NameProblem> {
    groups::name_problem(text, &other_group_names(tabs, edited_group(target)))
}

/// Gives group `g` the colour `color`; whether that changed it.
fn live_recolor<T>(tabs: &mut TabSet<T>, g: GroupId, color: GroupColor) -> bool {
    tabs.group(g).is_some_and(|group| group.color != color) && tabs.recolor_group(g, color)
}

/// Whether dialog `modal` has nothing left to act on. A close question forgets the tabs that are
/// gone (a close-group one also those that left the group, and says so in its message).
fn modal_is_moot<T>(
    tabs: &TabSet<T>,
    modal: &mut ModalState,
    strings: Option<&StringTable>,
) -> bool {
    match modal {
        ModalState::Rename { id, .. } => tabs.get(*id).is_none(),
        ModalState::Confirm { ids, .. } => {
            ids.retain(|id| tabs.get(*id).is_some());
            ids.is_empty()
        }
        ModalState::NewProfile { .. } | ModalState::DeleteProfile { .. } => false,
        ModalState::GroupEditor { target, .. } => match *target {
            GroupTarget::NewTab => false,
            GroupTarget::Tab(id) => tabs.get(id).is_none(),
            GroupTarget::Edit(g) => tabs.group(g).is_none(),
        },
        ModalState::CloseGroup {
            group,
            ids,
            message,
        } => {
            let before = ids.len();
            ids.retain(|id| tabs.group_of(*id) == Some(*group));
            if ids.len() != before
                && let Some((strings, open)) = strings.zip(tabs.group(*group))
            {
                *message = shell::close_group_message(strings, &open.name, ids.len());
            }
            ids.is_empty()
        }
    }
}

/// Whether the menu's tab or group is gone.
fn menu_is_moot<T>(tabs: &TabSet<T>, menu: &OpenMenu) -> bool {
    match (menu.tab, menu.kind) {
        (Some(id), _) => tabs.get(id).is_none(),
        (None, MenuKind::Group { .. }) => menu.groups.own.is_none_or(|g| tabs.group(g).is_none()),
        (None, MenuKind::NewTabPicker { .. }) => {
            menu.groups.own.is_some_and(|g| tabs.group(g).is_none())
        }
        _ => false,
    }
}

/// The names of the open groups, without `except`'s: what a typed name may not be.
fn other_group_names<T>(tabs: &TabSet<T>, except: Option<GroupId>) -> Vec<String> {
    tabs.groups()
        .filter(|(g, _)| Some(*g) != except)
        .map(|(_, group)| group.name.clone())
        .collect()
}

/// The groups as a menu about group `own` shows them.
fn menu_groups<T>(tabs: &TabSet<T>, own: Option<GroupId>) -> MenuGroups {
    MenuGroups {
        own,
        open: tabs
            .groups()
            .map(|(g, group)| (g, group.name.clone()))
            .collect(),
    }
}

/// The header menu of group `g` at `at`; `None` when there is no such group.
fn group_menu<T>(tabs: &TabSet<T>, g: GroupId, at: (f32, f32)) -> Option<OpenMenu> {
    let collapsed = tabs.group(g)?.collapsed;
    Some(OpenMenu {
        kind: MenuKind::Group { collapsed },
        place: MenuPlace::At(at),
        tab: None,
        groups: menu_groups(tabs, Some(g)),
        profiles: MenuProfiles::default(),
        sub: None,
        at_end: false,
    })
}

/// The New Tab picker at `place`: `pane` is the side pane's variant (opened from the caption or
/// from a card's `+`), `group` the card whose `+` asked, in whose group a pick opens the tab;
/// `at_end`: see [`OpenMenu::at_end`]. `None` when that group is gone.
fn picker_menu<T>(
    tabs: &TabSet<T>,
    profiles: &Profiles,
    pane: bool,
    place: MenuPlace,
    group: Option<GroupId>,
    at_end: bool,
) -> Option<OpenMenu> {
    if let Some(g) = group {
        tabs.group(g)?;
    }
    Some(OpenMenu {
        kind: MenuKind::NewTabPicker { pane },
        place,
        tab: None,
        groups: MenuGroups {
            own: group,
            open: Vec::new(),
        },
        profiles: MenuProfiles::of(profiles),
        sub: None,
        at_end,
    })
}

/// What a pick in an open menu runs. Every menu's picks go through here, so a row that opens a
/// tab leaves the settings page wherever its menu was opened (review F13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuPick {
    /// A group entry ([`menus::group_op`]): a group's menu, a card's picker.
    Group(GroupOp),
    /// A row of a tab's menu, about that tab.
    Tab(MenuAction, TabId),
    /// A row of the app menu or of a picker with no group: `App::run_menu_action`, which leaves
    /// the settings page first when [`menu_action_leaves_page`] says so. `at_end` is the menu's
    /// [`OpenMenu::at_end`].
    App { action: MenuAction, at_end: bool },
}

/// The routing of a pick of `action` in `open`.
fn menu_pick(open: &OpenMenu, action: MenuAction) -> MenuPick {
    match (
        open.groups.own.and_then(|g| menus::group_op(action, g)),
        open.tab,
    ) {
        (Some(op), _) => MenuPick::Group(op),
        (None, Some(tab)) => MenuPick::Tab(action, tab),
        (None, None) => MenuPick::App {
            action,
            at_end: open.at_end,
        },
    }
}

/// Whether a pick of `action` from the app menu or a picker leaves the settings page first, as a
/// press on a tab row does (D31): every row but the ones that open a page or the New Profile
/// dialog, or only show or hide the pane. Only the pane view opens a menu over the page, so this
/// is a row picked from the pane's caption while the page covers the card.
fn menu_action_leaves_page(action: MenuAction) -> bool {
    !matches!(
        action,
        MenuAction::Settings
            | MenuAction::About
            | MenuAction::ShowSidePane
            | MenuAction::HideSidePane
            | MenuAction::NewProfile
            | MenuAction::ManageProfiles
    )
}

/// Where a pick of a profile in a picker opens its tab: at the end in no group for the pane
/// caption's picker (`at_end`, as the caption's own button), else after `active` (the strip's `+`,
/// the shortcut's picker, the app menu).
fn picker_pick_place(at_end: bool, active: Option<TabId>) -> NewTabPlace {
    if at_end {
        NewTabPlace::From(None)
    } else {
        NewTabPlace::From(active)
    }
}

/// The arrow beside the New Tab button of the view (`pane_view`: the side pane's caption, else the
/// strip's `+`): `None` while no profile exists, else whether the picker open now hangs from it
/// (a card's picker hangs from the card).
fn new_tab_arrow(menu: Option<&OpenMenu>, profiles: &Profiles, pane_view: bool) -> Option<bool> {
    (!profiles.list.is_empty()).then(|| {
        menu.is_some_and(|m| {
            m.kind == (MenuKind::NewTabPicker { pane: pane_view }) && m.groups.own.is_none()
        })
    })
}

/// Whether a menu of `kind` shows the profiles, or opens a submenu that does: it is stale once
/// the list changes (its rows carry positions).
fn lists_profiles(kind: MenuKind) -> bool {
    matches!(kind, MenuKind::App { .. } | MenuKind::NewTabPicker { .. })
}

/// The profile at position `n` of the pickers and the position keys (1 is Default, `Some(None)`);
/// `None` when no profile is there.
fn profile_at_position(profiles: &Profiles, n: usize) -> Option<Option<ProfileId>> {
    match profiles.at_position(n)? {
        Choice::Default => Some(None),
        Choice::Profile(id) => Some(Some(id)),
    }
}

/// The editor as it opens for `target`: the group's own name and colour, or for a new group the
/// first free "Group N" and the colour [`groups::default_color`] gives. `None` when the tab or
/// group is gone.
fn open_group_editor_state<T>(
    tabs: &TabSet<T>,
    target: GroupTarget,
    strings: &StringTable,
) -> Option<ModalState> {
    let (text, color) = match target {
        GroupTarget::Edit(g) => {
            let group = tabs.group(g)?;
            (group.name.clone(), group.color)
        }
        GroupTarget::NewTab | GroupTarget::Tab(_) => {
            if let GroupTarget::Tab(id) = target {
                tabs.get(id)?;
            }
            let name = groups::first_free_name(
                |n| strings.tr_fmt("group.defaultName", &[&n], &DisplayFormat),
                &other_group_names(tabs, None),
            );
            let color = groups::default_color(tabs.groups().map(|(_, g)| g.color));
            (name, color)
        }
    };
    Some(ModalState::GroupEditor {
        target,
        text,
        color,
        frames: 0,
    })
}

/// The close-group question for `g` as it is now; `None` when there is no such group.
fn close_group_state<T>(tabs: &TabSet<T>, g: GroupId, strings: &StringTable) -> Option<ModalState> {
    let name = &tabs.group(g)?.name;
    let ids = tabs.close_group_ids(g);
    let message = shell::close_group_message(strings, name, ids.len());
    Some(ModalState::CloseGroup {
        group: g,
        ids,
        message,
    })
}

/// A menu that is open: which, and where.
#[derive(Debug, Clone)]
struct OpenMenu {
    kind: MenuKind,
    place: MenuPlace,
    /// The tab a tab menu was opened on (its picks act on it, not on the active tab); `None` for
    /// the other menus.
    tab: Option<TabId>,
    /// The groups as the menu opened: its rows and the group its group entries act on.
    groups: MenuGroups,
    /// The profiles as the menu opened: what the app menu's profiles submenu lists.
    profiles: MenuProfiles,
    /// Where a tab menu's submenu of groups stands while it is open beside it. It is about this
    /// menu's tab and `groups`, and there is none without this menu.
    sub: Option<MenuPlace>,
    /// A picker opened from the side pane's caption: a pick opens the tab where the caption's own
    /// button does (the end, in no group), not after the active tab ([`picker_pick_place`]).
    at_end: bool,
}

impl OpenMenu {
    /// The open submenu: its rows and where it stands.
    fn submenu(&self, strings: &StringTable, macos: bool) -> Option<(MenuModel, MenuPlace)> {
        let place = self.sub?;
        // The app menu's row opens the profiles, a tab menu's the groups.
        let kind = match self.kind {
            MenuKind::App { .. } => MenuKind::NewTabInProfile,
            _ => MenuKind::AddToGroup,
        };
        let model = MenuModel::for_menu(kind, &self.groups, &self.profiles, strings, macos);
        Some((model, place))
    }
}

/// The settings file is written this long after the last change (typing in a field changes it
/// with every key).
const SETTINGS_DEBOUNCE: Duration = Duration::from_millis(400);
/// The workspace is written at most this often while it changes (and once more at exit).
const WORKSPACE_DEBOUNCE: Duration = Duration::from_secs(1);
/// How long the start waits for the saved directories to be checked (off the UI thread).
const RESTORE_CHECK_WAIT: Duration = Duration::from_millis(500);

/// How far (logical px) the pointer may move with a link pressed before it is a drag.
const LINK_DRAG_SLOP: f32 = 4.0;

/// Where the pointer is. A pointer that leaves the window with a button down keeps its last
/// position until the button is up: the release (which the window system still delivers) then
/// ends what the press started (a selection, a program's press, the scroll thumb), instead of
/// being dropped for want of a position and leaving the hold set.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Pointer {
    /// The last position, logical px.
    pos: Option<(f32, f32)>,
    /// The pointer left the window while a button was held.
    gone: bool,
}

impl Pointer {
    fn moved(&mut self, pos: (f32, f32)) {
        *self = Pointer {
            pos: Some(pos),
            gone: false,
        };
    }

    /// The pointer left the window; `held` is whether a press of ours is still down.
    fn left(&mut self, held: bool) {
        if held && self.pos.is_some() {
            self.gone = true;
        } else {
            *self = Pointer::default();
        }
    }

    /// A button went up; `held` is whether a press of ours is still down after it. Returns whether
    /// the pointer, which had left, is now forgotten.
    fn released(&mut self, held: bool) -> bool {
        let forget = self.gone && !held;
        if forget {
            *self = Pointer::default();
        }
        forget
    }

    /// The position the next press or release is at (the last one, also after leaving).
    fn last(&self) -> Option<(f32, f32)> {
        self.pos
    }

    /// The position while the pointer is in the window: what hover reads.
    fn over(&self) -> Option<(f32, f32)> {
        if self.gone { None } else { self.pos }
    }
}

/// A key that is only a modifier: holding Cmd or Shift to open a link is not typing.
fn is_modifier_key(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Super
                | NamedKey::Meta
                | NamedKey::Hyper
                | NamedKey::CapsLock
                | NamedKey::Fn
                | NamedKey::FnLock
                | NamedKey::NumLock
                | NamedKey::ScrollLock
                | NamedKey::Symbol
                | NamedKey::SymbolLock
        )
    )
}

/// A press on a link, waiting for its release.
#[derive(Debug)]
struct PendingLink {
    uri: String,
    down: (f32, f32),
}

/// The saved tabs that can still be restored once `profiles` lost a profile at start (10.7): as
/// `Persist::load` keeps them (D7), the groups left empty dropped; `None` when no tab is left.
fn keep_listed(ws: Workspace, profiles: &Profiles) -> Option<Workspace> {
    let (tabs, active) = restorable(ws.tabs, ws.active, profiles);
    let mut groups = ws.groups;
    groups.retain(|g| tabs.iter().any(|t| t.group.as_ref() == Some(&g.name)));
    let ws = Workspace {
        tabs,
        active,
        groups,
        unknown: ws.unknown,
    };
    (!ws.tabs.is_empty()).then_some(ws)
}

/// Ends a session without keeping the UI thread: it stops in the background and the child is
/// killed there. (The last session of the app is closed by [`App::shutdown`], which waits.)
fn retire(session: Session) {
    session.begin_close();
    let spawned = thread::Builder::new()
        .name("luneterm-retire".into())
        .spawn(move || {
            let _ = session.close(CLOSE_WAIT);
        });
    if let Err(e) = spawned {
        // The closure, and the session in it, was dropped: that signals shutdown too.
        eprintln!("luneterm: retire thread: {:?}", e.kind());
    }
}

struct App {
    settings: Settings,
    /// OS glass is behind the window.
    glass: bool,
    win: Option<Win>,
    stack: Option<Stack>,
    proxy: EventLoopProxy<UserEvent>,
    /// The tabs, one session each (D1).
    tabs: TabSet<Tab>,
    /// Sessions of tabs closed as the app leaves: closed with a wait in `shutdown`.
    leaving: Vec<Session>,
    /// A new tab waiting for the check of the directory it should start in, and where it goes.
    pending_new: Option<(CwdCheck, NewTabPlace, Option<ProfileId>)>,
    modal: Option<ModalState>,
    /// The settings page, covering the card while it is open.
    page: Option<PageState>,
    /// The page's notice banner: a shell, directory or identity setting changed.
    restart_notice: bool,
    /// An open menu: the `⋯` app menu or the terminal's context menu.
    menu: Option<OpenMenu>,
    /// The settings changed and the file has not been written; when they last changed.
    settings_dirty: Option<Instant>,
    persist: Persist,
    /// The app's config directory: where the shell-integration scripts live (D12).
    config_dir: Option<PathBuf>,
    /// This run's executable, as every tab is told it (`LUNETERM_BIN`).
    bin: String,
    /// This run's instance token (`LUNETERM_INSTANCE`); empty if the OS gave no randomness.
    instance: String,
    /// The tabs of the last run, restored when the window exists.
    startup_workspace: Option<Workspace>,
    /// The profiles `profiles.json` holds.
    profiles: Profiles,
    /// The real home and config directory (D23), found once at start; `None` when they could not
    /// be (a profile tab still starts, and never in the real home).
    real: Option<RealPaths>,
    /// What the last `reconcile` did to each target of a profile's dotfiles (the Profiles page).
    profile_outcomes: HashMap<ProfileId, Outcomes>,
    /// The profiles reconciled during the restore batch that is running (6.4a).
    batch: ReconcileBatch,
    /// What the files had wrong, shown once the first frame can show it.
    startup_notices: Vec<String>,
    guard: SaveGuard,
    /// The tabs changed since the workspace was last written.
    ws_dirty: bool,
    ws_last_write: Instant,
    /// The last tabs are closing as the app leaves: what was saved stands.
    ws_frozen: bool,
    /// The OS window's title as last set.
    window_title: String,
    /// The last frame's placement: the pointer maps through it.
    placed: Option<Placed>,
    /// The IME's composing text.
    preedit: Option<String>,
    paste: PasteState,
    /// An OSC 52 write waiting for the next frame.
    clipboard_write: Option<String>,
    shortcuts: AppShortcuts,
    /// The table asked when a Copy chord finds nothing selected: it has no Copy.
    shortcuts_no_copy: AppShortcuts,
    mods: ModifiersState,
    /// The pointer in logical px, `None` outside the window.
    pointer: Pointer,
    /// The link tooltip was hidden by a key, a press, a tab switch or the window losing focus; it
    /// stays hidden until the pointer moves.
    tip_hidden: bool,
    /// The tab-switch crossfade in progress, if any (`crate::fade`).
    fade: Fade,
    /// The workspace is being restored: its tab switches do not fade.
    restoring: bool,
    mouse: MouseState,
    /// A mouse press went to the program: so do its moves and its release.
    mouse_captured: bool,
    /// A press started a selection and the button is still down: moves drag it.
    selecting: bool,
    /// A press on a link with the link modifier held: a release without a drag opens it, a drag
    /// makes it a selection.
    pending_link: Option<PendingLink>,
    clicks: ClickCounter,
    toasts: Toasts,
    /// The notification toasts that are up (one per tab, three in all) and when each may take a
    /// press; learned from every drawn frame (`sync_toasts`).
    toast_slots: ToastSlots<ToastId, Rect>,
    /// Where the toasts were in the last drawn frame: the pointer is theirs there, not the
    /// terminal's.
    toast_rects: Vec<Rect>,
    /// When the pointer's latest primary press was: a toast button or an inbox row is judged at
    /// the press, not at the frame that reports the click (D14).
    press_clock: PressClock,
    /// The inbox rows the last frame drew and since when (a row press acts only on a still list).
    inbox_drawn: DrawnRows,
    wheel: WheelState,
    thumb_drag: Option<ThumbDrag>,
    /// A drag of the side pane's right edge under way (its width is saved when it ends).
    pane_drag: Option<WidthDrag>,
    /// The pane's list shows the active tab's row in its next frame (D32).
    pane_reveal: bool,
    /// The last frame drew a drag of the pane's list: Escape ends it.
    pane_dragging: bool,
    /// The view's New Tab button as the last frame drew it ([`crate::render::Drawn`]) and whether
    /// that was the side pane's: where the picker's shortcut opens the picker.
    new_tab_button: Option<(bool, Rect)>,
    /// The Escape key now held was pressed during such a drag.
    drag_escape: bool,
    bell: BellLimiter,
    /// Bells and program notifications, the one store behind the tab dots, the bell and the list.
    /// In memory only (D15).
    inbox: Inbox,
    /// When the bell's last ring started (the `start.elapsed()` clock): the next ring waits
    /// [`shell::RING_GAP`] after it (D19).
    inbox_ring: Option<Duration>,
    /// The inbox list is open (a popover under the header button). While it is, the toolkit has
    /// the keyboard and the pointer, like an open menu.
    inbox_open: bool,
    /// Messages that earned a toast in this pump; shown (or skipped by the slots) at its end.
    toast_candidates: Vec<ToastCandidate>,
    focused: bool,
    /// Efficiency mode in the background (UI thread only; every child creation runs inside its
    /// `lifted`).
    efficiency: Controller<HostOs>,
    /// The app's time origin (`RawInput.time` and `Repaint::At` count from it).
    start: Instant,
    blink: Blink,
    occluded: bool,
    shown: bool,
    exit_code: u8,
    /// `LUNETERM_TRACE_SWITCH=1`: where a tab switch's time goes; `None` (the default) costs one
    /// check per hook.
    trace: Option<Box<SwitchTrace>>,
    /// The present mode asked for (the knob or the default); the surface resolves it.
    present: PresentAsk,
    /// When the frames asked for are drawn (D4); its deadline is the only frame deadline.
    pacer: Pacer,
    /// The callback in progress handles discrete input (or is the post-frame section of a frame
    /// that took some): its asks draw at once.
    urgent_scope: bool,
    /// The update worker's handle (update.rs).
    update: Updater,
    /// The update worker's last state (Settings > About shows it).
    update_state: UpdateState,
    /// The 24 h check timer: runs only while Check for updates automatically is on and the copy
    /// can update itself (`sync_auto_check`).
    auto_check: AutoCheck,
    /// Which versions had their update toast in this run.
    update_toast_rule: ToastRule,
    /// The update toast that is up, if any.
    update_toast: Option<(ToastId, UpdateToastKind)>,
    /// When the update toast was shown and last moved: its buttons take a press only after the
    /// arm delay, like a notification toast's (a slot table of its own, with a stand-in tab).
    update_slots: ToastSlots<ToastId, Rect>,
    /// The user pressed Update on the toast: when the download is staged, a Restart toast follows.
    restart_toast_pending: bool,
    /// This version waits for its health confirm (plan D8: after the first frame is presented and
    /// the first shell spawned).
    health_pending: bool,
    /// The control listener (`luneterm ctl`); `None` when control is unavailable for this run.
    ctl: Option<Server>,
    /// Keyboard, paste and IME input is dropped until then: a control request just changed the
    /// active tab (D9).
    input_hold_until: Option<Instant>,
}

impl App {
    fn new(
        settings: Settings,
        proxy: EventLoopProxy<UserEvent>,
        persist: Persist,
        startup_workspace: Option<Workspace>,
        profiles: Profiles,
        startup_notices: Vec<String>,
        config_dir: Option<PathBuf>,
    ) -> App {
        let efficiency = Controller::new(HostOs::default(), settings.efficiency_mode);
        let real = config_dir
            .as_deref()
            .and_then(|dir| RealPaths::from_env(dir).ok());
        // 10.7: a delete that committed but whose list was not saved is finished before the
        // restore reads the list; the renamed folders are erased on a thread.
        let mut profiles = profiles;
        let mut startup_workspace = startup_workspace;
        if let Some(dir) = config_dir.as_deref() {
            let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
            if !delete::replay_commits(&dir, &mut profiles).is_empty() {
                persist.save_profiles(&profiles);
                startup_workspace = startup_workspace.and_then(|ws| keep_listed(ws, &profiles));
            }
            delete::spawn_sweep(dir, real.clone());
        }
        let profile_count = profiles.list.len();
        App {
            real,
            profile_outcomes: HashMap::new(),
            batch: ReconcileBatch::default(),
            config_dir,
            bin: spawn::own_binary(),
            instance: ctl::token::new().unwrap_or_default(),
            persist,
            startup_workspace,
            profiles,
            startup_notices,
            guard: SaveGuard::new(),
            ws_dirty: false,
            ws_last_write: Instant::now(),
            ws_frozen: false,
            settings,
            glass: false,
            win: None,
            stack: None,
            proxy,
            tabs: TabSet::new(),
            leaving: Vec::new(),
            pending_new: None,
            modal: None,
            page: None,
            restart_notice: false,
            menu: None,
            settings_dirty: None,
            window_title: DEFAULT_TITLE.to_owned(),
            placed: None,
            preedit: None,
            paste: PasteState::default(),
            clipboard_write: None,
            shortcuts: shortcut_tables(cfg!(target_os = "macos"), profile_count).0,
            shortcuts_no_copy: shortcut_tables(cfg!(target_os = "macos"), profile_count).1,
            mods: ModifiersState::empty(),
            pointer: Pointer::default(),
            tip_hidden: false,
            fade: Fade::default(),
            restoring: false,
            mouse: MouseState::default(),
            mouse_captured: false,
            selecting: false,
            pending_link: None,
            clicks: ClickCounter::default(),
            toasts: Toasts::default(),
            toast_slots: ToastSlots::new(),
            toast_rects: Vec::new(),
            press_clock: PressClock::default(),
            inbox_drawn: DrawnRows::default(),
            wheel: WheelState::default(),
            thumb_drag: None,
            pane_drag: None,
            pane_reveal: false,
            pane_dragging: false,
            new_tab_button: None,
            drag_escape: false,
            bell: BellLimiter::default(),
            inbox: Inbox::new(),
            inbox_ring: None,
            inbox_open: false,
            toast_candidates: Vec::new(),
            focused: false,
            efficiency,
            start: Instant::now(),
            blink: Blink::default(),
            occluded: false,
            shown: false,
            exit_code: 0,
            trace: None,
            present: pacing::DEFAULT_PRESENT,
            pacer: Pacer::new(Cadence::hz(60)),
            urgent_scope: false,
            update: Updater::unavailable(update::Unavailable::NotInstalled),
            update_state: UpdateState::Unavailable(update::Unavailable::NotInstalled),
            auto_check: AutoCheck::default(),
            update_toast_rule: ToastRule::default(),
            update_toast: None,
            update_slots: ToastSlots::new(),
            restart_toast_pending: false,
            health_pending: false,
            ctl: None,
            input_hold_until: None,
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, msg: &str) {
        eprintln!("{msg}");
        self.exit_code = 1;
        event_loop.exit();
    }

    /// Ends every session, waiting briefly for the threads so the children are killed before the
    /// process leaves. All are signalled first, so the wait is one deadline, not one per tab.
    fn shutdown(&mut self) {
        let mut sessions = std::mem::take(&mut self.leaving);
        sessions.extend(self.tabs.iter_mut().filter_map(|(_, t)| t.session.take()));
        for s in &sessions {
            s.begin_close();
        }
        let deadline = Instant::now() + CLOSE_WAIT;
        for s in sessions {
            if !s.close(deadline.saturating_duration_since(Instant::now())) {
                eprintln!("luneterm: a session's threads did not stop in time");
            }
        }
    }

    /// The terminal colours the window starts with and a new tab starts from.
    fn base_theme(&self) -> TermTheme {
        palettes::theme_of(&self.settings.palette)
    }

    /// Rebuilds the GPU stack after the device was lost; every row is drawn again.
    fn rebuild(&mut self, event_loop: &ActiveEventLoop) {
        let Some(window) = self.win.as_ref().map(|w| w.window.clone()) else {
            return;
        };
        self.stack = None;
        let theme = self
            .tabs
            .active_item()
            .map_or_else(|| self.base_theme(), |t| t.theme.clone());
        let trace = self.trace.is_some();
        match Stack::build(
            event_loop,
            &window,
            &self.settings,
            self.glass,
            &theme,
            trace,
            self.present,
        ) {
            Ok(stack) => {
                self.stack = Some(stack);
                self.refresh_grid();
                if let Some(tab) = self.tabs.active_item_mut() {
                    tab.grid.mark_all_dirty();
                }
                // Direct, as urgent: the frame lost with the device is drawn again at once.
                window.request_redraw();
            }
            Err(e) => self.fail(event_loop, &format!("rebuild after device loss: {e}")),
        }
    }

    /// Shows the window once it has had its first frame (or could not have one).
    fn show_once(&mut self) {
        if !self.shown
            && let Some(win) = &self.win
        {
            win.window.set_visible(true);
            self.shown = true;
        }
    }

    /// Asks for a frame now, through the pacer: drawn at once when the callback is urgent or the
    /// grid slot is free, else at the pacer's deadline.
    fn request_redraw(&mut self) {
        self.ask_frame(Duration::ZERO);
    }

    /// Asks for a frame no earlier than `not_before` (app time). Nothing while the window is
    /// hidden (I4) or before it exists.
    fn ask_frame(&mut self, not_before: Duration) {
        if self.occluded {
            return;
        }
        let Some(win) = &self.win else { return };
        if self
            .pacer
            .ask(self.start.elapsed(), not_before, self.urgent_scope)
        {
            win.window.request_redraw();
        }
    }

    /// Sets the control flow from the pacer and the app's deadlines: the only setter after
    /// start-up (I1), called at the end of every callback.
    fn settle_flow(&self, event_loop: &ActiveEventLoop) {
        let flow = settled_flow(
            self.pacer.deadline(),
            self.pending_flow(),
            self.occluded,
            self.start,
        );
        // The efficiency controller's quiet-period deadline also holds while the window is
        // hidden (a minimized window is where it matters); `efficiency.tick` runs first in every
        // callback, so the instant is consumed when it comes and cannot spin the loop.
        let efficiency = self
            .efficiency
            .deadline()
            .map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
        // The update timer's deadline holds while the window is hidden too; `tick_update` runs
        // first in every callback, so the instant is consumed when it comes.
        let auto = self
            .auto_check
            .deadline()
            .map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
        event_loop.set_control_flow(merge_flow(merge_flow(flow, efficiency), auto));
    }

    /// Sets the frame grid's rate from the display the window is on now (D5); the surface is
    /// not touched.
    fn refresh_grid(&mut self) {
        if let (Some(win), Some(stack)) = (&self.win, &self.stack) {
            let hz = pacing::grid_hz(stack.mode, refresh_mhz(&win.window));
            self.pacer.set_rate(Cadence::hz(hz));
        }
    }

    /// Sends `command` to the session of tab `id`, whether or not it is the active one.
    fn send_to(&self, id: TabId, command: Command) {
        if let Some(session) = self.tabs.get(id).and_then(|t| t.session.as_ref()) {
            session.send(command);
        }
    }

    /// Sends `command` to the active tab's session.
    fn send(&self, command: Command) {
        if let Some(session) = self.tabs.active_item().and_then(|t| t.session.as_ref()) {
            session.send(command);
        }
    }

    fn scroll_view(&self) -> Option<ScrollView> {
        self.tabs.active_item().and_then(|t| t.scroll)
    }

    fn modes(&self) -> UpdateModes {
        self.tabs
            .active_item()
            .map_or_else(UpdateModes::default, |t| t.modes)
    }

    /// The modifier that makes a click open a link: Cmd on macOS, Shift on every OS.
    fn link_modifier_held(&self) -> bool {
        self.mods.shift_key() || (cfg!(target_os = "macos") && self.mods.super_key())
    }

    /// The cell under the pointer when it is over the grid.
    fn cell_under_pointer(&self) -> Option<(usize, usize)> {
        let pos = self.pointer.over()?;
        let ctx = self.mouse_ctx()?;
        if self.overlay_open() || !self.over_body(pos) {
            return None;
        }
        ctx.layout.cell_at(pos, ctx.cols, ctx.rows)
    }

    /// Whether a press of ours is down: the pointer leaving the window must not forget where it was.
    fn button_held(&self) -> bool {
        self.holds().any()
    }

    /// What the presses of ours that are down hold.
    fn holds(&self) -> Holds {
        Holds {
            selecting: self.selecting,
            captured: self.mouse_captured,
            thumb: self.thumb_drag.is_some(),
            link: self.pending_link.is_some(),
        }
    }

    /// The program's release of the press it has seen, at the pointer's last position. Nothing when
    /// there is no such press or no position to report at (the grid is not placed yet).
    fn send_program_release(&mut self) {
        let at = self.pointer.last().zip(self.mouse_ctx());
        let mods = terminal_mods(self.mods);
        if let Some(report) = program_release(&mut self.mouse, at, mods) {
            self.send(Command::Mouse(report));
        }
    }

    /// Tab `id` is being left: its selection drag ends in its engine and
    /// its program sees its button go up, so nothing stays held in a tab the pointer has left. The
    /// release is built from that tab's grid and modes; the tab need not be active any more.
    fn end_holds_of(&mut self, id: TabId) {
        let holds = self.holds();
        let at = self.pointer.last().zip(self.mouse_ctx_of(id));
        let mods = terminal_mods(self.mods);
        let mut commands = Vec::new();
        end_left_tab_holds(holds, &mut self.mouse, at, mods, &mut commands);
        for command in commands {
            self.send_to(id, command);
        }
    }

    /// A release while a menu, a dialog or the settings page covers the terminal. A press of ours
    /// that was down before it opened (a right press during a left drag opens the context menu, a
    /// shortcut opens the close dialog mid-drag) ends here, with no pointer position needed: the
    /// selection ends, the thumb and a pending link press are dropped (an overlay never opens a
    /// link), and the program sees its release. A release that belongs to a press the overlay
    /// itself took holds nothing and does nothing. Moves are ignored while it is open
    /// (`on_cursor_moved`), so the hold only waits for its release.
    fn release_under_overlay(&mut self, state: ElementState, button: MouseButton) {
        let program_button = match pointer_event(state, button) {
            Some(PointerEvent::Up(b)) => Some(b) == self.mouse.held_button(),
            _ => false,
        };
        let (after, ended) =
            release_under_overlay(self.holds(), button == MouseButton::Left, program_button);
        if !after.thumb {
            self.thumb_drag = None;
        }
        if !after.link {
            self.pending_link = None;
        }
        self.selecting = after.selecting;
        if ended.end_selection {
            self.send(Command::Select(SelectCmd::End { copy: false }));
        }
        if ended.release_to_program {
            self.send_program_release();
        }
        self.mouse_captured = after.captured;
    }

    /// Shows the link under the pointer as hovered (underlined, tooltip), and stops showing it when
    /// the pointer is off it, outside the window, dragging a selection or under an overlay. It
    /// reads the one row under the pointer. Redraws when it changed.
    fn refresh_hover(&mut self) {
        let at = (!self.selecting && !self.overlay_open())
            .then(|| self.cell_under_pointer())
            .flatten();
        if let Some(tab) = self.tabs.active_item_mut()
            && tab.set_link_hover(at)
        {
            self.request_redraw();
        }
    }

    /// After output: looks again at the pointer's row only when an update hid a hover that was
    /// shown (its cells are put back first), so a flood costs no scan and a link that is gone, or
    /// changed, under a still pointer leaves no stale underline or tooltip.
    fn refresh_hover_after_output(&mut self) {
        if self.tabs.active_item_mut().is_some_and(Tab::take_rehover) {
            self.refresh_hover();
        }
    }

    /// Hides the link tooltip until the pointer moves.
    fn hide_tip(&mut self) {
        let showing = self
            .tabs
            .active_item()
            .is_some_and(|t| t.hover_span().is_some());
        if !self.tip_hidden {
            self.tip_hidden = true;
            if showing {
                self.request_redraw();
            }
        }
    }

    /// Opens a link the user clicked: checked again here, whatever produced it.
    fn open_link(&mut self, uri: &str) {
        // The launcher is a child (or `ShellExecuteW` in this process): created unthrottled.
        match self
            .efficiency
            .lifted(Instant::now(), || links::open::open_url(uri))
        {
            Ok(()) => {}
            Err(e) => {
                // The reason, never the URL (its query can hold a token).
                match e {
                    OpenError::Rejected(why) => eprintln!("luneterm: link refused: {why:?}"),
                    OpenError::Failed(kind) => eprintln!("luneterm: link not opened: {kind:?}"),
                }
                self.toasts.push(
                    ToastSpec::new(ToastKind::Warning, e.message()),
                    self.start.elapsed(),
                );
                self.request_redraw();
            }
        }
    }

    fn has_selection(&self) -> bool {
        self.tabs
            .active_item()
            .is_some_and(|t| t.selection.is_some())
    }

    fn has_session(&self) -> bool {
        self.tabs.active_item().is_some_and(|t| t.session.is_some())
    }

    // ------------------------------------------------------------------- settings, menus, page

    /// Whether the keyboard and the pointer belong to the toolkit: a dialog, the settings page
    /// or an open menu is over the terminal.
    fn overlay_open(&self) -> bool {
        self.modal.is_some() || self.page.is_some() || self.menu.is_some() || self.inbox_open
    }

    /// Opens the settings page on `section` (the app menu's `About` opens the About section).
    fn open_page(&mut self, section: Section) {
        self.flush_profile_name();
        self.menu = None;
        self.restart_notice = false;
        self.page = Some(PageState::new(section, &self.settings));
        self.pointer_left_terminal();
        self.request_redraw();
    }

    /// Leaves the settings page; the notice goes with it.
    fn close_page(&mut self) {
        self.flush_profile_name();
        if self.page.take().is_some() {
            self.restart_notice = false;
            self.flush_settings(true);
            if let Some(tab) = self.tabs.active_item_mut() {
                tab.grid.mark_all_dirty();
            }
            self.request_redraw();
        }
    }

    /// What belonged to the terminal's pointer is dropped when something covers it.
    fn pointer_left_terminal(&mut self) {
        self.pending_link = None;
        self.thumb_drag = None;
        if std::mem::take(&mut self.selecting) {
            self.send(Command::Select(SelectCmd::End { copy: false }));
        }
        // The program's press is released to it, or it would see the button down for good.
        if std::mem::take(&mut self.mouse_captured) {
            self.send_program_release();
        }
    }

    /// The settings were changed (by the page): applies what each change does, queues the save.
    fn apply_settings(&mut self, new: Settings) {
        let new = new.clamped();
        if new == self.settings {
            return;
        }
        let old = std::mem::replace(&mut self.settings, new);
        self.settings_dirty = Some(Instant::now());
        for effect in effects(&old, &self.settings) {
            self.apply_effect(effect);
        }
        self.request_redraw();
    }

    /// One effect of a changed setting (plan M10 step 6's table).
    fn apply_effect(&mut self, effect: Effect) {
        match effect {
            Effect::Glass => {
                if let Some(win) = &self.win {
                    self.glass = apply_material(&win.window, &self.settings);
                }
                if let Some(stack) = &mut self.stack {
                    stack.renderer.set_glass(self.glass, self.settings.theme);
                }
            }
            Effect::WindowOpacity => {
                // The theme only: the OS material is the Glass effect's, and does not change.
                if let Some(stack) = &mut self.stack {
                    stack.renderer.set_window_opacity(
                        self.settings.window_opacity,
                        self.glass,
                        self.settings.theme,
                    );
                }
            }
            Effect::MenuBlur => {
                if let Some(stack) = &mut self.stack {
                    stack.renderer.set_blur(self.settings.menu_blur.sigma());
                }
            }
            Effect::Motion => {
                if let Some(stack) = &mut self.stack {
                    stack.renderer.set_tier(self.settings.tier());
                }
            }
            Effect::Font => self.apply_font(),
            Effect::TextRendering => {
                if let Some(stack) = &mut self.stack {
                    stack
                        .renderer
                        .set_text_rendering(self.settings.text_rendering());
                }
            }
            Effect::Palette => self.apply_palette(),
            Effect::Scrollback => {
                let lines = self.settings.scrollback;
                self.send_all(|| Command::SetScrollback(lines));
            }
            Effect::OscClipboard => {
                let on = self.settings.osc_clipboard;
                self.send_all(|| Command::SetClipboardWrite(on));
            }
            Effect::OptionAsMeta =>
            {
                #[cfg(target_os = "macos")]
                if let Some(win) = &self.win {
                    use winit::platform::macos::WindowExtMacOS;
                    win.window.set_option_as_alt(crate::input::option_as_alt(
                        self.settings.option_as_meta,
                    ));
                }
            }
            // Read each frame (the strip's cue) and when a tab closes.
            Effect::Outline | Effect::ConfirmClose => {}
            // Read on each mouse-up that ends a selection (step 2).
            Effect::CopyOnSelect => {}
            // Read each frame: `Content::selection_hugs_text` (step 3).
            Effect::SelectionShape => {}
            // Read each frame: `Content::cell_bg_alpha` and `shell::shown_scroll` (step 2).
            Effect::CellBackgrounds => {}
            // Nothing to do live: `pump` reads the field (step 5).
            Effect::OscNotifications => {}
            // Read per request (`control`).
            Effect::TabControl => {}
            Effect::Efficiency => self
                .efficiency
                .set_enabled(self.settings.efficiency_mode, Instant::now()),
            Effect::AutoUpdateCheck => self.sync_auto_check(),
            Effect::NextSpawn => self.restart_notice = self.page.is_some(),
        }
    }

    /// `make()` to every tab that has a session.
    fn send_all(&self, make: impl Fn() -> Command) {
        for (_, tab) in self.tabs.iter() {
            if let Some(session) = &tab.session {
                session.send(make());
            }
        }
    }

    /// New fonts: the renderer takes them, and every tab hears the new cell size and grid.
    fn apply_font(&mut self) {
        let (Some(win), Some(stack)) = (&self.win, &mut self.stack) else {
            return;
        };
        stack.renderer.set_fonts(&self.settings);
        let scale = win.window.scale_factor() as f32;
        let size = win.window.inner_size();
        let logical = (size.width as f32 / scale, size.height as f32 / scale);
        let geometry = stack.renderer.place(logical, scale).geometry();
        for (_, tab) in self.tabs.iter_mut() {
            tab.grid.mark_all_dirty();
            if geometry.cols > 0
                && geometry.rows > 0
                && let Some(session) = &tab.session
            {
                session.send(Command::Resize(geometry));
                tab.sent_geometry = Some(geometry);
            }
        }
    }

    /// A new palette: every tab's at once ([`Tab::set_palette`]). A colour a child set itself
    /// stays (the session keeps it); a running tab's colours follow in its next Update.
    fn apply_palette(&mut self) {
        let theme = palettes::theme_of(&self.settings.palette);
        for (_, tab) in self.tabs.iter_mut() {
            tab.set_palette(&theme);
        }
        if let (Some(stack), Some(tab)) = (&mut self.stack, self.tabs.active_item()) {
            stack.renderer.set_term_theme(tab.theme.clone());
        }
    }

    /// Writes the settings when they changed, a [`SETTINGS_DEBOUNCE`] after the last change
    /// (always when `force`).
    fn flush_settings(&mut self, force: bool) {
        let Some(since) = self.settings_dirty else {
            return;
        };
        if force || since.elapsed() >= SETTINGS_DEBOUNCE {
            self.settings_dirty = None;
            self.persist.save_settings(&self.settings);
        }
    }

    // ----------------------------------------------------------------------------- the side pane

    /// Shows the side pane or the top bar (the saved choice, D20): live, and saved at once.
    fn set_pane_shown(&mut self, shown: bool) {
        if self.settings.side_pane == Some(shown) {
            return;
        }
        self.settings.side_pane = Some(shown);
        self.sync_pane();
        self.settings_dirty = Some(Instant::now());
        self.flush_settings(true);
    }

    /// A frame of the pane's edge (D26): a drag widens or narrows the pane at once and saves the
    /// width once, when it ends. `window_w` is the frame's window width, logical px.
    fn pane_edge(&mut self, edge: Option<PaneEdge>, window_w: f32) {
        let width = self.settings.side_pane_width;
        let step = pane::drag_step(&mut self.pane_drag, edge, width, window_w);
        if let Some(width) = step.width {
            self.settings.side_pane_width = width;
            self.sync_pane();
        }
        if step.save {
            self.settings_dirty = Some(Instant::now());
            self.flush_settings(true);
        }
    }

    /// The renderer lays the next frame out by the saved view and width; the new body reaches the
    /// sessions as a window resize's does (`redraw`).
    fn sync_pane(&mut self) {
        if let Some(stack) = &mut self.stack {
            stack
                .renderer
                .set_pane(self.settings.pane_wanted(), self.settings.side_pane_width);
        }
        self.request_redraw();
    }

    /// A menu row was picked; `at_end`: the menu's [`OpenMenu::at_end`] (only a picker's
    /// `NewTabIn` reads it).
    fn run_menu_action(&mut self, action: MenuAction, at_end: bool, event_loop: &ActiveEventLoop) {
        // The one place the rule of [`menu_action_leaves_page`] is applied (it also saves a
        // profile name still being typed).
        if menu_action_leaves_page(action) {
            self.close_page();
        }
        match action {
            MenuAction::NewTab => self.new_tab_request(NewTabSource::Menu),
            MenuAction::NewTabIn(n) => self.new_tab_in_position_at(n, at_end),
            MenuAction::NewProfile => self.open_profile_dialog(),
            MenuAction::Close => {
                if let Some(id) = self.tabs.active() {
                    self.request_close(vec![id], event_loop);
                }
            }
            MenuAction::CloseOthers => {
                if let Some(keep) = self.tabs.active() {
                    let ids = self
                        .tabs
                        .ids()
                        .into_iter()
                        .filter(|id| *id != keep)
                        .collect();
                    self.request_close(ids, event_loop);
                }
            }
            MenuAction::CloseAll => self.request_close(self.tabs.ids(), event_loop),
            MenuAction::Rename => {
                if let Some(id) = self.tabs.active() {
                    self.open_rename(id);
                }
            }
            // A duplicate starts where the source tab is now (a new tab already does).
            MenuAction::Duplicate => self.new_tab_request(NewTabSource::Duplicate),
            MenuAction::CopyCwd => self.copy_cwd(),
            MenuAction::Settings => self.open_page(Section::General),
            MenuAction::About => self.open_page(Section::About),
            MenuAction::ManageProfiles => self.open_page(Section::Profiles),
            MenuAction::ShowSidePane => self.set_pane_shown(true),
            MenuAction::HideSidePane => self.set_pane_shown(false),
            MenuAction::Copy => {
                if self.has_selection() {
                    self.send(Command::CopySelection);
                }
            }
            MenuAction::Paste => {
                if let Some(id) = self.tabs.active().filter(|_| self.has_session()) {
                    self.paste.request(id);
                }
            }
            MenuAction::SelectAll => self.send(Command::Select(SelectCmd::All)),
            MenuAction::Clear => self.send(Command::ClearBuffer),
            MenuAction::NewTabGroup => self.open_group_editor(GroupTarget::NewTab),
            // Rows of a tab's or a group's menu only (`menus::tab_op`, `menus::group_op`, the
            // tab menu's submenu).
            MenuAction::AddToGroupMenu
            | MenuAction::NewTabInProfileMenu
            | MenuAction::AddToNewGroup
            | MenuAction::AddToGroup(_)
            | MenuAction::RemoveFromGroup
            | MenuAction::EditGroup
            | MenuAction::CloseGroup
            | MenuAction::NewTabInGroup
            | MenuAction::CollapseGroup
            | MenuAction::ExpandGroup
            | MenuAction::Ungroup => {}
        }
        self.request_redraw();
    }

    fn open_rename(&mut self, id: TabId) {
        if let Some(tab) = self.tabs.get(id) {
            self.modal = Some(ModalState::Rename {
                id,
                text: tab.strip_title().to_owned(),
                frames: 0,
            });
        }
    }

    /// Puts the active tab's working directory on the clipboard when the shell has reported one
    /// that is a plain absolute path (the text is the shell's: nothing else is copied).
    fn copy_cwd(&mut self) {
        let raw = self
            .tabs
            .active_item()
            .and_then(|t| t.cwd.as_deref())
            .filter(|raw| cwd::syntax(raw).is_some())
            .map(str::to_owned);
        if let Some(raw) = raw {
            self.clipboard_write = Some(raw);
        }
    }

    // ----------------------------------------------------------------------------- the groups

    /// The group editor, over whatever is on screen; nothing when its tab or group is gone.
    fn open_group_editor(&mut self, target: GroupTarget) {
        let Some(stack) = &self.stack else {
            return;
        };
        if let Some(state) = open_group_editor_state(&self.tabs, target, stack.renderer.strings()) {
            self.modal = Some(state);
            self.request_redraw();
        }
    }

    /// Asks before group `g` is closed, whatever its tabs run and whatever the setting says.
    fn ask_close_group(&mut self, g: GroupId) {
        let Some(stack) = &self.stack else {
            return;
        };
        if let Some(state) = close_group_state(&self.tabs, g, stack.renderer.strings()) {
            self.modal = Some(state);
            self.request_redraw();
        }
    }

    /// A pick of a group's menu, or a group entry of a tab menu. A group that is gone since the
    /// menu opened: nothing.
    fn run_group_op(&mut self, op: GroupOp) {
        match op {
            GroupOp::Edit(g) => self.open_group_editor(GroupTarget::Edit(g)),
            GroupOp::Close(g) => self.ask_close_group(g),
            GroupOp::NewTab(g) => {
                if self.tabs.group(g).is_some() {
                    // The new tab is what the user wants to see (D31).
                    self.close_page();
                    self.new_tab_request_at(
                        NewTabPlace::InGroup(g),
                        profile_for_new_tab(NewTabSource::GroupHeader, &self.profiles, None),
                    );
                }
            }
            GroupOp::NewTabIn(g, position) => {
                if self.tabs.group(g).is_some()
                    && let Some(profile) = profile_at_position(&self.profiles, position)
                {
                    // The new tab is what the user wants to see (D31).
                    self.close_page();
                    self.new_tab_request_at(NewTabPlace::InGroup(g), profile);
                }
            }
            GroupOp::SetCollapsed(g, collapsed) => {
                if self.tabs.group(g).is_some() {
                    self.tabs.set_collapsed(g, collapsed);
                    self.workspace_changed(true);
                }
            }
            GroupOp::Ungroup(g) => {
                if self.tabs.group(g).is_some() {
                    self.tabs.ungroup_all(g);
                    self.workspace_changed(true);
                }
            }
        }
        self.request_redraw();
    }

    /// The editor's confirm. A new group's colour is the picked one; an open group's colour
    /// was applied as it was picked.
    fn apply_group_editor(&mut self, target: GroupTarget, name: String, color: GroupColor) {
        match target {
            GroupTarget::NewTab => {
                let profile = profile_for_new_tab(NewTabSource::GroupEditor, &self.profiles, None);
                self.new_tab_request_at(NewTabPlace::NewGroup { name, color }, profile);
            }
            GroupTarget::Tab(id) => {
                if self.tabs.get(id).is_some() {
                    let g = self.tabs.set_group(id, &name);
                    self.tabs.recolor_group(g, color);
                    self.workspace_changed(true);
                }
            }
            GroupTarget::Edit(g) => {
                if self.tabs.rename_group(g, &name) {
                    self.tabs.recolor_group(g, color);
                    self.workspace_changed(true);
                }
            }
        }
    }

    /// The colour picked in the editor of an open group is that group's at once, and saved.
    fn apply_editor_color(&mut self) {
        if let Some(ModalState::GroupEditor {
            target: GroupTarget::Edit(g),
            color,
            ..
        }) = &self.modal
            && live_recolor(&mut self.tabs, *g, *color)
        {
            self.workspace_changed(true);
            self.request_redraw();
        }
    }

    /// What the Profiles page asked, in order (11.4).
    fn on_profile_asks(&mut self, asks: &[ProfileAsk]) {
        for ask in asks {
            let persist = &self.persist;
            let after = apply_profile_ask(
                ask,
                ProfileApply {
                    profiles: &mut self.profiles,
                    outcomes: &mut self.profile_outcomes,
                    config_dir: self.config_dir.as_deref(),
                    real: self.real.as_ref(),
                    os: Os::HOST,
                    save: &|p| persist.save_profiles(p),
                    open: &|dir| links::open::open_dir(dir),
                },
            );
            match after {
                AfterAsk::Nothing => {}
                AfterAsk::Changed => self.request_redraw(),
                AfterAsk::Select(choice) => {
                    if let Some(page) = &mut self.page {
                        page.profiles.selected = choice;
                    }
                    self.request_redraw();
                }
                AfterAsk::NewDialog => self.open_profile_dialog(),
                AfterAsk::ConfirmDelete(id) => self.ask_delete_profile(&id),
                AfterAsk::RevealFailed => {
                    let message = self.stack.as_ref().map(|s| {
                        s.renderer
                            .strings()
                            .tr("profile.page.revealFailed")
                            .to_owned()
                    });
                    if let Some(message) = message {
                        self.toasts.push(
                            ToastSpec::new(ToastKind::Warning, message),
                            self.start.elapsed(),
                        );
                    }
                    self.request_redraw();
                }
            }
        }
    }

    /// The name the Profiles page's field holds is saved before the page goes (11.3).
    fn flush_profile_name(&mut self) {
        let ask = self
            .page
            .as_mut()
            .and_then(|p| p.profiles.flush_name(&self.profiles));
        if let Some(ask) = ask {
            self.on_profile_asks(std::slice::from_ref(&ask));
        }
    }

    // ------------------------------------------------------------------------------- the tabs

    /// The list of profiles changed (created, deleted): the shortcut tables follow its length. The
    /// band and the OS title read the list at every frame, so a rename or a recolour shows at the
    /// next one.
    fn profiles_changed(&mut self) {
        let (with_copy, without_copy) =
            shortcut_tables(cfg!(target_os = "macos"), self.profiles.list.len());
        self.shortcuts = with_copy;
        self.shortcuts_no_copy = without_copy;
        if self.menu.as_ref().is_some_and(|m| lists_profiles(m.kind)) {
            self.menu = None;
        }
        self.request_redraw();
    }

    /// The New Profile dialog, over whatever is on screen: a fresh id is reserved in memory (no
    /// directory, no list entry until the button). Nothing without a config directory or when the
    /// OS gives no randomness.
    fn open_profile_dialog(&mut self) {
        let Some(config) = self.config_dir.as_deref() else {
            return;
        };
        let id = match create::reserve_id(config, &self.profiles) {
            Ok(id) => id,
            Err(e) => {
                eprintln!("luneterm: profile id: {:?}", e.kind());
                return;
            }
        };
        let sources = create::copy_sources(&self.profiles, self.real.as_ref());
        self.modal = Some(ModalState::NewProfile {
            draft: Box::new(Draft::new(id, &self.profiles, &sources)),
            frames: 0,
        });
        self.request_redraw();
    }

    /// The dialog's button: `create`, then a tab in the new profile. On a failure the dialog
    /// stays, with what went wrong.
    fn confirm_profile(&mut self, mut draft: Box<Draft>, frames: u32) {
        let Some(config) = self.config_dir.clone() else {
            return;
        };
        let env = create::Env {
            config_dir: &config,
            real: self.real.as_ref(),
            os: Os::HOST,
        };
        let persist = &self.persist;
        let made = create::create(&mut self.profiles, &draft, &env, &mut |p| {
            persist.save_profiles(p);
        });
        match made {
            Ok(created) => {
                self.profile_outcomes
                    .insert(created.id.clone(), created.outcomes);
                self.profiles_changed();
                // The new tab is what the user wants to see (D31).
                self.close_page();
                self.new_tab_request_at(NewTabPlace::From(self.tabs.active()), Some(created.id));
            }
            Err(failure) => {
                draft.failure = Some(failure);
                self.modal = Some(ModalState::NewProfile { draft, frames });
            }
        }
    }

    /// The one question before profile `id` is deleted (D12', 10.6): how many tabs close and the
    /// home folder that is erased. Nothing for Default (not a `ProfileId`), a profile not listed
    /// or one being deleted, and without a config directory or a window.
    fn ask_delete_profile(&mut self, id: &ProfileId) {
        let (Some(config), Some(stack)) = (self.config_dir.as_deref(), &self.stack) else {
            return;
        };
        let Some(profile) = self.profiles.usable(id) else {
            return;
        };
        let strings = stack.renderer.strings();
        let tabs = self
            .tabs
            .iter()
            .filter(|(_, t)| t.profile() == Some(id))
            .count();
        let config = std::path::absolute(config).unwrap_or_else(|_| config.to_path_buf());
        let real_home = self.real.as_ref().map(|r| r.home.as_path());
        self.modal = Some(ModalState::DeleteProfile {
            id: id.clone(),
            title: delete::confirm_title(strings, &profile.name),
            message: delete::confirm_message(strings, tabs, &config, id, real_home),
        });
        self.request_redraw();
    }

    /// The confirm of the delete question (10.4, UI step 1): refuse a Luneterm started inside the
    /// profile at once; else mark it deleting, open a Default tab first when its tabs are all the
    /// tabs, take its tabs out without a question and without `retire`, save the workspace, and
    /// hand their sessions to the worker. The worker's messages come back as
    /// [`UserEvent::ProfileDelete`].
    fn begin_delete_profile(&mut self, id: &ProfileId, event_loop: &ActiveEventLoop) {
        let Some(config) = self.config_dir.as_deref() else {
            return;
        };
        let config = std::path::absolute(config).unwrap_or_else(|_| config.to_path_buf());
        let Some(name) = self.profiles.get(id).map(|p| p.name.clone()) else {
            return;
        };
        let tabs: Vec<(TabId, Option<&ProfileId>)> = self
            .tabs
            .iter()
            .map(|(t, tab)| (t, tab.profile()))
            .collect();
        let plan = delete::begin(&mut self.profiles, id, &tabs, &config, self.real.as_ref());
        let (close, open_default) = match plan {
            delete::Begin::Nothing => return,
            delete::Begin::Refused(why) => {
                let message = self.stack.as_ref().map(|stack| {
                    delete::not_deleted_notice(stack.renderer.strings(), &name, why, false)
                });
                if let Some(message) = message {
                    self.toasts.push(
                        ToastSpec::new(ToastKind::Warning, message),
                        self.start.elapsed(),
                    );
                }
                self.request_redraw();
                return;
            }
            delete::Begin::Go {
                close,
                open_default,
            } => (close, open_default),
        };
        // A new tab waiting for its directory check in this profile is not opened.
        if self
            .pending_new
            .as_ref()
            .is_some_and(|(_, _, p)| p.as_ref() == Some(id))
        {
            self.pending_new = None;
        }
        let before = self.tabs.active();
        if open_default {
            // The app stays: its last tabs are the profile's.
            self.open_tab(None, None, &NewTabPlace::From(before), None);
        }
        let mut sessions = Vec::new();
        for tab_id in &close {
            if let Some(tab) = take_tab(&mut self.tabs, &mut self.guard, *tab_id)
                && let Some(session) = tab.session
            {
                sessions.push(session);
            }
        }
        if self.tabs.is_empty() {
            // No Default tab could be opened (no window): the app leaves, the worker still runs
            // until the process ends; nothing on disk changes before the children are seen gone.
            event_loop.exit();
        } else {
            self.drop_overlays_of_gone_tabs();
            self.active_changed(before);
        }
        self.workspace_changed(true);
        self.flush_workspace(true);
        let job = delete::Job {
            config_dir: config,
            id: id.clone(),
            name: name.clone(),
            real: self.real.clone(),
            sessions,
        };
        let proxy = self.proxy.clone();
        if let Err(e) = delete::spawn(job, move |m| {
            let _ = proxy.send_event(UserEvent::ProfileDelete(m));
        }) {
            eprintln!("luneterm: profile delete thread: {:?}", e.kind());
            let message = delete::Message::Done {
                id: id.clone(),
                name,
                tabs_closed: !close.is_empty(),
                done: delete::Done::NotDeleted(delete::NotDeleted::Io(e.kind())),
            };
            self.on_profile_delete(&message);
        }
        self.request_redraw();
    }

    /// A message of the delete's worker (10.4, UI steps 4 and 6): the commit takes the profile
    /// out of the list and saves it; the end clears the mark and says what went wrong, if anything.
    fn on_profile_delete(&mut self, message: &delete::Message) {
        if let Some(page) = &mut self.page {
            // Before the commit takes the profile out of the list (11.3a).
            move_selection_on_commit(&mut page.profiles.selected, &self.profiles, message);
        }
        let strings = match &self.stack {
            Some(stack) => stack.renderer.strings().clone(),
            None => crate::strings::english(),
        };
        let real_home = self.real.as_ref().map(|r| r.home.clone());
        match delete::on_message(&mut self.profiles, message, &strings, real_home.as_deref()) {
            delete::Effect::Save => {
                if let delete::Message::Committed(id) = message {
                    self.profile_outcomes.remove(id);
                }
                self.persist.save_profiles(&self.profiles);
                self.profiles_changed();
            }
            delete::Effect::Notice(text) => {
                self.toasts.push(
                    ToastSpec::new(ToastKind::Warning, text),
                    self.start.elapsed(),
                );
                self.request_redraw();
            }
            delete::Effect::Nothing => self.request_redraw(),
        }
    }

    /// A new tab was asked for by `source`, from the active tab ([`NewTabPlace::From`]); its
    /// profile follows from the source ([`profile_for_new_tab`]).
    fn new_tab_request(&mut self, source: NewTabSource) {
        let active = self.tabs.active_item().and_then(|t| t.profile());
        let profile = profile_for_new_tab(source, &self.profiles, active);
        self.new_tab_request_at(NewTabPlace::From(self.tabs.active()), profile);
    }

    /// A tab in the profile at `position` (1 is Default, the list follows), where a plain new tab
    /// would go. A position with no profile does nothing.
    fn new_tab_in_position(&mut self, position: usize) {
        self.new_tab_in_position_at(position, false);
    }

    /// [`Self::new_tab_in_position`], at the end in no group when `at_end` (the pane caption's
    /// picker), else after the active tab.
    fn new_tab_in_position_at(&mut self, position: usize, at_end: bool) {
        if let Some(profile) = profile_at_position(&self.profiles, position) {
            self.new_tab_request_at(picker_pick_place(at_end, self.tabs.active()), profile);
        }
    }

    /// Opens the New Tab picker ([`picker_menu`]); `at_end`: see [`OpenMenu::at_end`].
    fn open_picker(&mut self, pane: bool, place: MenuPlace, group: Option<GroupId>, at_end: bool) {
        if let Some(menu) = picker_menu(&self.tabs, &self.profiles, pane, place, group, at_end) {
            self.menu = Some(menu);
            self.request_redraw();
        }
    }

    /// A new tab was asked for, to go to `place`: in the active tab's directory when the shell
    /// reported one that checks out (off the UI thread, [`CwdCheck`]), else in the default one.
    fn new_tab_request_at(&mut self, place: NewTabPlace, profile: Option<ProfileId>) {
        if self.pending_new.is_some() || self.win.is_none() {
            return;
        }
        let now = Instant::now();
        let raw = self
            .tabs
            .active_item()
            .and_then(|t| t.cwd.as_deref())
            .filter(|raw| cwd::syntax(raw).is_some())
            .map(str::to_owned);
        let check = raw.and_then(|raw| {
            let proxy = self.proxy.clone();
            CwdCheck::start(raw, now, move || {
                let _ = proxy.send_event(UserEvent::Wake);
            })
            .ok()
        });
        match check {
            Some(check) => {
                self.pending_new = Some((check, place, profile));
                // The check's timeout reaches the event loop only through a frame's
                // `pending_flow`: every new-tab path (the strip, the menu and the shortcut) asks
                // for one, or a worker hung in `stat` would wake nothing.
                self.request_redraw();
            }
            None => {
                self.open_tab(None, None, &place, profile);
                self.workspace_changed(true);
            }
        }
    }

    /// Spawns a shell and adds its tab, active, at the window's grid size: a restored tab at the
    /// end, a new one where `place` says (D22). On failure the tab's grid tells why (D12) and it
    /// can be closed.
    /// `restored` is the saved tab this one comes back as: its launch directory and its name.
    /// The tab's id, or `None` when none was made (no window yet). `profile` is the profile it
    /// runs in (`None`: Default); a restored tab's is its own.
    fn open_tab(
        &mut self,
        dir: Option<PathBuf>,
        restored: Option<&TabState>,
        place: &NewTabPlace,
        profile: Option<ProfileId>,
    ) -> Option<TabId> {
        // A shell is never refused (only a program is).
        let Some(Ok(tab)) = self.new_tab(dir, restored, None, profile) else {
            return None;
        };
        let failed = tab.failure.is_some();
        let before = self.tabs.active();
        let id = if restored.is_some() {
            self.tabs.push(tab)
        } else {
            place_new_tab(&mut self.tabs, tab, place)
        };
        if failed {
            // Ledger 12: while this tab shows its failure the workspace is not written.
            self.guard.spawn_failed(id);
        }
        self.active_changed(before);
        Some(id)
    }

    /// A tab with its child started at the window's grid size, not yet in the list: the user's
    /// shell, or `program` (a control tab's). `profile` is where a shell runs (`None`: Default; a
    /// program tab never has one, D16). `None` without a window; a refused program starts
    /// nothing. A child that fails to start leaves the tab with its failure (D12). The child is
    /// told the id [`TabSet::next_id`] gives, so the caller adds the tab before any other.
    fn new_tab(
        &mut self,
        dir: Option<PathBuf>,
        restored: Option<&TabState>,
        program: Option<&ProgramSpec>,
        profile: Option<ProfileId>,
    ) -> Option<Result<Tab, Refused>> {
        let (Some(win), Some(stack)) = (&self.win, &mut self.stack) else {
            return None;
        };
        let scale = win.window.scale_factor() as f32;
        let size = win.window.inner_size();
        let logical = (size.width as f32 / scale, size.height as f32 / scale);
        let geometry = stack.renderer.place(logical, scale).geometry();
        let adapter = stack.renderer.gpu.adapter.get_info();

        let profile = profile.filter(|_| program.is_none());
        let mut tab = Tab::empty_in(palettes::theme_of(&self.settings.palette), profile.clone());
        tab.focused = self.focused;
        tab.launch_dir = match restored {
            Some(saved) => saved.working_directory.clone(),
            None => dir
                .as_deref()
                .and_then(Path::to_str)
                .map(str::to_owned)
                .or_else(|| {
                    (!self.settings.default_cwd.is_empty())
                        .then(|| self.settings.default_cwd.clone())
                }),
        };
        // Started in `dir`: that is where the shell is until it says otherwise.
        tab.cwd = dir.as_deref().and_then(Path::to_str).map(str::to_owned);
        if let Some(title) = restored.and_then(|r| r.manual_title.as_deref()) {
            tab.rename(title);
        }
        // The shell (and conhost on Windows) is created unthrottled: the idle class is inherited.
        let tab_env = spawn::tab_env(&self.bin, &self.instance, self.tabs.next_id());
        // `prepare` and `reconcile` run here on the UI thread, beside the spawn (6.4a): a restore
        // batch brings one profile in line once.
        let reconcile = profile.as_ref().is_some_and(|id| self.batch.needed(id));
        // A profile being deleted is as good as gone: no spawn (D20).
        let listed = profile.as_ref().map(|id| self.profiles.usable(id));
        let real = self.real.as_ref();
        let settings = &self.settings;
        let config_dir = self.config_dir.as_deref();
        let (launched, outcomes) = self.efficiency.lifted(Instant::now(), || match program {
            None => match (listed, config_dir) {
                (None, _) => (
                    spawn::launch_with(
                        &PortablePtyBackend,
                        settings,
                        geometry.pty_size(),
                        dir.as_deref(),
                        config_dir,
                        &tab_env,
                        None,
                    )
                    .map_err(ProgramFailure::Spawn),
                    None,
                ),
                (Some(Some(profile)), Some(config)) => {
                    let start = ProfileStart {
                        profile,
                        real,
                        reconcile,
                    };
                    let (launched, outcomes) = spawn::launch_in_profile(
                        &PortablePtyBackend,
                        settings,
                        geometry.pty_size(),
                        dir.as_deref(),
                        config,
                        &tab_env,
                        &start,
                    );
                    (launched.map_err(ProgramFailure::Spawn), outcomes)
                }
                // Fail closed (D20): a profile that is not listed (deleted since), or no config
                // directory to keep a home in, is no spawn.
                (Some(_), _) => (
                    Err(ProgramFailure::Spawn(spawn::profile_unavailable())),
                    None,
                ),
            },
            Some(spec) => (
                spawn::launch_program(
                    &PortablePtyBackend,
                    settings,
                    geometry.pty_size(),
                    spec,
                    &tab_env,
                    None,
                ),
                None,
            ),
        });
        if let (Some(id), Some(outcomes)) = (&profile, outcomes) {
            self.profile_outcomes.insert(id.clone(), outcomes);
        }
        // A keychain of the profile's own (macOS), made off the UI thread once the spawn has made
        // the home (a spawn that went through did); a failure never blocks the tab. Here, not in
        // `prepare_profile`, so the spawn tests never run `security`.
        #[cfg(target_os = "macos")]
        if let (Some(id), Some(config), None, true) = (
            &profile,
            self.config_dir.as_deref(),
            &program,
            launched.is_ok(),
        ) {
            profiles::keychain::ensure_for_profile(config, id);
        }
        match launched {
            Err(ProgramFailure::Refused(refused)) => return Some(Err(refused)),
            Err(ProgramFailure::Spawn(failure)) => {
                // A program's path is the caller's text: it is not logged.
                let what = if program.is_some() {
                    "a program tab"
                } else {
                    failure.program.as_str()
                };
                eprintln!(
                    "luneterm: failed to start a shell: {:?} ({what})",
                    failure.kind
                );
                tab.failure = Some(failure);
            }
            Ok((pty, started)) => {
                let pid = pty.process_id();
                let proxy = self.proxy.clone();
                let config = SessionConfig {
                    geometry,
                    scrollback: self.settings.scrollback as usize,
                    xtversion: spawn::xtversion(),
                    clipboard_write: self.settings.osc_clipboard,
                    windows_pty: spawn::windows_pty(),
                    palette: HostPalette::from_theme(&tab.theme),
                    focused: self.focused,
                };
                let waker = Box::new(move || {
                    let _ = proxy.send_event(UserEvent::Wake);
                });
                // Its threads need no lift: a new thread starts at the default QoS on macOS (not
                // its creator's, measured) and Windows has one priority class per process.
                match Session::start(pty, config, waker) {
                    Ok(session) => {
                        let shell = if program.is_some() {
                            "(program tab)".to_owned()
                        } else if started == "login shell" {
                            std::env::var("SHELL").unwrap_or(started)
                        } else {
                            started
                        };
                        eprintln!(
                            "luneterm: gpu {} ({:?}); shell {shell} (pid {}); grid {}x{}",
                            adapter.name,
                            adapter.backend,
                            pid.map_or_else(|| "?".to_owned(), |p| p.to_string()),
                            geometry.cols,
                            geometry.rows
                        );
                        tab.session = Some(session);
                        tab.sent_geometry = Some(geometry);
                        tab.pid = pid;
                    }
                    Err(e) => {
                        tab.failure = Some(SpawnFailure {
                            kind: e.kind(),
                            program: "session".to_owned(),
                        });
                        eprintln!("luneterm: session: {:?}", e.kind());
                    }
                }
            }
        }
        Some(Ok(tab))
    }

    /// The tabs of the last run come back: each starts in its live directory, else the one it was
    /// started in, else the default (the directories are checked on a thread of their own, since a
    /// check stats the disk), with the name the user gave it and in its group. With nothing to
    /// restore, one tab.
    fn start_tabs(&mut self) {
        let Some(workspace) = self.startup_workspace.take() else {
            self.open_tab(None, None, &NewTabPlace::From(None), None);
            return;
        };
        // A tab of a profile that is not listed is already gone from it (`Persist::load`, D7).
        let saved = workspace.tabs.clone();
        let (tx, rx) = mpsc::channel();
        let checked = saved.clone();
        let spawned = thread::Builder::new()
            .name("luneterm-restore".into())
            .spawn(move || {
                let _ = tx.send(restore_dirs(&checked, &|p| cwd::validated(p)));
            });
        let dirs = spawned
            .ok()
            .and_then(|_| rx.recv_timeout(RESTORE_CHECK_WAIT).ok())
            .unwrap_or_else(|| vec![None; saved.len()]);
        // Restoring a workspace is a batch of programmatic switches: none of them fades.
        self.restoring = true;
        self.batch.begin();
        let ids: Vec<Option<TabId>> = saved
            .iter()
            .zip(dirs)
            .map(|(state, dir)| {
                let profile = state.profile.as_deref().and_then(ProfileId::parse);
                self.open_tab(dir, Some(state), &NewTabPlace::From(None), profile)
            })
            .collect();
        self.batch.end();
        let before = self.tabs.active();
        restore_layout(&mut self.tabs, &ids, &workspace);
        self.active_changed(before);
        self.restoring = false;
        // What was restored is what the file says: nothing to write yet.
        self.ws_dirty = false;
    }

    /// Something the workspace saves changed: the tabs, their order, the active one, a name, or a
    /// group (its tabs, colour or collapsed state). `user`: the user did it (not a shell dying, a
    /// directory report or a `ctl` request).
    fn workspace_changed(&mut self, user: bool) {
        if self.ws_frozen {
            return;
        }
        if user {
            self.guard.user_acted();
            self.persist.arm_workspace();
        }
        self.ws_dirty = true;
    }

    /// Writes the workspace when it changed, at most once a [`WORKSPACE_DEBOUNCE`] (always when
    /// `force`). Ledger 12: nothing goes out while the guard says a tab failed.
    fn flush_workspace(&mut self, force: bool) {
        if self.ws_frozen || !self.ws_dirty {
            return;
        }
        let now = Instant::now();
        if !force && now.saturating_duration_since(self.ws_last_write) < WORKSPACE_DEBOUNCE {
            return;
        }
        self.ws_dirty = false;
        self.ws_last_write = now;
        let infos = tab_infos(&self.tabs);
        let active = self
            .tabs
            .active()
            .and_then(|a| self.tabs.index_of(a))
            .unwrap_or(0);
        if let Some(ws) = snapshot(
            &infos,
            active,
            &self.guard,
            self.persist.workspace_unknown(),
        ) {
            self.persist.save_workspace(&ws);
        }
    }

    /// The last tabs are about to close with the app: write what is open now and stop writing, so
    /// closing them does not save an empty list (the next start brings them back).
    fn freeze_workspace(&mut self) {
        self.flush_workspace(true);
        self.ws_frozen = true;
    }

    /// The active tab changed from `before`: what belonged to the old tab's pointer and keyboard
    /// state is dropped, the sessions' visibility and focus follow, and the new tab's grid is
    /// drawn from scratch.
    fn active_changed(&mut self, before: Option<TabId>) {
        let now = self.tabs.active();
        if now == before {
            return;
        }
        self.pane_reveal = true;
        if let (Some(t), Some(new)) = (&mut self.trace, now) {
            t.switched(new, Instant::now());
        }
        // Every way of leaving a tab comes through here. A tab that was closed has nobody to tell.
        if let Some(id) = before.filter(|id| self.tabs.get(*id).is_some()) {
            self.end_holds_of(id);
        }
        // The crossfade between the old tab's content and the new one's. The first tab and a
        // restored workspace do not fade; a tab that was closed has nothing to fade out, so the
        // new one fades in alone (Lunegit's `ApplyCarouselVisibility`).
        if let Some(new) = now
            && before.is_some()
            && !self.restoring
        {
            let old = before.filter(|id| self.tabs.get(*id).is_some());
            self.fade.switch(
                Instant::now(),
                fade::duration(self.settings.motion),
                old,
                new,
            );
            if let Some(tab) = old.and_then(|id| self.tabs.get_mut(id)) {
                // Its grid is drawn by a view of its own from here on: every row again.
                tab.grid.mark_all_dirty();
            }
        }
        self.preedit = None;
        self.mouse_captured = false;
        self.selecting = false;
        self.pending_link = None;
        self.tip_hidden = true;
        if let Some(tab) = before.and_then(|id| self.tabs.get_mut(id)) {
            tab.hide_link_hover();
        }
        self.clicks.reset();
        self.thumb_drag = None;
        self.mouse = MouseState::default();
        self.wheel = WheelState::default();
        self.blink = Blink::default();
        if let Some(tab) = before.and_then(|id| self.tabs.get_mut(id)) {
            tab.set_focus(false);
        }
        let focused = self.focused;
        if let Some(tab) = self.tabs.active_item_mut() {
            tab.set_focus(focused);
            tab.grid.mark_all_dirty();
            if let Some(stack) = &mut self.stack
                && stack.renderer.term_theme() != &tab.theme
            {
                stack.renderer.set_term_theme(tab.theme.clone());
            }
        }
        self.refresh_visibility();
        self.request_redraw();
    }

    /// [`show_only_active`] for the window as it is.
    fn refresh_visibility(&mut self) {
        show_only_active(&mut self.tabs, self.occluded);
    }

    /// Closes the tabs `ids` that are open, asking first when the setting and the tabs say so.
    fn request_close(&mut self, ids: Vec<TabId>, event_loop: &ActiveEventLoop) {
        let plan = plan_close(ids, self.settings.confirm_close, |id| {
            self.tabs.get(id).is_some_and(Tab::needs_confirm)
        });
        match plan {
            ClosePlan::Now(ids) => self.close_tabs(&ids, event_loop, true),
            ClosePlan::Ask { ids, n } => {
                self.modal = Some(ModalState::Confirm {
                    ids,
                    message: confirm_message(n),
                    dont_ask: false,
                });
                self.request_redraw();
            }
        }
    }

    /// Closes `ids` now. The last tab closing exits the app.
    fn close_tabs(&mut self, ids: &[TabId], event_loop: &ActiveEventLoop, user: bool) {
        let before = self.tabs.active();
        if ids.len() >= self.tabs.len() && self.tabs.ids().iter().all(|id| ids.contains(id)) {
            self.freeze_workspace();
        }
        for id in ids {
            let Some(tab) = take_tab(&mut self.tabs, &mut self.guard, *id) else {
                continue;
            };
            if let Some(session) = tab.session {
                if self.tabs.is_empty() {
                    // The app is leaving: `shutdown` closes it with a wait.
                    self.leaving.push(session);
                } else {
                    retire(session);
                }
            }
        }
        if self.tabs.is_empty() {
            event_loop.exit();
            return;
        }
        self.drop_overlays_of_gone_tabs();
        self.workspace_changed(user);
        self.active_changed(before);
        self.request_redraw();
    }

    /// A dialog or a menu about tabs or a group that are all gone has nothing to act on: it
    /// closes. One path for every way a tab goes without the user (its child exits, `ctl`).
    fn drop_overlays_of_gone_tabs(&mut self) {
        let strings = self.stack.as_ref().map(|s| s.renderer.strings());
        if let Some(modal) = &mut self.modal
            && modal_is_moot(&self.tabs, modal, strings)
        {
            self.modal = None;
        }
        if self
            .menu
            .as_ref()
            .is_some_and(|m| menu_is_moot(&self.tabs, m))
        {
            self.menu = None;
        }
    }

    // ------------------------------------------------------------------------------ control

    /// A `luneterm ctl` request: answered from the tabs (`ctl::handler`), then what it asks is
    /// done. One that is overdue or given up on is dropped unanswered: its client has been told
    /// "did not answer", so nothing may happen after it.
    fn control(&mut self, call: Call, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if event_loop.exiting() || !call.take(now) {
            return;
        }
        let ctx = Ctx {
            control_on: self.settings.tab_control,
            window: self.win.is_some() && self.stack.is_some(),
            version: spawn::VERSION,
            instance: &self.instance,
            now,
        };
        let before = self.tabs.active();
        let (reply, effects) =
            match control::handle(&mut self.tabs, call.request.clone(), call.cwd_ok, &ctx) {
                Outcome::Answer(reply, effects) => (reply, effects),
                Outcome::Spawn(spec) => match self.control_tab(&spec) {
                    Ok(tab) => {
                        let placed = place_control_tab(&mut self.tabs, tab, &spec, self.occluded);
                        // A shell tab is saved like any tab; a program tab is not (D15).
                        self.workspace_changed(false);
                        placed
                    }
                    Err(reply) => (reply, Vec::new()),
                },
            };
        // Answered before the effects: closing the last tab ends the app.
        call.answer(reply);
        self.active_changed(before);
        for effect in effects {
            match effect {
                ControlEffect::Close(ids) => self.close_tabs(&ids, event_loop, false),
                // Only a `tab focus` or a `tab new --focus` asks for this. The OS may still
                // decline to bring the app to the front (CC5).
                ControlEffect::Raise => {
                    if let Some(win) = &self.win {
                        win.window.set_minimized(false);
                        raise::app_to_front();
                        win.window.focus_window();
                    }
                }
                // The handler made it active and expanded its group (both saved); the side pane
                // scrolls to the active row, also when the tab was active already.
                ControlEffect::Reveal(_) => {
                    self.pane_reveal = true;
                    self.workspace_changed(false);
                }
                ControlEffect::Hold => self.input_hold_until = Some(now + INPUT_HOLD),
                ControlEffect::Regrouped(id) => {
                    if self.tabs.get(id).is_some_and(|t| !t.program) {
                        self.workspace_changed(false);
                    }
                }
            }
        }
        // A regroup can empty the group a dialog or menu is about.
        self.drop_overlays_of_gone_tabs();
        self.request_redraw();
    }

    /// The tab a `tab new` asked for, its child started, or the reply that says why there is
    /// none. A child that does not start is no tab: the caller hears it (1).
    fn control_tab(&mut self, spec: &OpenSpec) -> Result<Tab, Reply> {
        let program = (!spec.argv.is_empty()).then(|| ProgramSpec {
            cwd: spec.cwd.clone(),
            argv: spec.argv.clone(),
        });
        let refused = |code: Code, reason: &str| Err(Reply::new(code, reason));
        match self.new_tab(Some(spec.cwd.clone()), None, program.as_ref(), None) {
            None => refused(Code::Failed, "Luneterm is starting"),
            Some(Err(Refused::BatchFile)) => refused(
                Code::Usage,
                "a .bat or .cmd program is refused (cmd.exe would parse its arguments again)",
            ),
            Some(Err(Refused::NotFound)) => refused(Code::Failed, "program not found"),
            Some(Err(Refused::Directory)) => {
                refused(Code::Usage, "--cwd cannot be handed to the shell")
            }
            Some(Ok(tab)) if tab.session.is_none() => {
                refused(Code::Failed, "the tab's program could not be started")
            }
            Some(Ok(mut tab)) => {
                tab.origin = Origin::Control;
                tab.program = program.is_some();
                if let Some(title) = &spec.title {
                    tab.rename(title);
                }
                Ok(tab)
            }
        }
    }

    /// Typed, pasted or composed input for tab `id`, unless the hold drops it.
    fn send_input_to(&mut self, id: TabId, command: Command) {
        if admit_input(self.input_hold_until, self.tabs.get_mut(id), Instant::now()) {
            self.send_to(id, command);
        }
    }

    /// [`App::send_input_to`] the active tab.
    fn send_input(&mut self, command: Command) {
        if let Some(id) = self.tabs.active() {
            self.send_input_to(id, command);
        }
    }

    /// What the user asked of the strip this frame.
    fn tab_event(&mut self, event: TabEvent, event_loop: &ActiveEventLoop) {
        let before = self.tabs.active();
        match event {
            TabEvent::Activate(key) => {
                self.tabs.activate(key.0);
                self.active_changed(before);
                self.workspace_changed(true);
            }
            TabEvent::Close(key) => self.request_close(vec![key.0], event_loop),
            TabEvent::New => self.new_tab_request(NewTabSource::Strip),
            TabEvent::Reorder { from, to } => {
                self.tabs.reorder_bar(from, to);
                self.workspace_changed(true);
            }
        }
        self.request_redraw();
    }

    /// Sends the user to tab `id` (a toast's "Go to tab", an inbox entry): its group is
    /// expanded and the pane shows its row (D21), then it is activated and saved.
    fn go_to_tab(&mut self, id: TabId, event_loop: &ActiveEventLoop) {
        self.tabs.expand_for(id);
        self.pane_reveal = true;
        self.tab_event(TabEvent::Activate(TabKey(id)), event_loop);
    }

    /// What the user asked of the side pane's list this frame.
    fn pane_event(&mut self, event: PaneEvent, event_loop: &ActiveEventLoop) {
        match event {
            PaneEvent::Activate(id) => {
                // A press on a row leaves the settings page (D31).
                self.close_page();
                self.tab_event(TabEvent::Activate(TabKey(id)), event_loop);
            }
            PaneEvent::Close(id) => self.tab_event(TabEvent::Close(TabKey(id)), event_loop),
            PaneEvent::ToggleGroup(g) => {
                if let Some(collapsed) = self.tabs.group(g).map(|g| g.collapsed) {
                    self.run_group_op(GroupOp::SetCollapsed(g, !collapsed));
                }
            }
            PaneEvent::NewTabIn(g) => self.run_group_op(GroupOp::NewTab(g)),
            PaneEvent::NewTab => {
                self.close_page();
                let profile = profile_for_new_tab(NewTabSource::PaneCaption, &self.profiles, None);
                self.new_tab_request_at(NewTabPlace::From(None), profile);
            }
            PaneEvent::GroupMenu { id, at } => {
                if let Some(menu) = group_menu(&self.tabs, id, at) {
                    self.menu = Some(menu);
                }
            }
            // The caption's picker places a pick as the caption's button does.
            PaneEvent::ProfileMenu(at) => {
                self.open_picker(true, split_button::menu_place(at, false), None, true);
            }
            PaneEvent::GroupProfileMenu { id, at } => {
                self.open_picker(true, MenuPlace::At(at), Some(id), false);
            }
            // Reported by every frame of a drag: `redraw` reads it, and it asks for no frame.
            PaneEvent::Dragging => return,
            PaneEvent::Drop { item, index, group } => {
                if pane::commit(&mut self.tabs, item, index, group) {
                    self.workspace_changed(true);
                    // A tab dragged out can take its group with it.
                    self.drop_overlays_of_gone_tabs();
                }
            }
        }
        self.request_redraw();
    }

    /// A pick of the tab menu opened on `target`: it acts on that tab, not on the active one.
    fn run_tab_menu_action(
        &mut self,
        action: MenuAction,
        target: TabId,
        event_loop: &ActiveEventLoop,
    ) {
        // The tab may be gone since the menu opened.
        if self.tabs.get(target).is_none() {
            return;
        }
        let before = self.tabs.active();
        match menus::tab_op(action, target) {
            Some(TabOp::Close(id)) => self.request_close(vec![id], event_loop),
            Some(TabOp::CloseOthers(keep)) => {
                let ids = self
                    .tabs
                    .ids()
                    .into_iter()
                    .filter(|id| *id != keep)
                    .collect();
                self.request_close(ids, event_loop);
            }
            Some(TabOp::CloseAll) => self.request_close(self.tabs.ids(), event_loop),
            Some(TabOp::Rename(id)) => self.open_rename(id),
            Some(TabOp::ActivateThen(id, action)) => {
                self.tabs.activate(id);
                self.active_changed(before);
                self.run_menu_action(action, false, event_loop);
            }
            Some(TabOp::AddToNewGroup(id)) => self.open_group_editor(GroupTarget::Tab(id)),
            Some(TabOp::AddToGroup(id, g)) => {
                if let Some(name) = self.tabs.group(g).map(|g| g.name.clone()) {
                    self.tabs.set_group(id, &name);
                    self.workspace_changed(true);
                }
            }
            Some(TabOp::RemoveFromGroup(id)) => {
                if self.tabs.group_of(id).is_some() {
                    self.tabs.ungroup(id);
                    self.workspace_changed(true);
                }
            }
            None => {}
        }
        self.request_redraw();
    }

    /// An app shortcut (D13).
    fn app_command(&mut self, cmd: AppCommand, event_loop: &ActiveEventLoop) {
        let before = self.tabs.active();
        match cmd {
            AppCommand::Paste => {
                if let Some(id) = self.tabs.active().filter(|_| self.has_session()) {
                    self.paste.request(id);
                    self.request_redraw();
                }
            }
            AppCommand::Copy => {
                // The table has this chord only while something is selected (`on_key`).
                if self.has_selection() {
                    self.send(Command::CopySelection);
                }
            }
            AppCommand::Scroll(scroll) => self.send(Command::Scroll(scroll)),
            AppCommand::NewTab => self.new_tab_request(NewTabSource::Shortcut),
            AppCommand::NewTabInProfile(n) => self.new_tab_in_position(n),
            // At the New Tab button of the view, as the last frame drew it.
            AppCommand::ProfileMenu => {
                if let Some((pane, at)) = self.new_tab_button {
                    self.open_picker(pane, split_button::menu_place(at, false), None, false);
                }
            }
            AppCommand::CloseTab => {
                if let Some(id) = self.tabs.active() {
                    self.request_close(vec![id], event_loop);
                }
            }
            AppCommand::NextTab => self.tabs.activate_step(1),
            AppCommand::PrevTab => self.tabs.activate_step(-1),
            AppCommand::SelectTab(i) => {
                self.tabs.activate_index(i);
            }
            AppCommand::Settings => {
                if self.page.is_some() {
                    self.close_page();
                } else {
                    self.open_page(Section::General);
                }
            }
            AppCommand::TogglePane => self.set_pane_shown(!self.settings.pane_wanted()),
        }
        if self.tabs.active() != before {
            self.workspace_changed(true);
        }
        self.active_changed(before);
    }

    /// The dialog's answer: a confirm acts, a cancel closes it.
    fn resolve_modal(&mut self, out: ModalOut, event_loop: &ActiveEventLoop) {
        if !out.confirmed && !out.cancelled {
            return;
        }
        // The editor never takes a name that cannot be used: it stays open.
        if out.confirmed
            && let Some(ModalState::GroupEditor { target, text, .. }) = &self.modal
            && editor_name_problem(&self.tabs, *target, text).is_some()
        {
            return;
        }
        // The profile dialog never takes a name that cannot be used either.
        if out.confirmed
            && let Some(ModalState::NewProfile { draft, .. }) = &self.modal
            && self.profiles.valid_name(&draft.name, None).is_err()
        {
            return;
        }
        let modal = self.modal.take();
        if out.confirmed {
            match modal {
                Some(ModalState::NewProfile { draft, frames }) => {
                    self.confirm_profile(draft, frames);
                }
                Some(ModalState::DeleteProfile { id, .. }) => {
                    self.begin_delete_profile(&id, event_loop);
                }
                Some(ModalState::Confirm { ids, dont_ask, .. }) => {
                    if dont_ask {
                        self.settings.confirm_close = false;
                        self.persist.save_settings(&self.settings);
                    }
                    self.close_tabs(&ids, event_loop, true);
                }
                Some(ModalState::Rename { id, text, .. }) => {
                    if let Some(tab) = self.tabs.get_mut(id) {
                        tab.rename(&text);
                        self.workspace_changed(true);
                    }
                }
                Some(ModalState::GroupEditor {
                    target,
                    text,
                    color,
                    ..
                }) => self.apply_group_editor(target, text, color),
                Some(ModalState::CloseGroup { group, ids, .. }) => {
                    // The tabs asked about that are still its members; one answer for all,
                    // with no further question about what they run.
                    let ids: Vec<TabId> = ids
                        .into_iter()
                        .filter(|id| self.tabs.group_of(*id) == Some(group))
                        .collect();
                    self.close_tabs(&ids, event_loop, true);
                }
                None => {}
            }
        }
        self.request_redraw();
    }

    // ------------------------------------------------------------------------- the sessions

    /// Takes every tab's published Update and applies it; a hidden tab's mirror must keep up
    /// too (I7). Closes the tabs whose child exited, starts a waiting new tab whose directory
    /// check answered. Returns whether a frame is worth drawing.
    fn pump(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let active = self.tabs.active();
        let mut seen = Vec::new();
        for (id, tab) in self.tabs.iter_mut() {
            if let Some(update) = tab.session.as_ref().and_then(Session::take_update) {
                seen.push((id, tab.apply(update)));
            }
        }
        // Output in any tab, hidden ones too: the Windows throttle waits for a quiet period.
        if seen.iter().any(|(_, fx)| fx.output) {
            self.efficiency.output(Instant::now());
        }
        let mut worth_a_frame = false;
        let mut exited = Vec::new();
        for (id, mut fx) in seen {
            worth_a_frame |= Some(id) == active || fx.chrome;
            if fx.palette
                && Some(id) == active
                && let (Some(stack), Some(tab)) = (&mut self.stack, self.tabs.get(id))
            {
                stack.renderer.set_term_theme(tab.theme.clone());
            }
            let now = self.start.elapsed();
            let heard = hear(
                &mut self.inbox,
                &mut self.toast_candidates,
                id,
                fx.bells,
                std::mem::take(&mut fx.messages),
                self.focused,
                Some(id) == active,
                self.settings.osc_notifications,
                now,
            );
            worth_a_frame |= heard.recorded;
            self.inbox_ring = ring_after(self.inbox_ring, heard.recorded, self.focused, now);
            if heard.attention
                && self.bell.due(Instant::now(), self.focused)
                && let Some(win) = &self.win
            {
                win.window
                    .request_user_attention(Some(UserAttentionType::Informational));
            }
            if let Some(text) = fx.clipboard_write
                && self.settings.osc_clipboard
            {
                self.clipboard_write = Some(text);
                worth_a_frame = true;
            }
            match fx.copy {
                Some(CopyResult::Text(text)) => {
                    self.clipboard_write = Some(text);
                    worth_a_frame = true;
                }
                Some(CopyResult::TooLarge) => {
                    let mib = MAX_COPY_BYTES >> 20;
                    self.toasts.push(
                        ToastSpec::new(
                            ToastKind::Warning,
                            format!("The selection is over {mib} MiB and was not copied."),
                        ),
                        self.start.elapsed(),
                    );
                    worth_a_frame = true;
                }
                None => {}
            }
            if fx.cwd {
                self.workspace_changed(false);
            }
            if fx.exited {
                exited.push(id);
            }
        }
        if !exited.is_empty() {
            // The child is gone: its tab closes, the others stay (the last one takes the app).
            for id in &exited {
                // A program tab is not saved, so how soon it ends says nothing about the list.
                if let Some(tab) = self.tabs.get(*id).filter(|t| !t.program) {
                    // A child that dies at its start is a failed start, not a decision.
                    self.guard.child_exited(*id, tab.started.elapsed());
                }
            }
            self.close_tabs(&exited, event_loop, false);
            worth_a_frame = true;
        }
        let done = self
            .pending_new
            .as_ref()
            .map(|(c, _, _)| c.poll(Instant::now()));
        if let Some(CwdState::Done(dir)) = done
            && let Some((_, place, profile)) = self.pending_new.take()
        {
            self.open_tab(dir, None, &place, profile);
            self.workspace_changed(true);
            worth_a_frame = true;
        }
        self.show_notice_toasts();
        // The one place that keeps the inbox true (D13), after every change of the tab set.
        worth_a_frame |= self.settle_inbox();
        // An update hid the hovered link's cells; show the link again if it is still there.
        self.refresh_hover_after_output();
        worth_a_frame
    }

    /// `settle_inbox` on the app's own state, and the toasts that settling makes pointless: the
    /// toast of a tab that is closed or is the focused active tab leaves (what it said is read,
    /// or its tab is gone, so it can never switch to it).
    fn settle_inbox(&mut self) -> bool {
        let mut changed = settle_inbox(&mut self.inbox, &self.tabs, self.focused);
        let (tabs, focused) = (&self.tabs, self.focused);
        let active = tabs.active();
        let stale = self
            .toast_slots
            .drop_where(|tab| tabs.get(tab).is_none() || (focused && Some(tab) == active));
        let now = self.start.elapsed();
        for id in stale {
            self.toasts.dismiss(id, now);
            changed = true;
        }
        changed
    }

    /// Turns the pump's toast candidates into notification toasts through the slots: a new tab
    /// gets a toast (the oldest goes when three are up), a tab that has one gets its text replaced
    /// at most once a second, anything else only keeps its inbox row.
    fn show_notice_toasts(&mut self) {
        let candidates = std::mem::take(&mut self.toast_candidates);
        if candidates.is_empty() {
            return;
        }
        let Some(stack) = &self.stack else { return };
        let texts = shell::NoticeTexts::of(stack.renderer.strings());
        let accent = stack.renderer.theme().attention();
        let now = self.start.elapsed();
        for c in candidates {
            let Some(tab) = self.tabs.get(c.tab) else {
                continue;
            };
            // The tab's name as it is now (D17); the toast keeps it until its text is replaced.
            let source = tab.strip_title().to_owned();
            let (spec, extras) =
                shell::notice_toast(&source, &c.title, &c.body, &texts, accent, TOAST_LIFE);
            match self.toast_slots.admit(c.tab, now) {
                Admit::New { evict } => {
                    if let Some(old) = evict {
                        self.toasts.dismiss(old, now);
                        self.toast_slots.gone(old);
                    }
                    let id = self.toasts.push_with(spec, extras, now);
                    self.toast_slots.shown(id, c.tab, now);
                }
                Admit::Replace(id) => {
                    self.toasts.update_with(id, spec, extras);
                    self.toast_slots.shown(id, c.tab, now);
                }
                Admit::Skip => {}
            }
        }
    }

    /// A button of a notification toast was clicked, pressed at `now` (the press, not the frame
    /// that reports the release; the toast leaves with it). Dismiss only frees the slot. Go to tab
    /// switches to the toast's tab only when the toast was drawn and had stood still for the arm
    /// delay at the press (D14, `press_target`) and the tab
    /// still exists; the inbox rows of that tab turn read at the next settle. Called before
    /// `sync_toasts`, which would already have dropped the toast from the frame's list.
    fn on_toast_action(
        &mut self,
        id: ToastId,
        action: u64,
        now: Duration,
        event_loop: &ActiveEventLoop,
    ) {
        if self.update_toast.is_some_and(|(t, _)| t == id) {
            self.on_update_toast_action(id, action, now);
            return;
        }
        let target = self
            .toast_slots
            .press_target(id, now)
            .filter(|tab| self.tabs.get(*tab).is_some());
        self.toast_slots.gone(id);
        if action == shell::TOAST_GO_TO_TAB
            && let Some(tab) = target
        {
            self.go_to_tab(tab, event_loop);
        }
        self.request_redraw();
    }

    // ------------------------------------------------------------------------ updates

    /// Starts or stops the 24 h timer to match the setting and whether this copy can update
    /// itself (a copy that cannot never checks, so it never touches the network).
    fn sync_auto_check(&mut self) {
        let can = !matches!(self.update_state, UpdateState::Unavailable(_));
        self.auto_check
            .set_enabled(self.settings.auto_update_check && can, Instant::now());
    }

    /// Runs the automatic check when the timer says so. The worker ignores it while an operation
    /// runs.
    fn tick_update(&mut self, now: Instant) {
        if self.auto_check.take_due(now) {
            self.update.check(true);
        }
    }

    /// The worker's new state: About shows it; an automatic find of a version not yet toasted
    /// earns the toast; the Restart toast follows a download the Update toast started.
    fn on_update_state(&mut self, state: UpdateState) {
        self.update_state = state;
        self.sync_auto_check();
        let state = self.update_state.clone();
        // The Restart toast belongs to the download its Update toast started: a download that
        // ends any other way (stale, cancelled, failed) takes the wish with it, so a later
        // download started from About raises no Ready toast.
        if !keeps_restart_toast(&state) {
            self.restart_toast_pending = false;
        }
        match &state {
            UpdateState::Available { .. } => {
                if let Some(version) = self.update_toast_rule.wants(&state).map(str::to_owned)
                    && self.show_update_toast(UpdateToastKind::Available, &version)
                {
                    self.update_toast_rule.shown(&version);
                }
            }
            UpdateState::Ready(version) => {
                // The offer to download is answered: only the restart one stays.
                self.drop_update_toast(Some(UpdateToastKind::Available));
                if std::mem::take(&mut self.restart_toast_pending) {
                    self.show_update_toast(UpdateToastKind::Ready, version);
                }
            }
            UpdateState::Downloading(_) | UpdateState::Unavailable(_) => {
                self.drop_update_toast(Some(UpdateToastKind::Available));
            }
            _ => {}
        }
        self.request_redraw();
    }

    /// Puts up the update toast of `kind` (the one before it leaves). `false` when there is no
    /// window to draw it in yet.
    fn show_update_toast(&mut self, kind: UpdateToastKind, version: &str) -> bool {
        let Some(stack) = &self.stack else {
            return false;
        };
        let accent = stack.renderer.theme().attention();
        let (spec, extras) = shell::update_toast(kind, version, stack.renderer.strings(), accent);
        let now = self.start.elapsed();
        self.drop_update_toast(None);
        let id = self.toasts.push_with(spec, extras, now);
        self.update_slots.shown(id, UPDATE_SLOT_TAB, now);
        self.update_toast = Some((id, kind));
        true
    }

    /// Takes the update toast down, when it is of `kind` (any kind for `None`).
    fn drop_update_toast(&mut self, kind: Option<UpdateToastKind>) {
        if let Some((id, k)) = self.update_toast
            && kind.is_none_or(|want| want == k)
        {
            self.toasts.dismiss(id, self.start.elapsed());
            self.update_slots.gone(id);
            self.update_toast = None;
        }
    }

    /// A button of the update toast, pressed at `now`: Dismiss always works; Update and Restart
    /// only on a toast that was drawn and stood still for the arm delay at the press.
    fn on_update_toast_action(&mut self, id: ToastId, action: u64, now: Duration) {
        let armed = self.update_slots.press_target(id, now).is_some();
        self.update_slots.gone(id);
        self.update_toast = None;
        if armed {
            match action {
                shell::TOAST_UPDATE => {
                    if self.update.download() {
                        self.restart_toast_pending = true;
                    }
                }
                shell::TOAST_RESTART => {
                    self.update.restart();
                }
                _ => {}
            }
        }
        self.request_redraw();
    }

    /// An About button: a manual check (no toast), the download of the version found, or the
    /// restart that applies the staged one. The worker ignores a command while one runs.
    fn on_update_ask(&mut self, ask: UpdateAsk) {
        match ask {
            UpdateAsk::Check => {
                self.update.check(false);
            }
            UpdateAsk::Download => {
                self.update.download();
            }
            UpdateAsk::Restart => {
                self.update.restart();
            }
        }
    }

    /// Learns from the frame just drawn which toasts are up and where (D18): frees the slots of
    /// those that left, restarts the arm of those that appeared or moved, and keeps the places
    /// the pointer is kept off the terminal at.
    fn sync_toasts(&mut self, now: Duration) {
        let toasts = &self.toasts;
        self.toast_slots
            .sync(toasts.live(), now, |id| toasts.is_live(id));
        let freed = self
            .update_slots
            .sync(toasts.live(), now, |id| toasts.is_live(id));
        if self.update_toast.is_some_and(|(id, _)| freed.contains(&id)) {
            self.update_toast = None;
        }
        let rects: Vec<Rect> = toasts.live().iter().map(|(_, r)| *r).collect();
        if rects != self.toast_rects {
            self.toast_rects = rects;
            // A toast appearing under a still pointer hides the link hover there, and the other
            // way round.
            self.refresh_hover();
        }
    }

    /// When a waiting new tab gives up on its directory check.
    fn pending_flow(&self) -> ControlFlow {
        let check = self
            .pending_new
            .as_ref()
            .map_or(ControlFlow::Wait, |(c, _, _)| {
                ControlFlow::WaitUntil(c.deadline())
            });
        // The workspace write waits for its debounce.
        let write = if self.ws_dirty && !self.ws_frozen {
            ControlFlow::WaitUntil(self.ws_last_write + WORKSPACE_DEBOUNCE)
        } else {
            ControlFlow::Wait
        };
        let settings = self.settings_dirty.map_or(ControlFlow::Wait, |t| {
            ControlFlow::WaitUntil(t + SETTINGS_DEBOUNCE)
        });
        merge_flow(merge_flow(check, write), settings)
    }

    // ----------------------------------------------------------------------------- the frame

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        if self.occluded {
            return;
        }
        // The frame serves every ask made so far; it starts in the pacer before the pump, so an
        // ask the pump makes is the next frame's.
        self.pacer.frame_started(self.start.elapsed());
        if let Some(t) = &mut self.trace {
            t.taken = None;
            t.frame = FrameStamps {
                start: Some(Instant::now()),
                ..FrameStamps::default()
            };
        }
        if self
            .stack
            .as_ref()
            .is_some_and(|s| s.renderer.gpu.is_lost())
        {
            self.rebuild(event_loop);
            return;
        }
        self.pump(event_loop);
        if let Some(t) = &mut self.trace {
            t.frame.pump = Some(Instant::now());
        }
        self.flush_workspace(false);
        self.flush_settings(false);
        if event_loop.exiting() || self.tabs.is_empty() {
            return;
        }
        // Nothing between the pump and the frame changes the tabs, but the frame is what the user
        // sees: it never shows a row for a closed tab or an unread one for the tab in view.
        self.settle_inbox();
        // The list closes with its last entry, and when a dialog, the page or a menu opens over it.
        if self.inbox.is_empty()
            || self.modal.is_some()
            || self.page.is_some()
            || self.menu.is_some()
        {
            self.inbox_open = false;
        }
        // The hovered link: underlined, and while the modifier is held a hand. (Read before the
        // window and the renderer are borrowed.)
        let overlay = self.overlay_open();
        let hover_id = self.tabs.active_item().map_or(0, |t| t.hover_id);
        let link_hand = !overlay && hover_id != 0 && self.link_modifier_held();
        // The tab-switch crossfade at this instant: drawn while it runs, and asked for again only
        // while it runs (an idle window stays idle).
        let (alphas, fading) = {
            let tabs = &self.tabs;
            self.fade.tick(Instant::now(), |id| tabs.get(id).is_some())
        };
        let (Some(win), Some(stack)) = (self.win.as_mut(), self.stack.as_mut()) else {
            return;
        };
        let before_acquire = self.trace.is_some().then(Instant::now);
        let acquired = stack.surface.acquire(&stack.renderer.gpu);
        if let (Some(t), Some(before)) = (&mut self.trace, before_acquire) {
            t.acquire_waited(before.elapsed());
        }
        let frame = match acquired {
            Ok(Acquired::Frame(frame)) => frame,
            Ok(Acquired::Skip) => {
                // Nothing to draw and nothing to ask for: the platform redraws when it can.
                self.pacer.clear();
                self.show_once();
                return;
            }
            Ok(Acquired::Redraw) => {
                // Direct, as urgent: the surface was reconfigured, draw again at once.
                win.window.request_redraw();
                return;
            }
            Err(e) => {
                self.fail(event_loop, &e);
                return;
            }
        };
        if let Some(t) = &mut self.trace {
            t.frame.acquire = Some(Instant::now());
            t.frame.fading = fading;
        }
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let size = stack.surface.size();
        let scale = win.window.scale_factor() as f32;
        let input = win.translator.take(self.start.elapsed());
        if let Some(t) = &mut self.trace {
            // The press this frame takes is what a switch it asks for started from.
            t.taken = t.pending.take();
            t.press_taken();
        }

        // The clipboard's answer to a paste goes to the tab that asked, as a paste, nowhere else.
        for event in &input.events {
            if let Some((id, text)) = self.paste.answer(event)
                && let Some(tab) = self.tabs.get_mut(id)
                && admit_input(self.input_hold_until, Some(&mut *tab), Instant::now())
                && let Some(session) = &tab.session
            {
                session.send(Command::Paste(text));
            }
        }

        // Where things are in this frame; a changed grid size or cell size is the active
        // session's news (a hidden tab hears it when it is activated).
        let placed = stack.renderer.place(input.size, input.scale);
        // A pane that was not there in the last frame (the first one, a toggle, a window grown
        // wide enough again) shows the active tab's row.
        if placed.layout.pane.is_some() && self.placed.is_none_or(|p| p.layout.pane.is_none()) {
            self.pane_reveal = true;
        }
        self.placed = Some(placed);
        let geometry = placed.geometry();
        if let Some(tab) = self.tabs.active_item_mut() {
            if geometry.cols > 0
                && geometry.rows > 0
                && tab.sent_geometry != Some(geometry)
                && let Some(session) = &tab.session
            {
                session.send(Command::Resize(geometry));
                tab.sent_geometry = Some(geometry);
            }
            if let Some(failure) = &tab.failure {
                let (cols, rows) = (placed.placement.cols, placed.placement.rows);
                if (tab.grid.cols(), tab.grid.rows()) != (cols, rows) {
                    tab.grid = failure_grid(cols, rows, failure);
                }
                tab.cursor.visible = false;
            }
        }

        // The strip's tabs and the window's title, from the tabs as they are now.
        let active_tab = self.tabs.active();
        // The cue (D2): an unread entry in a tab that is not the active one, focused or not.
        let titles: Vec<(TabId, String, Option<Tone>, bool)> = self
            .tabs
            .iter()
            .map(|(id, t)| {
                let attention = self.inbox.tab_unread(id) > 0 && Some(id) != active_tab;
                (id, t.strip_title().to_owned(), t.progress_tone(), attention)
            })
            .collect();
        // Each profile as listed now, so a rename or a recolour shows at this frame.
        let profile_of = |id: TabId| {
            let profile = self.tabs.get(id)?.profile()?;
            self.profiles.get(profile).map(shell::BandProfile::of)
        };
        let strip: Vec<StripTab<'_>> = titles
            .iter()
            .map(|(id, title, progress, attention)| StripTab {
                id: *id,
                title,
                progress: *progress,
                attention: *attention,
                profile: profile_of(*id),
            })
            .collect();
        let mut pane_rows = if placed.layout.pane.is_some() {
            pane::rows(&self.tabs, &strip)
        } else {
            Vec::new()
        };
        pane::set_profiles(&mut pane_rows, profile_of);
        if let Some(t) = &mut self.trace {
            t.frame.slot0 = active_tab;
        }
        let label = self
            .tabs
            .active_item()
            .and_then(|t| t.label())
            .map(str::to_owned);
        // The active tab's profile as listed now, so a rename or a recolour shows at this frame.
        let profile = self
            .tabs
            .active_item()
            .and_then(|t| t.profile())
            .and_then(|id| self.profiles.get(id));
        let os_title = os_title_of(label.as_deref(), profile.map(|p| p.name.as_str()));
        if self.window_title != os_title {
            self.window_title.clone_from(&os_title);
            win.window.set_title(&os_title);
        }
        let group_taken = match &self.modal {
            Some(ModalState::GroupEditor { target, .. }) => {
                other_group_names(&self.tabs, edited_group(*target))
            }
            _ => Vec::new(),
        };
        let close_group_title = stack.renderer.strings().tr("group.close.title").to_owned();
        let delete_confirm = delete::confirm_button(stack.renderer.strings()).to_owned();
        // What the New Profile dialog lists: "Copy from"'s sources, and where the new home is.
        let (profile_sources, profile_home) = match &self.modal {
            Some(ModalState::NewProfile { draft, .. }) => {
                let default_name = stack.renderer.strings().tr("profile.default").to_owned();
                let sources: Vec<(Choice, String)> =
                    create::copy_sources(&self.profiles, self.real.as_ref())
                        .into_iter()
                        .filter_map(|c| match &c {
                            Choice::Default => Some((c, default_name.clone())),
                            Choice::Profile(id) => {
                                let name = self.profiles.get(id)?.name.clone();
                                Some((c, name))
                            }
                        })
                        .collect();
                let home = self
                    .config_dir
                    .as_deref()
                    .map(|config| {
                        let config = std::path::absolute(config).unwrap_or_else(|_| config.into());
                        create::tilde(
                            &profiles::home_dir(&config, &draft.id),
                            self.real.as_ref().map(|r| r.home.as_path()),
                        )
                    })
                    .unwrap_or_default();
                (sources, home)
            }
            _ => (Vec::new(), String::new()),
        };
        let look = self.settings.theme;
        let modal = match &mut self.modal {
            Some(ModalState::NewProfile { draft, frames }) => {
                let focus = *frames == 1;
                *frames = frames.saturating_add(1);
                Some(Modal::NewProfile(ProfileForm {
                    draft,
                    profiles: &self.profiles,
                    sources: &profile_sources,
                    os: Os::HOST,
                    home: &profile_home,
                    focus,
                }))
            }
            Some(ModalState::Confirm {
                message, dont_ask, ..
            }) => Some(Modal::Confirm {
                title: shell::CLOSE_SESSION_TITLE,
                message,
                confirm: "Close",
                dont_ask: Some(dont_ask),
            }),
            Some(ModalState::DeleteProfile { title, message, .. }) => Some(Modal::Confirm {
                title,
                message,
                confirm: &delete_confirm,
                dont_ask: None,
            }),
            Some(ModalState::Rename { text, frames, .. }) => {
                let focus = *frames == 1;
                *frames = frames.saturating_add(1);
                Some(Modal::Rename { text, focus })
            }
            Some(ModalState::GroupEditor {
                target,
                text,
                color,
                frames,
            }) => {
                let focus = *frames == 1;
                *frames = frames.saturating_add(1);
                Some(Modal::GroupEditor {
                    editing: edited_group(*target).is_some(),
                    text,
                    color,
                    taken: &group_taken,
                    look,
                    focus,
                })
            }
            Some(ModalState::CloseGroup { message, .. }) => Some(Modal::Confirm {
                title: &close_group_title,
                message,
                confirm: "Close",
                dont_ask: None,
            }),
            None => None,
        };

        let macos = cfg!(target_os = "macos");
        // A menu closes with its tab or group.
        if self
            .menu
            .as_ref()
            .is_some_and(|m| menu_is_moot(&self.tabs, m))
        {
            self.menu = None;
        }
        // The inbox: its rows (while the list is open) from the sanitised entries, the tab names as
        // they are now (D17), and the tab each row belongs to.
        let inbox_now = input.time;
        let inbox_rows: Vec<(TabId, shell::RowText)> = if self.inbox_open {
            let tabs = &self.tabs;
            shell::inbox_rows(&self.inbox, inbox_now, stack.renderer.strings(), |id| {
                tabs.get(id).map(|t| t.strip_title().to_owned())
            })
        } else {
            Vec::new()
        };
        let inbox_message_rows: Vec<_> = inbox_rows.iter().map(|(_, r)| r.row()).collect();
        // The rows' ids, in the same order (`inbox_rows` maps every entry, in order).
        let inbox_ids: Vec<u64> = if self.inbox_open {
            self.inbox.entries().map(|n| n.id).collect()
        } else {
            Vec::new()
        };
        let inbox_unread = self.inbox.unread();
        let (inbox_list_name, inbox_title, inbox_clear_all) = {
            let strings = stack.renderer.strings();
            (
                strings.tr("inbox.name").to_owned(),
                strings.tr("inbox.title").to_owned(),
                strings.tr("inbox.clearAll").to_owned(),
            )
        };
        let inbox_name = shell::inbox_button_name(&inbox_list_name, inbox_unread);
        let menu_model = self.menu.as_ref().map(|m| {
            let model = MenuModel::for_menu(
                m.kind,
                &m.groups,
                &m.profiles,
                stack.renderer.strings(),
                macos,
            );
            (m.clone(), model)
        });
        let menu_name = menu_model
            .as_ref()
            .map(|(_, m)| stack.renderer.strings().tr(m.name_key()).to_owned());
        let sub_model = menu_model
            .as_ref()
            .and_then(|(m, _)| m.submenu(stack.renderer.strings(), macos));
        let sub_name = sub_model
            .as_ref()
            .map(|(m, _)| stack.renderer.strings().tr(m.name_key()).to_owned());
        let (busy, outline_cue, busy_tone) = {
            let cue = self.settings.busy_cue();
            let active = self.tabs.active_item();
            let busy = active.is_some_and(|t| t.busy(self.settings.outline_full_screen));
            (busy, cue, active.and_then(Tab::progress_tone))
        };
        // The hovered link's tooltip hangs from the link's cells and is shown only when nothing
        // covers the terminal and no key, press, tab switch or focus loss hid it since the
        // pointer last moved.
        let tip: Option<(Rect, String, u64)> = (!overlay && !self.tip_hidden)
            .then(|| {
                let span = self.tabs.active_item()?.hover_span()?;
                let url = links::tip_url(&span.uri)?;
                let rect =
                    placed
                        .grid_layout()
                        .cell_rect(span.row, span.start, span.end + 1 - span.start);
                let mut h = DefaultHasher::new();
                (span.row, span.start, span.end, &span.uri).hash(&mut h);
                Some((rect, url, h.finish()))
            })
            .flatten();
        let mut edited = self.settings.clone();
        // The active tab and the ones fading out under it, borrowed together.
        let mut active_tab_ref = None;
        let mut fading_grids: Vec<FadingGrid<'_>> = Vec::new();
        for (id, t) in self.tabs.iter_mut() {
            if Some(id) == active_tab {
                active_tab_ref = Some(t);
            } else if let Some((_, alpha)) = alphas.outgoing.iter().find(|(i, _)| *i == id) {
                fading_grids.push(FadingGrid {
                    id,
                    grid: &mut t.grid,
                    cursor: t.cursor,
                    theme: &t.theme,
                    alpha: *alpha,
                });
            }
        }
        let Some(tab) = active_tab_ref else {
            return;
        };
        let cursor = tab.cursor;
        let ranges: Vec<SelectionRange> = tab
            .selection
            .zip(tab.scroll)
            .and_then(|(view, scroll)| {
                view_range(&view, scroll.viewport_top, tab.grid.rows(), tab.grid.cols())
            })
            .into_iter()
            .collect();
        let next_blink = self.blink.tick(
            Instant::now(),
            input.focused && cursor.blink && cursor.visible,
        );
        let content = Content {
            title: label.as_deref(),
            profile: profile.map(shell::BandProfile::of),
            tabs: &strip,
            active_tab,
            new_tab_arrow: new_tab_arrow(
                self.menu.as_ref(),
                &self.profiles,
                placed.layout.pane.is_some(),
            ),
            pane_list: placed.layout.pane.map(|_| PaneList {
                rows: &pane_rows,
                look,
                reveal: std::mem::take(&mut self.pane_reveal),
            }),
            modal,
            maximized: win.window.is_maximized(),
            grid: &mut tab.grid,
            selection: &ranges,
            selection_hugs_text: self.settings.selection_hugs_text,
            cell_bg_alpha: cell_bg_alpha(
                self.settings.glassy_backgrounds,
                self.glass,
                self.settings.window_opacity,
            ),
            hover_link: if overlay { 0 } else { tab.hover_id },
            link_hand,
            link_tip: tip.as_ref().map(|(rect, url, key)| LinkTip {
                rect: *rect,
                url,
                key: *key,
            }),
            toasts: Some(&mut self.toasts),
            cursor,
            blink_on: self.blink.on(),
            scroll: shell::shown_scroll(
                tab.scroll,
                self.settings.auto_hide_scrollbar,
                self.thumb_drag.is_some(),
            ),
            chrome: HOST,
            ime: tab.session.is_some(),
            preedit: self.preedit.as_deref(),
            clipboard_write: self.clipboard_write.take(),
            clipboard_read: self.paste.take_read(),
            page: self.page.as_mut().map(|state| PageView {
                state: {
                    state.update = self.update_state.clone();
                    state
                },
                settings: &mut edited,
                restart: self.restart_notice,
                focused: input.focused,
                system_fonts: &stack.system_fonts,
                profiles: ProfilesView {
                    list: &self.profiles,
                    outcomes: &self.profile_outcomes,
                    config_dir: self.config_dir.as_deref(),
                    real: self.real.as_ref(),
                    os: Os::HOST,
                },
            }),
            menu: menu_model.as_ref().map(|(m, model)| MenusDraw {
                menu: MenuDraw::of(model, m.place, menu_name.as_deref().unwrap_or("")),
                submenu: sub_model.as_ref().map(|(model, place)| {
                    MenuDraw::of(model, *place, sub_name.as_deref().unwrap_or(""))
                }),
            }),
            inbox: (!self.inbox.is_empty()).then(|| InboxDraw {
                button: InboxButton {
                    name: &inbox_name,
                    unread: inbox_unread > 0,
                    ring: ring_for_frame(self.inbox_ring, inbox_unread, input.focused, input.time),
                    open: self.inbox_open,
                },
                list: self.inbox_open.then(|| InboxList {
                    name: &inbox_list_name,
                    title: &inbox_title,
                    clear_all: &inbox_clear_all,
                    rows: &inbox_message_rows,
                }),
            }),
            busy: busy.then_some(outline_cue).flatten(),
            busy_tone: busy_tone.unwrap_or_default(),
            grid_alpha: alphas.incoming,
            fading: fading_grids,
        };
        let drawn = match stack.renderer.draw(&input, content, &view, size) {
            Ok(d) => d,
            Err(e) => {
                self.fail(event_loop, &format!("render: {e}"));
                return;
            }
        };
        let mut out = drawn.output;
        let (tab_events, modal_out) = (drawn.tab_events, drawn.modal);
        let (page_out, menus_out, overflow) = (drawn.page, drawn.menus, drawn.overflow);
        let (inbox_clicked, inbox_out) = (drawn.inbox_clicked, drawn.inbox);
        let tab_context = drawn.tab_context;
        let strip_menu = drawn.strip_menu;
        self.new_tab_button = drawn
            .new_tab_button
            .map(|at| (placed.layout.pane.is_some(), at));
        let (pane_toggle, pane_edge) = (drawn.pane_toggle, drawn.pane_edge);
        let pane_events = drawn.pane_events;
        self.pane_dragging = pane_events.contains(&PaneEvent::Dragging);
        // Closing the window is closing every tab: it asks like they do.
        let close_asked = out
            .commands
            .iter()
            .any(|c| matches!(c, WindowCommand::Close));
        out.commands.retain(|c| !matches!(c, WindowCommand::Close));
        if win.output.apply(&win.window, &out, scale) {
            event_loop.exit();
        }
        // A write goes to the OS now; a read is answered with the next frame's input.
        win.clipboard.service(&out, &mut win.translator);
        let clipboard_read = out
            .clipboard
            .iter()
            .any(|r| matches!(r, ClipboardRequest::Read));
        win.window.pre_present_notify();
        stack.surface.present(&stack.renderer.gpu, frame);
        if let Some(t) = &mut self.trace {
            t.frame.present = Some(Instant::now());
            t.frame.phases = stack.renderer.phases().copied();
        }
        let Stack { renderer, .. } = stack;
        renderer.gpu.end_frame(&mut renderer.text);

        // The next frame, through the pacer: urgent only right after a frame that took discrete
        // input (the click's tab switch, a menu opening), and then only for an ask due now (a
        // timer ahead, the blink or a toolkit `At`, stays paced); the window_event wrapper
        // resets it. Every time-based ask is re-derived here, each frame (I3).
        self.urgent_scope = pacing::follow_up(&input.events);
        match out.repaint {
            Repaint::Idle => {}
            Repaint::Now => self.ask_frame(Duration::ZERO),
            Repaint::At(t) => self.ask_frame(t),
        }
        // A read is answered with the next frame's input.
        if clipboard_read || fading {
            self.ask_frame(Duration::ZERO);
        }
        if let Some(b) = next_blink {
            self.ask_frame(b.saturating_duration_since(self.start));
        }

        // The toasts first: a pressed button's toast is already gone from this frame's list, so
        // its slot is read before the list frees it.
        // A click is judged at its press (the toolkit reports it on the release).
        let press = self.press_clock.moment(input.time);
        let toast_acted = drawn.toast.action.is_some();
        if let Some((id, action)) = drawn.toast.action {
            self.on_toast_action(id, action, press, event_loop);
        }
        self.sync_toasts(input.time);
        // Plan D8: a version just updated to confirms its health once a frame is on screen and
        // a shell runs (lunepack rolls it back otherwise).
        if self.health_pending && self.tabs.iter().any(|(_, t)| t.session.is_some()) {
            self.health_pending = false;
            update::confirm_healthy();
        }

        // What the frame asked of the page, the menu, the tabs and the dialog, now that the
        // frame is out.
        if edited != self.settings {
            self.apply_settings(edited);
        }
        if let Some(out) = page_out {
            // First: leaving the page below would drop what the frame asked of it.
            self.on_profile_asks(&out.profiles);
            if let Some(ask) = out.update {
                self.on_update_ask(ask);
            }
            if out.back {
                self.close_page();
            } else if out.restart_action {
                self.close_page();
                self.new_tab_request(NewTabSource::UpdateRestart);
            }
        }
        // After the page's edits, which were made from the settings as the frame began.
        self.pane_edge(pane_edge, input.size.0);
        if pane_toggle {
            self.set_pane_shown(!self.settings.pane_wanted());
        }
        if let Some((out, (open, model))) = menus_out.zip(menu_model.as_ref()) {
            let submenu = sub_model
                .as_ref()
                .zip(out.submenu.as_ref())
                .map(|((model, _), report)| (model, report));
            match menus::menu_step((model, &out.menu), submenu, out.outside) {
                MenuStep::Stay => {}
                // The submenu opens beside the tab menu; no tab or group changes.
                MenuStep::OpenSubmenu => {
                    if let Some((menu, row)) = self.menu.as_mut().zip(out.at.row) {
                        menu.sub = Some(menus::submenu_place(out.at.panel, row, out.at.pad));
                    }
                    self.request_redraw();
                }
                MenuStep::CloseSubmenu => {
                    if let Some(menu) = &mut self.menu {
                        menu.sub = None;
                    }
                    self.request_redraw();
                }
                MenuStep::Close(action) => {
                    self.menu = None;
                    if let Some(action) = action {
                        match menu_pick(open, action) {
                            MenuPick::Group(op) => self.run_group_op(op),
                            MenuPick::Tab(action, tab) => {
                                self.run_tab_menu_action(action, tab, event_loop);
                            }
                            MenuPick::App { action, at_end } => {
                                self.run_menu_action(action, at_end, event_loop);
                            }
                        }
                    }
                }
            }
        }
        let row_acted = inbox_out.as_ref().is_some_and(|o| o.clicked.is_some());
        self.on_inbox(
            inbox_clicked,
            inbox_out,
            &inbox_ids,
            press,
            inbox_now,
            event_loop,
        );
        self.inbox_drawn.drawn(&inbox_ids, input.time);
        if toast_acted || row_acted {
            self.press_clock.clear();
        }
        self.press_clock.frame_done();
        if let Some(ctx) = tab_context {
            self.menu = Some(OpenMenu {
                kind: MenuKind::Tab {
                    closable: TAB_CLOSABLE,
                },
                place: MenuPlace::At(ctx.at),
                tab: Some(ctx.id),
                groups: menu_groups(&self.tabs, self.tabs.group_of(ctx.id)),
                profiles: MenuProfiles::default(),
                sub: None,
                at_end: false,
            });
            self.request_redraw();
        }
        if let Some(at) = strip_menu {
            self.open_picker(false, split_button::menu_place(at, false), None, false);
        }
        if let Some(rect) = overflow {
            // From the strip's `⋯` it hangs below, its right edge on the button's; from the pane's
            // caption it hangs below too, left edges aligned (D28).
            let (side, align) = if self.placed.is_some_and(|p| p.layout.pane.is_some()) {
                (Side::Bottom, PlaceAlign::Start)
            } else {
                (Side::Bottom, PlaceAlign::End)
            };
            self.menu = Some(OpenMenu {
                kind: MenuKind::App {
                    pane: self.settings.pane_wanted(),
                },
                place: MenuPlace::Anchor {
                    rect,
                    side,
                    align,
                    gap: 4.0,
                },
                tab: None,
                groups: MenuGroups::default(),
                profiles: MenuProfiles::of(&self.profiles),
                sub: None,
                at_end: false,
            });
            self.request_redraw();
        }
        // Before the answer: Cancel keeps a colour that was picked.
        self.apply_editor_color();
        if let Some(out) = modal_out {
            self.resolve_modal(out, event_loop);
        } else {
            if close_asked && self.modal.is_none() {
                self.request_close(self.tabs.ids(), event_loop);
            }
            for event in tab_events {
                self.tab_event(event, event_loop);
            }
            for event in pane_events {
                self.pane_event(event, event_loop);
            }
        }
        self.urgent_scope = false;
        if let Some(line) = self.trace.as_mut().and_then(|t| t.frame_done()) {
            eprintln!("{line}");
        }
        self.show_once();
        if self
            .stack
            .as_ref()
            .is_some_and(|s| s.renderer.gpu.is_lost())
        {
            self.rebuild(event_loop);
        }
    }

    /// What the frame's inbox button and list asked. `ids` are the rows this frame built, in
    /// order; `press` is when the click was pressed. A press on the button toggles the list; a row
    /// press activates the tab of the row the previous frame drew at that index (the strip-click
    /// path) and closes the list, only when that list had stood still for the arm delay at the press
    /// and this frame changes nothing in it (D14, `DrawnRows::press_target`); otherwise the press
    /// does nothing and the list stays. The activated tab's rows turn read at the next settle. Clear all empties the inbox; Escape, a press outside
    /// and a focus loss closed it in the toolkit already.
    fn on_inbox(
        &mut self,
        clicked: bool,
        out: Option<shell::InboxOut>,
        ids: &[u64],
        press: Duration,
        now: Duration,
        event_loop: &ActiveEventLoop,
    ) {
        let was_open = self.inbox_open;
        let mut open = inbox_open_after(was_open, clicked, out.as_ref());
        if let Some(out) = out {
            if out.clear_all {
                self.inbox.clear();
            } else if let Some(i) = out.clicked {
                match self
                    .inbox_drawn
                    .press_target(i, press, ids)
                    .and_then(|id| self.inbox.tab_of(id))
                    .filter(|tab| self.tabs.get(*tab).is_some())
                {
                    Some(tab) => self.go_to_tab(tab, event_loop),
                    // Too soon after the rows changed: the press does nothing, the list stays.
                    None if !clicked && out.dismissed.is_none() => open = was_open,
                    None => {}
                }
            }
        }
        if open && !was_open {
            // The list covers the terminal: what belonged to its pointer is dropped, a menu
            // closes, and so does the settings page (the pane's bell works while it is open).
            self.close_page();
            self.menu = None;
            self.pointer_left_terminal();
        }
        self.inbox_open = open && !self.inbox.is_empty();
        if self.inbox_open != was_open {
            self.request_redraw();
        }
        // The age labels change on the minute (the hour, the day): one frame for the next change.
        if self.inbox_open
            && let Some(next) = self
                .inbox
                .entries()
                .map(|n| notices::next_change(now.saturating_sub(n.at)))
                .min()
        {
            self.ask_frame(now + next);
        }
    }

    // ----------------------------------------------------------------------------- keyboard, IME

    /// A key event (D4): the shortcut table, then the key router; the translator never sees it
    /// (unless a dialog is open: then the toolkit takes the keyboard, see `window_event`).
    fn on_key(&mut self, event: &KeyEvent, synthetic: bool, event_loop: &ActiveEventLoop) {
        let input = key_input(event, self.mods, synthetic);
        if input.pressed && !is_modifier_key(&input.logical) {
            self.hide_tip();
        }
        let route_with = |shortcuts: &AppShortcuts| {
            let ctx = RouteCtx {
                macos: cfg!(target_os = "macos"),
                option_as_meta: self.settings.option_as_meta,
                keymap: keymap(),
                shortcuts,
            };
            route_key(&input, &ctx)
        };
        let mut route = route_with(&self.shortcuts);
        // A Copy chord with nothing selected is no copy: the key goes where it would have gone
        // without the shortcut (the terminal's Ctrl+Shift+C; nothing for Cmd+C), as in M9.
        if route == KeyRoute::Shortcut(AppCommand::Copy) && !self.has_selection() {
            route = route_with(&self.shortcuts_no_copy);
        }
        let live = self.has_session();
        match route {
            // Tab shortcuts work on a tab whose shell never started too: it can be closed.
            KeyRoute::Shortcut(cmd) => self.app_command(cmd, event_loop),
            KeyRoute::Terminal(key) if live => {
                self.typed();
                self.send_input(Command::Key(key));
            }
            KeyRoute::Text(text) if live => {
                self.typed();
                self.send_input(Command::Text(text));
            }
            _ => {}
        }
    }

    /// A key while the settings page is open. Returns whether the app took it (Escape with no
    /// list open, or the settings chord): the page closes and the toolkit never sees it.
    fn page_key(&mut self, event: &KeyEvent, synthetic: bool) -> bool {
        let input = key_input(event, self.mods, synthetic);
        if !input.pressed || input.repeat {
            return false;
        }
        let list_open = self.page.as_ref().is_some_and(|p| p.combo.is_some());
        let escape =
            input.logical == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape);
        let ctx = RouteCtx {
            macos: cfg!(target_os = "macos"),
            option_as_meta: self.settings.option_as_meta,
            keymap: keymap(),
            shortcuts: &self.shortcuts,
        };
        let chord = route_key(&input, &ctx) == KeyRoute::Shortcut(AppCommand::Settings);
        if (escape && !list_open) || chord {
            self.close_page();
            return true;
        }
        false
    }

    /// Typing shows the cursor: the blink starts over.
    fn typed(&mut self) {
        self.blink = Blink::default();
        self.request_redraw();
    }

    /// An input-method event (D6): composing text is drawn at the cursor, a commit is typed.
    fn on_ime(&mut self, ime: &Ime) {
        match ime {
            Ime::Preedit(text, _) => {
                self.preedit =
                    (!text.is_empty()).then(|| text.chars().take(MAX_PREEDIT_CHARS).collect());
                self.request_redraw();
            }
            Ime::Commit(text) => {
                self.preedit = None;
                if !text.is_empty() && self.has_session() {
                    self.typed();
                    self.send_input(Command::Text(text.clone()));
                }
            }
            Ime::Disabled => {
                self.preedit = None;
                self.request_redraw();
            }
            Ime::Enabled => {}
        }
    }

    // ----------------------------------------------------------------------------- pointer

    fn mouse_ctx(&self) -> Option<MouseCtx> {
        self.mouse_ctx_of(self.tabs.active()?)
    }

    /// The pointer mapping for tab `id`: the grid's place is shared, its size and modes are the
    /// tab's own.
    fn mouse_ctx_of(&self, id: TabId) -> Option<MouseCtx> {
        let placed = self.placed?;
        let tab = self.tabs.get(id)?;
        Some(MouseCtx {
            layout: placed.grid_layout(),
            cols: tab.grid.cols(),
            rows: tab.grid.rows(),
            pixel_reports: tab.modes.mouse_encoding == MouseEncoding::SgrPixels,
        })
    }

    fn tracking(&self) -> bool {
        self.has_session() && self.modes().mouse_tracking != MouseTracking::None
    }

    fn over_body(&self, pos: (f32, f32)) -> bool {
        self.placed
            .is_some_and(|p| terminal_hit(p.layout.body, &self.toast_rects, pos))
    }

    /// Whether `pos` is over a toast of the last drawn frame: a toast has the pointer there.
    fn over_toast(&self, pos: (f32, f32)) -> bool {
        over_any(&self.toast_rects, pos)
    }

    /// Sends the report for `ev` at `pos`, if there is one. Returns whether it was sent.
    fn report(&mut self, ev: PointerEvent, pos: (f32, f32)) -> bool {
        let Some(ctx) = self.mouse_ctx() else {
            return false;
        };
        let mods = terminal_mods(self.mods);
        match mouse_to_terminal(&mut self.mouse, ev, pos, mods, &ctx) {
            Some(report) => {
                self.send(Command::Mouse(report));
                true
            }
            None => false,
        }
    }

    fn on_cursor_moved(&mut self, pos: (f32, f32)) {
        self.pointer.moved(pos);
        self.tip_hidden = false;
        if self.overlay_open() {
            return;
        }
        let Some(placed) = self.placed else { return };
        if let Some(p) = &self.pending_link {
            if (pos.0 - p.down.0).abs() <= LINK_DRAG_SLOP
                && (pos.1 - p.down.1).abs() <= LINK_DRAG_SLOP
            {
                return;
            }
            // Moved past the slop: it was a drag, not a click on a link.
            let down = p.down;
            self.pending_link = None;
            self.start_selection(down);
        }
        if self.selecting {
            self.drag_selection(pos);
            return;
        }
        self.refresh_hover();
        if let Some(drag) = &mut self.thumb_drag {
            let scroll = self.tabs.active_item().and_then(|t| t.scroll);
            if let Some(scroll) = scroll {
                let lines = drag.moved(pos.1, placed.layout.body, placed.cell_h_logical(), scroll);
                if lines != 0 {
                    self.send(Command::Scroll(Scroll::Lines(lines)));
                }
            }
            return;
        }
        if self.tracking() && (self.over_body(pos) || self.mouse_captured) {
            self.report(PointerEvent::Move, pos);
        }
    }

    fn on_mouse_button(&mut self, state: ElementState, button: MouseButton) {
        // Every primary press, the ones on a toast or the open list included (D14).
        if button == MouseButton::Left {
            if state.is_pressed() {
                self.press_clock.press(self.start.elapsed());
            } else {
                self.press_clock.release();
            }
        }
        if state.is_pressed() {
            self.hide_tip();
        }
        self.mouse_button(state, button);
        // A release after the pointer left the window ended the hold above, from the last
        // position; now the pointer is simply outside.
        if !state.is_pressed() && self.pointer.released(self.button_held()) {
            self.refresh_hover();
        }
    }

    fn mouse_button(&mut self, state: ElementState, button: MouseButton) {
        if self.overlay_open() {
            if !state.is_pressed() && self.button_held() {
                self.release_under_overlay(state, button);
            }
            return;
        }
        let (Some(pos), Some(placed)) = (self.pointer.last(), self.placed) else {
            return;
        };
        if button == MouseButton::Left {
            if state.is_pressed() {
                if let Some(scroll) = shell::shown_scroll(
                    self.scroll_view(),
                    self.settings.auto_hide_scrollbar,
                    self.thumb_drag.is_some(),
                ) && !self.over_toast(pos)
                    && shell::thumb_hit(placed.layout.body, placed.cell_h_logical(), scroll, pos)
                {
                    self.thumb_drag = Some(ThumbDrag::start(pos.1));
                    return;
                }
            } else if self.thumb_drag.take().is_some() {
                return;
            }
        }
        let Some(ev) = pointer_event(state, button) else {
            return;
        };
        // The terminal's context menu: a secondary press the program does not take (it takes the
        // mouse unless Shift forces the app's own handling).
        if ev == PointerEvent::Down(TerminalMouseButton::Right)
            && self.over_body(pos)
            && self.has_session()
            && (!self.tracking() || self.mods.shift_key())
        {
            self.menu = Some(OpenMenu {
                kind: MenuKind::Terminal {
                    selection: self.has_selection(),
                },
                place: MenuPlace::At(pos),
                tab: None,
                groups: MenuGroups::default(),
                profiles: MenuProfiles::default(),
                sub: None,
                at_end: false,
            });
            self.request_redraw();
            return;
        }
        // A press on a link with the link modifier held is the link's, not the program's and not
        // a selection's, until it is seen whether the pointer moves.
        if ev == PointerEvent::Down(TerminalMouseButton::Left)
            && self.link_modifier_held()
            && let Some((row, col)) = self.cell_under_pointer()
            && let Some(span) = self.tabs.active_item().and_then(|t| t.link_at(row, col))
        {
            self.pending_link = Some(PendingLink {
                uri: span.uri,
                down: pos,
            });
            return;
        }
        match ev {
            PointerEvent::Down(button) => {
                let reported = self.tracking() && self.over_body(pos) && self.report(ev, pos);
                if reported {
                    self.mouse_captured = true;
                } else if button == TerminalMouseButton::Left
                    && self.over_body(pos)
                    && self.has_session()
                {
                    // The program does not take the press (tracking off, or Shift held): the
                    // selection does.
                    self.start_selection(pos);
                }
            }
            PointerEvent::Up(button) => {
                if button == TerminalMouseButton::Left
                    && let Some(link) = self.pending_link.take()
                {
                    self.open_link(&link.uri);
                    return;
                }
                if button == TerminalMouseButton::Left && std::mem::take(&mut self.selecting) {
                    self.send(Command::Select(SelectCmd::End {
                        copy: self.settings.copy_on_select,
                    }));
                }
                // Always through the mapping, which also ends a Shift bypass; sent only when the
                // press went to the program.
                let captured = std::mem::take(&mut self.mouse_captured);
                if let Some(ctx) = self.mouse_ctx() {
                    let mods = terminal_mods(self.mods);
                    let up = mouse_to_terminal(&mut self.mouse, ev, pos, mods, &ctx);
                    if captured && let Some(report) = up {
                        self.send(Command::Mouse(report));
                    }
                }
            }
            PointerEvent::Move => {}
        }
    }

    /// A press the app keeps: a click of a series at the cell edge nearest the pointer. Shift
    /// extends the selection (incremental click) when the program is not taking the mouse; with
    /// it taking the mouse, Shift only forces a new selection. Alt makes a column selection.
    fn start_selection(&mut self, pos: (f32, f32)) {
        let Some(ctx) = self.mouse_ctx() else { return };
        let cell = selection_position(&ctx, pos);
        let clicks = self.clicks.press(self.start.elapsed(), pos);
        let extend = self.mods.shift_key() && self.modes().mouse_tracking == MouseTracking::None;
        let column = self.mods.alt_key();
        let top = self.scroll_view().map_or(0, |s| s.viewport_top);
        self.send(Command::Select(SelectCmd::Start {
            cell,
            top,
            clicks,
            extend,
            column,
        }));
        self.selecting = true;
    }

    /// The pointer moved with the selecting button down.
    fn drag_selection(&mut self, pos: (f32, f32)) {
        let Some(ctx) = self.mouse_ctx() else { return };
        let cell = selection_position(&ctx, pos);
        let scroll = selection_scroll(&ctx, pos);
        let top = self.scroll_view().map_or(0, |s| s.viewport_top);
        self.send(Command::Select(SelectCmd::Drag { cell, top, scroll }));
    }

    fn on_wheel(&mut self, delta: MouseScrollDelta) {
        if self.overlay_open() {
            return;
        }
        let (Some(pos), Some(placed)) = (self.pointer.over(), self.placed) else {
            return;
        };
        if !self.has_session() || !terminal_hit(placed.layout.body, &self.toast_rects, pos) {
            return;
        }
        let Some(delta) = wheel_delta(delta) else {
            return;
        };
        let modes = self.modes();
        let alt_screen = self.tabs.active_item().is_some_and(|t| t.alt_screen);
        let ctx = WheelCtx {
            tracking: modes.mouse_tracking != MouseTracking::None,
            shift: self.mods.shift_key(),
            no_scrollback: alt_screen || self.settings.scrollback == 0,
            cell_h: placed.metrics.cell_h as f32,
        };
        match wheel(&mut self.wheel, delta, &ctx) {
            WheelAction::Reports(button, n) => {
                if let Some(mouse) = self.mouse_ctx() {
                    let up = button == TerminalMouseButton::WheelUp;
                    let mods = terminal_mods(self.mods);
                    for _ in 0..n {
                        self.send(Command::Mouse(wheel_report(&mouse, pos, up, mods)));
                    }
                }
            }
            WheelAction::Scroll(lines) => self.send(Command::Scroll(Scroll::Lines(lines))),
            WheelAction::Arrows { up } => self.send(Command::WheelArrows { up }),
            WheelAction::None => {}
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.win.is_some() {
            return;
        }
        let attrs = glass_attributes("Luneterm", WINDOW_SIZE, WINDOW_MIN, false);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.fail(event_loop, &format!("window: {e}"));
                return;
            }
        };
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowExtMacOS;
            window.set_option_as_alt(crate::input::option_as_alt(self.settings.option_as_meta));
        }
        if let Some(t) = &mut self.trace {
            if let Some(every) = t.click_every {
                t.synth = crate::os_event::start_synth_clicks(&window, every);
                if t.synth.is_none() {
                    eprintln!("luneterm: LUNETERM_TRACE_SWITCH_CLICK: no synthetic clicks here");
                }
            }
        }
        self.glass = apply_material(&window, &self.settings);
        let stack = match Stack::build(
            event_loop,
            &window,
            &self.settings,
            self.glass,
            &self.base_theme(),
            self.trace.is_some(),
            self.present,
        ) {
            Ok(s) => s,
            Err(e) => {
                self.fail(event_loop, &e);
                return;
            }
        };
        self.win = Some(Win {
            translator: Translator::new(window.inner_size(), window.scale_factor()),
            output: OutputState::new(),
            clipboard: Clipboard::new(),
            window,
        });
        self.stack = Some(stack);
        self.refresh_grid();
        self.start_tabs();
        let now = self.start.elapsed();
        for notice in std::mem::take(&mut self.startup_notices) {
            self.toasts
                .push(ToastSpec::new(ToastKind::Warning, notice), now);
        }
        // The first frame is drawn here, not on a redraw event a hidden window may never get;
        // the window is shown right after it.
        self.redraw(event_loop);
        // Direct, as urgent: the frame after the first (the window is shown by now).
        if let Some(win) = &self.win {
            win.window.request_redraw();
        }
        self.settle_flow(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        if let Some(t) = &mut self.trace {
            t.callback_begin();
        }
        let kind = match event {
            UserEvent::Wake
            | UserEvent::Update(_)
            | UserEvent::UpdateRestart
            | UserEvent::Control(_)
            | UserEvent::ProfileDelete(_) => Callback::Wake,
            UserEvent::TraceSwitch(_) => Callback::Auto,
        };
        self.efficiency.tick(Instant::now());
        self.urgent_scope = pacing::is_urgent(match event {
            UserEvent::Wake => EventKind::Wake,
            UserEvent::TraceSwitch(_) => EventKind::TraceSwitch,
            UserEvent::Update(_)
            | UserEvent::UpdateRestart
            | UserEvent::Control(_)
            | UserEvent::ProfileDelete(_) => EventKind::Other,
        });
        self.user_event_inner(event_loop, event);
        self.urgent_scope = false;
        self.settle_flow(event_loop);
        if let Some(t) = &mut self.trace {
            t.callback_end(kind);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(t) = &mut self.trace {
            t.callback_begin();
        }
        let kind = if matches!(event, WindowEvent::RedrawRequested) {
            Callback::Redraw
        } else {
            Callback::Window
        };
        self.efficiency.tick(Instant::now());
        self.urgent_scope = pacing::is_urgent(event_kind(&event));
        self.window_event_inner(event_loop, id, event);
        self.urgent_scope = false;
        self.settle_flow(event_loop);
        if let Some(t) = &mut self.trace {
            t.callback_end(kind);
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        // The quiet period of a background window may have passed (its deadline is in the flow).
        self.efficiency.tick(Instant::now());
        self.tick_update(Instant::now());
        // A paced frame's moment, or a `Repaint::At`, blink, workspace, settings or new-tab
        // deadline came due: one ask serves them all (a due pacer deadline means the slot is
        // free). An app deadline (`pending_flow`) that is due asks at once: held for the slot,
        // its past `WaitUntil` would spin the loop until the frame (D7: one frame per write).
        // While the window is hidden nothing asks, and `settle_flow` waits.
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            self.urgent_scope = pacing::is_urgent(EventKind::Deadline)
                || flow_due(self.pending_flow(), Instant::now());
            self.request_redraw();
            self.urgent_scope = false;
            self.settle_flow(event_loop);
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // A profile name still being typed in Settings is saved as leaving the page saves it.
        self.flush_profile_name();
        // An update check or download in flight stops now; the worker is waited for last.
        self.update.cancel();
        // The saves below must not run at the idle class (Windows) while the window is in the
        // background.
        self.efficiency.release_for_exit(Instant::now());
        if let Some(win) = &self.win {
            win.window.set_visible(false);
        }
        self.flush_workspace(true);
        self.flush_settings(true);
        self.shutdown();
        // The last writes: a disk that hangs does not hang the exit for long.
        if !self.persist.flush(Duration::from_secs(2)) {
            eprintln!("luneterm: the config files were not all written in time");
        }
        if !self.update.shutdown(UPDATE_WAIT) {
            eprintln!("luneterm: the update thread did not stop in time");
        }
        // Last, so the answer to the request that closed the last tab is out first; this takes
        // the socket away.
        self.ctl = None;
    }
}

impl App {
    fn user_event_inner(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Wake => {
                if event_loop.exiting() {
                    return;
                }
                // Every tab's Update is taken here (a hidden tab's too), and a frame is asked
                // for only when something the window shows changed.
                let worth_a_frame = self.pump(event_loop);
                if worth_a_frame && !self.occluded {
                    self.request_redraw();
                }
            }
            UserEvent::TraceSwitch(at) => {
                if event_loop.exiting() || self.modal.is_some() {
                    return;
                }
                if let Some(t) = &mut self.trace {
                    t.pending = Some(at);
                    t.press_arrived(at);
                }
                self.app_command(AppCommand::NextTab, event_loop);
            }
            UserEvent::Update(state) => self.on_update_state(state),
            UserEvent::Control(call) => self.control(call, event_loop),
            UserEvent::ProfileDelete(message) => self.on_profile_delete(&message),
            UserEvent::UpdateRestart => {
                // The normal quit: `exiting` saves the workspace and settings and ends the
                // sessions; the runtime applies the update once this process is gone.
                if !event_loop.exiting() {
                    event_loop.exit();
                }
            }
        }
    }

    fn window_event_inner(
        &mut self,
        event_loop: &ActiveEventLoop,
        _id: WindowId,
        event: WindowEvent,
    ) {
        // After `exit()` winit still delivers queued events; ignore them so no frame is acquired.
        if event_loop.exiting() {
            return;
        }
        if let Some(t) = &mut self.trace {
            t.event(&event);
        }
        let dragged_escape = match &event {
            WindowEvent::KeyboardInput { event: key, .. }
                if key.logical_key == Key::Named(NamedKey::Escape) =>
            {
                drag_takes_escape(
                    &mut self.drag_escape,
                    self.pane_dragging,
                    key.state.is_pressed(),
                    key.repeat,
                )
            }
            _ => false,
        };
        match &event {
            WindowEvent::CloseRequested => {
                // Closing the window closes every tab: it asks like they do.
                if self.modal.is_none() {
                    self.request_close(self.tabs.ids(), event_loop);
                }
                return;
            }
            WindowEvent::RedrawRequested => {
                self.redraw(event_loop);
                return;
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = *occluded;
                if *occluded {
                    self.pacer.clear();
                }
                self.refresh_visibility();
                if !occluded {
                    self.request_redraw();
                }
                return;
            }
            // The terminal owns the keyboard (D4): these never reach the translator.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if !self.overlay_open() && !dragged_escape => {
                self.on_key(event, *is_synthetic, event_loop);
                return;
            }
            // The page's own keys: Escape and the settings chord leave it; the rest is the
            // toolkit's (fields, lists, Tab).
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic,
                ..
            } if self.page.is_some()
                && self.modal.is_none()
                && self.menu.is_none()
                && !dragged_escape =>
            {
                if self.page_key(key, *is_synthetic) {
                    return;
                }
            }
            WindowEvent::Ime(ime) if !self.overlay_open() => {
                self.on_ime(ime);
                return;
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
                self.refresh_hover();
            }
            WindowEvent::Focused(focused) => {
                self.efficiency.set_focused(*focused, Instant::now());
                self.focused = *focused;
                if let Some(tab) = self.tabs.active_item_mut() {
                    tab.set_focus(*focused);
                }
                if !focused {
                    self.inbox_open = false;
                    self.press_clock.clear();
                    self.tip_hidden = true;
                    // Every press of ours ends here, the program's too: the window may never
                    // see the release.
                    self.pointer_left_terminal();
                    self.pointer.released(false);
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(stack) = &mut self.stack {
                    stack
                        .surface
                        .resize(&stack.renderer.gpu, size.width, size.height);
                }
            }
            // The window may be on another display now: its refresh rate sets the grid (D5).
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Moved(_) => self.refresh_grid(),
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(win) = &self.win {
                    let scale = win.window.scale_factor();
                    self.on_cursor_moved((
                        (position.x / scale) as f32,
                        (position.y / scale) as f32,
                    ));
                }
            }
            WindowEvent::CursorLeft { .. } => {
                let held = self.button_held();
                self.pointer.left(held);
                self.refresh_hover();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.on_mouse_button(*state, *button);
            }
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(*delta),
            _ => {}
        }
        let Some(win) = &mut self.win else { return };
        win.translator.window_event(&event);
        self.request_redraw();
    }
}

/// What pacing knows of a window event (D4).
fn event_kind(event: &WindowEvent) -> EventKind {
    match event {
        WindowEvent::MouseInput { .. } => EventKind::MouseButton,
        WindowEvent::KeyboardInput { .. } => EventKind::Key,
        WindowEvent::Ime(_) => EventKind::Ime,
        WindowEvent::Focused(_) => EventKind::Focus,
        WindowEvent::Resized(_) => EventKind::Resized,
        WindowEvent::ScaleFactorChanged { .. } => EventKind::ScaleFactorChanged,
        WindowEvent::Occluded(false) => EventKind::Unoccluded,
        WindowEvent::Occluded(true) => EventKind::Occluded,
        WindowEvent::DroppedFile(_) => EventKind::DroppedFile,
        WindowEvent::CloseRequested => EventKind::CloseRequested,
        WindowEvent::CursorMoved { .. } => EventKind::CursorMoved,
        WindowEvent::CursorEntered { .. } => EventKind::CursorEntered,
        WindowEvent::CursorLeft { .. } => EventKind::CursorLeft,
        WindowEvent::MouseWheel { .. } => EventKind::Wheel,
        WindowEvent::ModifiersChanged(_) => EventKind::ModifiersChanged,
        WindowEvent::HoveredFile(_) => EventKind::HoveredFile,
        WindowEvent::HoveredFileCancelled => EventKind::HoveredFileCancelled,
        WindowEvent::Moved(_) => EventKind::Moved,
        WindowEvent::RedrawRequested => EventKind::Redraw,
        _ => EventKind::Other,
    }
}

/// `LUNETERM_TRACE_SWITCH=1` (plan D11): one stderr line per frame from a tab switch until its
/// crossfade ends, every time in ms since `t0`, the arrival of the press or key that asked for the
/// switch (the switch itself when nothing did: a tab closing on its own). It prints numbers and
/// tab ids only: no terminal content, no paths, no environment.
#[derive(Debug, Default)]
struct SwitchTrace {
    /// The latest press (mouse button or key) no frame has taken yet.
    pending: Option<Instant>,
    /// The press the frame in progress took: a switch its output asks for started there.
    taken: Option<Instant>,
    switches: u32,
    run: Option<SwitchRun>,
    /// The frame in progress.
    frame: FrameStamps,
    /// The event loop's health over the current second.
    lp: LoopStats,
    /// `LUNETERM_TRACE_SWITCH_CLICK`: post a synthetic click this often once the window exists.
    click_every: Option<Duration>,
    /// The synthetic clicks' posting times (the known answer for the OS ages).
    synth: Option<std::sync::Arc<crate::os_event::SynthClicks>>,
}

/// Which `ApplicationHandler` callback ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Callback {
    Redraw,
    Window,
    Wake,
    Auto,
}

impl Callback {
    fn name(self) -> &'static str {
        match self {
            Callback::Redraw => "redraw",
            Callback::Window => "window",
            Callback::Wake => "wake",
            Callback::Auto => "auto",
        }
    }
}

/// What the event loop did over one window of about a second: how many callbacks of each kind,
/// how long they kept the UI thread, the longest one, the longest quiet gap between two, and how
/// long the presses (or auto switches) waited for the frame that took them.
#[derive(Debug, Clone, Copy, Default)]
struct LoopStats {
    since: Option<Instant>,
    begun: Option<Instant>,
    last_end: Option<Instant>,
    redraws: u32,
    windows: u32,
    wakes: u32,
    autos: u32,
    busy: Duration,
    wake_busy: Duration,
    max_cb: Duration,
    max_cb_kind: Option<Callback>,
    max_gap: Duration,
    /// Presses that arrived and wait for a frame to take them (the first one's arrival).
    press_waiting: Option<Instant>,
    presses: u32,
    max_press_to_frame: Duration,
    /// Time spent in the surface's acquire this span, and the longest single wait.
    acquire: Duration,
    acquire_max: Duration,
    /// OS timestamp → winit handing it over, real input (motion, presses, keys): count, sum, max.
    os: AgeStats,
    /// The same for the trace's synthetic clicks, and the largest disagreement between their
    /// OS-timestamp age and their `Instant` age (the instrument's own error).
    syn: AgeStats,
    syn_clock_err: f64,
}

/// Count, sum and largest of a set of ages in ms.
#[derive(Debug, Clone, Copy, Default)]
struct AgeStats {
    n: u32,
    sum: f64,
    max: f64,
}

impl AgeStats {
    fn add(&mut self, ms: f64) {
        self.n += 1;
        self.sum += ms;
        self.max = self.max.max(ms);
    }

    fn mean(&self) -> f64 {
        if self.n == 0 {
            f64::NAN
        } else {
            self.sum / f64::from(self.n)
        }
    }
}

/// One switch being traced.
#[derive(Debug, Clone, Copy)]
struct SwitchRun {
    n: u32,
    t0: Instant,
    new: TabId,
    /// Frames printed so far.
    frame: u32,
    /// A frame drawing `new` in slot 0 was presented.
    shown: bool,
}

/// When each part of one frame ended.
#[derive(Debug, Default, Clone, Copy)]
struct FrameStamps {
    start: Option<Instant>,
    pump: Option<Instant>,
    acquire: Option<Instant>,
    present: Option<Instant>,
    /// The crossfade was running when the frame began.
    fading: bool,
    /// The tab drawn in slot 0 (the active one).
    slot0: Option<TabId>,
    phases: Option<crate::render::DrawPhases>,
}

/// `t` in ms after `t0` (negative before it), or NaN when the frame never got there.
fn ms_since(t0: Instant, t: Option<Instant>) -> f64 {
    match t {
        Some(t) if t >= t0 => (t - t0).as_secs_f64() * 1e3,
        Some(t) => -((t0 - t).as_secs_f64() * 1e3),
        None => f64::NAN,
    }
}

impl SwitchTrace {
    /// A window event arrived: a press is what a switch may start from.
    fn event(&mut self, event: &WindowEvent) {
        let press = matches!(
            event,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } | WindowEvent::KeyboardInput {
                event: KeyEvent {
                    state: ElementState::Pressed,
                    ..
                },
                ..
            }
        );
        use crate::os_event::{InputKind, current_age};
        let kind = match event {
            WindowEvent::MouseInput { .. } if press => Some(InputKind::Press),
            WindowEvent::KeyboardInput { .. } if press => Some(InputKind::Key),
            WindowEvent::CursorMoved { .. } => Some(InputKind::Motion),
            _ => None,
        };
        let age = kind.and_then(current_age);
        let now = Instant::now();
        // A synthetic click's ages by both clocks (its press; its motions are not counted).
        let synthetic = age.and_then(|a| {
            let by_instant = self.synth.as_ref()?.posted_ms_ago(a.stamp, now)?;
            Some((a.ms, by_instant))
        });
        match (age, synthetic) {
            (Some(a), None) => self.lp.os.add(a.ms),
            (Some(_), Some((ms, by_instant))) if kind == Some(InputKind::Press) => {
                self.lp.syn.add(ms);
                self.lp.syn_clock_err = self.lp.syn_clock_err.max((ms - by_instant).abs());
            }
            _ => {}
        }
        if press {
            self.pending = Some(now);
            self.press_arrived(now);
            let what = if kind == Some(InputKind::Key) {
                "key"
            } else {
                "mouse"
            };
            match age {
                Some(a) => eprintln!(
                    "press: kind={what} os_age_ms={:.2} synthetic={}",
                    a.ms,
                    u8::from(synthetic.is_some())
                ),
                // The event AppKit dispatches is not this one (winit queued it), or no OS stamp.
                None => eprintln!("press: kind={what} os_age_ms=NaN"),
            }
        }
    }

    /// One surface acquire took `d`.
    fn acquire_waited(&mut self, d: Duration) {
        self.lp.acquire += d;
        self.lp.acquire_max = self.lp.acquire_max.max(d);
    }

    /// A press (or an auto switch posted at `at`) reached the app.
    fn press_arrived(&mut self, at: Instant) {
        self.lp.presses += 1;
        self.lp.press_waiting.get_or_insert(at);
    }

    /// The frame in progress took the input that was waiting.
    fn press_taken(&mut self) {
        if let (Some(at), Some(start)) = (self.lp.press_waiting.take(), self.frame.start) {
            let waited = start.saturating_duration_since(at);
            self.lp.max_press_to_frame = self.lp.max_press_to_frame.max(waited);
        }
    }

    /// An `ApplicationHandler` callback starts.
    fn callback_begin(&mut self) {
        let now = Instant::now();
        if let Some(end) = self.lp.last_end {
            self.lp.max_gap = self.lp.max_gap.max(now.saturating_duration_since(end));
        }
        self.lp.since.get_or_insert(now);
        self.lp.begun = Some(now);
    }

    /// The callback begun last ended; about once a second, one `loop:` line.
    fn callback_end(&mut self, kind: Callback) {
        let now = Instant::now();
        let lp = &mut self.lp;
        let took = lp
            .begun
            .map_or(Duration::ZERO, |b| now.saturating_duration_since(b));
        lp.busy += took;
        match kind {
            Callback::Redraw => lp.redraws += 1,
            Callback::Window => lp.windows += 1,
            Callback::Wake => {
                lp.wakes += 1;
                lp.wake_busy += took;
            }
            Callback::Auto => lp.autos += 1,
        }
        if took > lp.max_cb {
            lp.max_cb = took;
            lp.max_cb_kind = Some(kind);
        }
        lp.last_end = Some(now);
        let Some(since) = lp.since else { return };
        let span = now.saturating_duration_since(since);
        if span < Duration::from_secs(1) {
            return;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        eprintln!(
            "loop: span={:.0} redraws={} window_events={} wakes={} autos={} presses={} \
             busy={:.1} wake_busy={:.1} max_cb={:.2} max_cb_kind={} max_gap={:.1} \
             max_press_to_frame={:.1} os_n={} os_mean={:.2} os_max={:.2} syn_n={} \
             syn_mean={:.2} syn_max={:.2} syn_clock_err={:.2} acquire_ms={:.1} acquire_max={:.2}",
            ms(span),
            lp.redraws,
            lp.windows,
            lp.wakes,
            lp.autos,
            lp.presses,
            ms(lp.busy),
            ms(lp.wake_busy),
            ms(lp.max_cb),
            lp.max_cb_kind.map_or("none", Callback::name),
            ms(lp.max_gap),
            ms(lp.max_press_to_frame),
            lp.os.n,
            lp.os.mean(),
            lp.os.max,
            lp.syn.n,
            lp.syn.mean(),
            lp.syn.max,
            lp.syn_clock_err,
            ms(lp.acquire),
            ms(lp.acquire_max),
        );
        *lp = LoopStats {
            last_end: lp.last_end,
            press_waiting: lp.press_waiting,
            ..LoopStats::default()
        };
    }

    /// The active tab became `new` at `now`.
    fn switched(&mut self, new: TabId, now: Instant) {
        let t0 = self.taken.or_else(|| self.pending.take()).unwrap_or(now);
        self.switches += 1;
        if let Some(old) = self.run.take() {
            eprintln!("switch: n={} superseded after {} frames", old.n, old.frame);
        }
        let build = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };
        eprintln!(
            "switch: n={} begin build={build} to=tab{new} asked_at=-{:.2}",
            self.switches,
            ms_since(t0, Some(now)),
        );
        self.run = Some(SwitchRun {
            n: self.switches,
            t0,
            new,
            frame: 0,
            shown: false,
        });
    }

    /// The frame in progress is done: its line, while a switch is being traced.
    fn frame_done(&mut self) -> Option<TraceLine> {
        self.taken = None;
        let run = self.run.as_mut()?;
        let f = self.frame;
        let first_new = !run.shown && f.present.is_some() && f.slot0 == Some(run.new);
        run.shown |= first_new;
        let end = run.shown && !f.fading;
        let line = TraceLine {
            n: run.n,
            f: run.frame,
            t0: run.t0,
            stamps: f,
            first_new,
            end,
        };
        run.frame += 1;
        if end {
            self.run = None;
        }
        Some(line)
    }
}

/// One frame of a traced switch.
#[derive(Debug, Clone, Copy)]
struct TraceLine {
    n: u32,
    f: u32,
    t0: Instant,
    stamps: FrameStamps,
    /// The first presented frame with the new tab in slot 0.
    first_new: bool,
    /// The crossfade is over: the trace of this switch ends here.
    end: bool,
}

impl std::fmt::Display for TraceLine {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let f = &self.stamps;
        let ms = |t| ms_since(self.t0, t);
        let p = f.phases;
        let at = |d: fn(&crate::render::DrawPhases) -> Duration| p.map(|p| p.start + d(&p));
        write!(
            out,
            "switch: n={} f={} start={:.2} pump={:.2} acquire={:.2} ui={:.2} active={:.2} \
             assign={:.2} fading={:.2} draw_with={:.2} present={:.2}",
            self.n,
            self.f,
            ms(f.start),
            ms(f.pump),
            ms(f.acquire),
            ms(at(|p| p.ui)),
            ms(at(|p| p.active)),
            ms(at(|p| p.assign)),
            ms(at(|p| p.fading)),
            ms(at(|p| p.draw_with)),
            ms(f.present),
        )?;
        if let Some(p) = p {
            write!(
                out,
                " views_created={} rows_active={} full={} rows_fading={} rasters_font={} \
                 rasters_custom={}",
                p.views_created,
                p.active_rows,
                u8::from(p.active_full),
                p.fading_rows,
                p.font_rasters,
                p.custom_rasters,
            )?;
        }
        write!(out, " fade_running={}", u8::from(f.fading))?;
        if self.first_new {
            out.write_str(" FIRST_NEW_PRESENTED")?;
        }
        if self.end {
            out.write_str(" FADE_END")?;
        }
        Ok(())
    }
}

/// What the presses of ours that are down hold (see [`App::holds`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Holds {
    /// A selection follows the pointer.
    selecting: bool,
    /// The program has seen a press and not its release.
    captured: bool,
    /// The scroll thumb is being dragged.
    thumb: bool,
    /// A press on a link waits to be a click or a drag.
    link: bool,
}

impl Holds {
    fn any(self) -> bool {
        self.selecting || self.captured || self.thumb || self.link
    }
}

/// What a release under an overlay asks the app to send.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Ended {
    /// Tell the engine the selection ended.
    end_selection: bool,
    /// Tell the program its button went up.
    release_to_program: bool,
}

/// The holds that remain, and what to send, when a button is released while an overlay covers the
/// terminal. `left` is the released button; `program_button` says it is the one the program saw
/// pressed. The primary button's holds (selection, thumb, link press) end with it, and a pending
/// link is only dropped, never opened.
fn release_under_overlay(holds: Holds, left: bool, program_button: bool) -> (Holds, Ended) {
    let mut h = holds;
    let mut e = Ended::default();
    if left {
        e.end_selection = h.selecting;
        h.selecting = false;
        h.thumb = false;
        h.link = false;
    }
    if h.captured && program_button {
        e.release_to_program = true;
        h.captured = false;
    }
    (h, e)
}

/// The release of the press the program has seen, at `at` (the pointer's last position and the
/// mapping of the tab that owns the press). `None` when there is no such press or no position.
fn program_release(
    mouse: &mut MouseState,
    at: Option<((f32, f32), MouseCtx)>,
    mods: TerminalModifiers,
) -> Option<TerminalMouseEvent> {
    let button = mouse.held_button()?;
    let (pos, ctx) = at?;
    mouse_to_terminal(mouse, PointerEvent::Up(button), pos, mods, &ctx)
}

/// What a tab being left is told about the presses still down in it: the selection drag ends (its
/// engine would go on autoscrolling), and a press its program saw is released. `at` is built from
/// the tab being left, not the one taking over.
fn end_left_tab_holds(
    holds: Holds,
    mouse: &mut MouseState,
    at: Option<((f32, f32), MouseCtx)>,
    mods: TerminalModifiers,
    out: &mut Vec<Command>,
) {
    if holds.selecting {
        out.push(Command::Select(SelectCmd::End { copy: false }));
    }
    if holds.captured
        && let Some(report) = program_release(mouse, at, mods)
    {
        out.push(Command::Mouse(report));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups::{Group, GroupColor};
    use lune_vt::TerminalMouseEventType;

    fn listed(names: &[(&str, &str)]) -> Profiles {
        let mut profiles = Profiles::default();
        for (id, name) in names {
            profiles
                .create(
                    ProfileId::parse(id).expect("id"),
                    name,
                    crate::profiles::ProfileColor::Blue,
                    crate::profiles::Share::recommended(),
                )
                .expect("create");
        }
        profiles
    }

    /// 8.1: every way of asking for a plain new tab goes through [`profile_for_new_tab`], which
    /// gives the "Use for new tabs" profile while it is listed; Duplicate keeps the source tab's.
    #[test]
    fn every_caller_of_a_new_tab_gets_the_new_tab_profile_and_duplicate_keeps_its_own() {
        let work = ProfileId::parse("p7k2m").expect("id");
        let play = ProfileId::parse("q8r3n").expect("id");
        let mut profiles = listed(&[("p7k2m", "Work"), ("q8r3n", "Play")]);
        // None marked: Default for every caller; Duplicate of a profile tab stays in it.
        for source in NewTabSource::ALL {
            let got = profile_for_new_tab(source, &profiles, Some(&play));
            let want = (source == NewTabSource::Duplicate).then(|| play.clone());
            assert_eq!(got, want, "{source:?}, none marked");
        }
        assert!(profiles.set_new_tab(Some(&work)));
        for source in NewTabSource::ALL {
            let got = profile_for_new_tab(source, &profiles, Some(&play));
            let want = if source == NewTabSource::Duplicate {
                &play
            } else {
                &work
            };
            assert_eq!(got.as_ref(), Some(want), "{source:?}, Work marked");
            // A Default tab duplicates to Default, whatever is marked.
            let from_default = profile_for_new_tab(source, &profiles, None);
            assert_eq!(
                from_default,
                (source != NewTabSource::Duplicate).then(|| work.clone()),
                "{source:?} from a Default tab"
            );
        }
        // A mark that is no longer listed is Default, not the stale id.
        profiles.new_tab = Some(ProfileId::parse("zzzzz").expect("id"));
        for source in NewTabSource::ALL {
            assert_eq!(
                profile_for_new_tab(source, &profiles, None),
                None,
                "{source:?}"
            );
        }
    }

    #[test]
    fn the_os_title_names_the_profile_after_the_label() {
        assert_eq!(os_title_of(Some("zsh"), None), "zsh");
        assert_eq!(os_title_of(None, None), DEFAULT_TITLE);
        assert_eq!(os_title_of(Some("zsh"), Some("Work")), "zsh \u{b7} Work");
        assert_eq!(
            os_title_of(None, Some("Work")),
            format!("{DEFAULT_TITLE} \u{b7} Work")
        );
    }

    #[test]
    fn the_tables_bind_the_profile_keys_only_while_a_profile_exists() {
        for macos in [true, false] {
            let (none, none_no_copy) = shortcut_tables(macos, 0);
            let (two, two_no_copy) = shortcut_tables(macos, 2);
            for table in [&none, &none_no_copy] {
                // The picker's chord alone does not wait for a profile on macOS.
                assert_eq!(table.binds(AppCommand::ProfileMenu), macos);
                assert!(!table.binds(AppCommand::NewTabInProfile(1)));
            }
            for table in [&two, &two_no_copy] {
                assert!(table.binds(AppCommand::ProfileMenu));
                assert!(table.binds(AppCommand::NewTabInProfile(3)));
                assert!(!table.binds(AppCommand::NewTabInProfile(4)));
            }
            assert!(two.binds(AppCommand::Copy) && !two_no_copy.binds(AppCommand::Copy));
        }
    }

    #[test]
    fn a_restore_of_three_tabs_of_one_profile_reconciles_it_once() {
        let a = ProfileId::parse("p7k2m").expect("id");
        let b = ProfileId::parse("q8r3n").expect("id");
        let mut batch = ReconcileBatch::default();
        // Outside a batch (an interactive tab, a toggle) it is needed every time.
        assert!(batch.needed(&a) && batch.needed(&a));
        batch.begin();
        let restored = [&a, &a, &b, &a];
        let reconciled = restored.iter().filter(|id| batch.needed(id)).count();
        assert_eq!(reconciled, 2, "once per profile, not once per tab");
        batch.end();
        // The batch is over: the next tab reconciles again.
        assert!(batch.needed(&a));
    }

    /// One frame of the app's loop as the trace sees it: begun, its input taken, drawn with
    /// `slot0` active, presented, done.
    fn traced_frame(t: &mut SwitchTrace, slot0: TabId, fading: bool) -> Option<TraceLine> {
        t.taken = None;
        let now = Instant::now();
        t.frame = FrameStamps {
            start: Some(now),
            pump: Some(now),
            acquire: Some(now),
            present: Some(now),
            fading,
            slot0: Some(slot0),
            phases: None,
        };
        t.taken = t.pending.take();
        t.frame_done()
    }

    #[test]
    fn a_click_switch_starts_at_the_press_the_frame_took_and_ends_with_the_fade() {
        let mut t = SwitchTrace::default();
        let press = Instant::now();
        t.pending = Some(press);
        // The frame that takes the press draws the old tab; its output asks for the switch.
        t.taken = None;
        t.frame = FrameStamps {
            start: Some(press),
            present: Some(press),
            slot0: Some(1),
            ..FrameStamps::default()
        };
        t.taken = t.pending.take();
        t.switched(2, press + Duration::from_millis(5));
        assert_eq!(t.run.map(|r| r.t0), Some(press), "t0 is the press");
        let f0 = t.frame_done().expect("traced");
        assert_eq!((f0.f, f0.first_new, f0.end), (0, false, false));
        let f1 = traced_frame(&mut t, 2, true).expect("traced");
        assert_eq!((f1.f, f1.first_new, f1.end), (1, true, false));
        let f2 = traced_frame(&mut t, 2, true).expect("traced");
        assert_eq!((f2.f, f2.first_new, f2.end), (2, false, false));
        let f3 = traced_frame(&mut t, 2, false).expect("traced");
        assert_eq!((f3.f, f3.first_new, f3.end), (3, false, true));
        assert!(t.run.is_none());
        assert!(traced_frame(&mut t, 2, false).is_none(), "idle: no line");
    }

    #[test]
    fn a_key_switch_starts_at_the_key_and_a_switch_of_its_own_at_itself() {
        let mut t = SwitchTrace::default();
        let key = Instant::now();
        t.pending = Some(key);
        let now = key + Duration::from_millis(1);
        t.switched(2, now);
        assert_eq!(t.run.map(|r| r.t0), Some(key));
        assert_eq!(t.pending, None, "the key is used up");
        // A tab that closes on its own: no press asked for it.
        t.switched(1, now);
        assert_eq!(t.run.map(|r| (r.n, r.t0)), Some((2, now)));
        // No fade (motion off): the first frame of the new tab is also the last.
        let f = traced_frame(&mut t, 1, false).expect("traced");
        assert!(f.first_new && f.end);
    }

    #[test]
    fn age_stats_count_sum_and_max() {
        let mut a = AgeStats::default();
        assert!(a.mean().is_nan());
        for ms in [2.0, 6.0, 1.0] {
            a.add(ms);
        }
        assert_eq!((a.n, a.max), (3, 6.0));
        assert!((a.mean() - 3.0).abs() < 1e-12);
    }

    #[test]
    fn a_trace_line_is_numbers_and_markers_only() {
        let t0 = Instant::now();
        let at = |ms| Some(t0 + Duration::from_millis(ms));
        let line = TraceLine {
            n: 3,
            f: 1,
            t0,
            stamps: FrameStamps {
                start: at(10),
                pump: at(11),
                acquire: at(20),
                present: at(30),
                fading: true,
                slot0: Some(7),
                phases: None,
            },
            first_new: true,
            end: false,
        };
        let text = line.to_string();
        assert!(
            text.starts_with("switch: n=3 f=1 start=10.00 pump=11.00 acquire=20.00 ui=NaN"),
            "{text}"
        );
        assert!(
            text.ends_with("present=30.00 fade_running=1 FIRST_NEW_PRESENTED"),
            "{text}"
        );
        assert!(
            text.chars().all(|c| c.is_ascii_graphic() || c == ' '),
            "{text}"
        );
    }

    fn left_tab_ctx(cols: usize, rows: usize) -> MouseCtx {
        let m = lune_termview::CellMetrics {
            cell_w: 8,
            cell_h: 17,
            char_h: 15,
            char_top: 1,
            baseline: 13,
            font_size: 13.0,
            scale: 1.0,
        };
        MouseCtx {
            layout: lune_termview::GridLayout::new((0.0, 0.0), m),
            cols,
            rows,
            pixel_reports: false,
        }
    }

    /// A press the program saw, on the grid `ctx`.
    fn pressed(ctx: &MouseCtx) -> MouseState {
        let mut m = MouseState::default();
        let down = PointerEvent::Down(TerminalMouseButton::Left);
        assert!(
            mouse_to_terminal(&mut m, down, (4.0, 4.0), TerminalModifiers::default(), ctx)
                .is_some()
        );
        m
    }

    /// F7: leaving a tab mid-drag. The engine's selection ends (it would autoscroll on, hidden),
    /// the program sees its button go up, and the report is clamped to the grid of the tab being
    /// left: a different grid taking over must not change where the button went up.
    #[test]
    fn a_tab_left_during_a_press_is_told_it_ended() {
        let none = TerminalModifiers::default();
        let old = left_tab_ctx(10, 5);
        let far = (4000.0, 4000.0);
        let holds = Holds {
            selecting: true,
            captured: true,
            ..Holds::default()
        };
        let mut mouse = pressed(&old);
        let mut sent = Vec::new();
        end_left_tab_holds(holds, &mut mouse, Some((far, old)), none, &mut sent);
        assert_eq!(sent.len(), 2);
        assert!(matches!(
            sent[0],
            Command::Select(SelectCmd::End { copy: false })
        ));
        let Command::Mouse(up) = &sent[1] else {
            panic!("{:?}", sent[1]);
        };
        assert_eq!(up.kind, TerminalMouseEventType::Up);
        assert_eq!((up.col, up.row), (9, 4), "the left tab's last cell");
        assert_eq!(mouse.held_button(), None);

        // No hold: nothing is said, even with a button the mapping remembers (a Shift bypass goes
        // to the selection, never to the program).
        let mut mouse = pressed(&old);
        let mut sent = Vec::new();
        end_left_tab_holds(
            Holds::default(),
            &mut mouse,
            Some((far, old)),
            none,
            &mut sent,
        );
        assert!(sent.is_empty());

        // Selection only.
        let holds = Holds {
            selecting: true,
            ..Holds::default()
        };
        end_left_tab_holds(holds, &mut MouseState::default(), None, none, &mut sent);
        assert!(matches!(
            sent[..],
            [Command::Select(SelectCmd::End { copy: false })]
        ));

        // Captured with no position to report at: no invented report.
        let holds = Holds {
            captured: true,
            ..Holds::default()
        };
        let mut sent = Vec::new();
        end_left_tab_holds(holds, &mut pressed(&old), None, none, &mut sent);
        assert!(sent.is_empty());
    }

    /// A drag that ends outside the window: the pointer leaves with the button down, and the
    /// release still arrives. It must be handled from the last position, and only then is the
    /// pointer forgotten. (Before: the position was dropped on leaving, the release returned
    /// early, and the selection stayed "down", so later moves dragged it.) The class: every hold
    /// a press sets (selection, program press, scroll thumb, link press) is ended by a release
    /// that needs no pointer position.
    #[test]
    fn a_release_after_the_pointer_left_the_window_is_still_at_the_last_position() {
        let mut p = Pointer::default();
        p.moved((10.0, 20.0));
        // Left with the button down: hover sees nothing, the release sees the last position.
        p.left(true);
        assert_eq!(p.over(), None);
        assert_eq!(p.last(), Some((10.0, 20.0)));
        // Still held (a second button): not forgotten yet.
        assert!(!p.released(true));
        assert_eq!(p.last(), Some((10.0, 20.0)));
        // The last button up: forgotten, and the caller refreshes hover.
        assert!(p.released(false));
        assert_eq!((p.over(), p.last()), (None, None));
        // Nothing to forget a second time.
        assert!(!p.released(false));
    }

    #[test]
    fn leaving_with_no_button_down_forgets_the_pointer_and_moving_back_finds_it() {
        let mut p = Pointer::default();
        p.moved((1.0, 2.0));
        p.left(false);
        assert_eq!((p.over(), p.last()), (None, None));
        // Leaving with a button down, then entering again before the release.
        p.moved((3.0, 4.0));
        p.left(true);
        p.moved((5.0, 6.0));
        assert_eq!(p.over(), Some((5.0, 6.0)));
        assert!(!p.released(false), "it never left for good");
        // A leave with no position known is nothing to keep.
        let mut none = Pointer::default();
        none.left(true);
        assert_eq!(none, Pointer::default());
    }

    #[test]
    fn a_modifier_alone_is_not_a_key_that_hides_the_tooltip() {
        for key in [
            NamedKey::Shift,
            NamedKey::Super,
            NamedKey::Control,
            NamedKey::Alt,
        ] {
            assert!(is_modifier_key(&Key::Named(key)), "{key:?}");
        }
        assert!(!is_modifier_key(&Key::Named(NamedKey::Enter)));
        assert!(!is_modifier_key(&Key::Named(NamedKey::Escape)));
        assert!(!is_modifier_key(&Key::Character("a".into())));
    }

    #[test]
    fn escape_is_a_drags_from_its_press_to_its_release() {
        let mut held = false;
        let mut key =
            |dragging, pressed, repeat| drag_takes_escape(&mut held, dragging, pressed, repeat);
        // No drag: the terminal's, with its repeats and release.
        assert!(!key(false, true, false));
        assert!(!key(false, true, true));
        assert!(!key(false, false, false));
        // During a drag: the drag's, also once the press has ended the drag.
        assert!(key(true, true, false));
        assert!(key(false, true, true));
        assert!(key(false, false, false));
        // The next one is the terminal's again, and a release lost with the window's focus is
        // made good by the next press.
        assert!(!key(false, true, false));
        assert!(key(true, true, false));
        assert!(!key(false, true, false));
        // A drag that starts while the key is down takes nothing of that press.
        assert!(!key(true, true, true));
        assert!(!key(true, false, false));
    }

    #[test]
    fn the_earlier_flow_wins() {
        let (soon, later) = (Instant::now(), Instant::now() + Duration::from_secs(1));
        let until = ControlFlow::WaitUntil;
        assert_eq!(
            merge_flow(ControlFlow::Wait, ControlFlow::Wait),
            ControlFlow::Wait
        );
        assert_eq!(merge_flow(until(later), ControlFlow::Wait), until(later));
        assert_eq!(merge_flow(ControlFlow::Wait, until(later)), until(later));
        assert_eq!(merge_flow(until(later), until(soon)), until(soon));
        assert_eq!(
            merge_flow(until(soon), ControlFlow::Poll),
            ControlFlow::Poll
        );
    }

    #[test]
    fn a_deferred_ask_is_in_the_settled_flow() {
        // I1: a paced ask the pacer defers is the control flow's deadline after the callback.
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut p = Pacer::new(Cadence::hz(60));
        p.frame_started(ms(0));
        assert!(!p.ask(ms(1), Duration::ZERO, false));
        let free_at = Cadence::hz(60).next_tick(ms(0)).expect("a tick");
        assert_eq!(p.deadline(), Some(free_at));
        assert_eq!(
            settled_flow(p.deadline(), ControlFlow::Wait, false, start),
            ControlFlow::WaitUntil(start + free_at)
        );
        // An earlier app deadline wins; a later one does not hide the pacer's.
        let soon = start + ms(5);
        let later = start + ms(500);
        assert_eq!(
            settled_flow(p.deadline(), ControlFlow::WaitUntil(soon), false, start),
            ControlFlow::WaitUntil(soon)
        );
        assert_eq!(
            settled_flow(p.deadline(), ControlFlow::WaitUntil(later), false, start),
            ControlFlow::WaitUntil(start + free_at)
        );
        // Nothing deferred: the app's deadlines alone, or waiting.
        assert_eq!(
            settled_flow(None, ControlFlow::WaitUntil(later), false, start),
            ControlFlow::WaitUntil(later)
        );
        assert_eq!(
            settled_flow(None, ControlFlow::Wait, false, start),
            ControlFlow::Wait
        );
        // An app deadline that has come asks its frame at once.
        assert!(flow_due(ControlFlow::WaitUntil(soon), soon));
        assert!(!flow_due(ControlFlow::WaitUntil(later), soon));
        assert!(!flow_due(ControlFlow::Wait, later));
        // Hidden: wait, whatever is deferred (I4).
        assert_eq!(
            settled_flow(p.deadline(), ControlFlow::WaitUntil(soon), true, start),
            ControlFlow::Wait
        );
    }

    #[test]
    fn the_blink_runs_only_while_active_and_toggles_each_period() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut b = Blink::default();
        // Not active: on, no timer.
        assert_eq!(b.tick(t0, false), None);
        assert!(b.on());
        // Active: the first tick starts the period with the cursor on.
        assert_eq!(b.tick(t0, true), Some(t0 + ms(600)));
        assert!(b.on());
        // Before the deadline nothing changes.
        assert_eq!(b.tick(t0 + ms(599), true), Some(t0 + ms(600)));
        assert!(b.on());
        // At the deadline it toggles and re-arms from now.
        assert_eq!(b.tick(t0 + ms(600), true), Some(t0 + ms(1200)));
        assert!(!b.on());
        assert_eq!(b.tick(t0 + ms(1200), true), Some(t0 + ms(1800)));
        assert!(b.on());
        // A late tick toggles once, not once per missed period.
        assert_eq!(b.tick(t0 + ms(5000), true), Some(t0 + ms(5600)));
        assert!(!b.on());
        // Losing focus (or a non-blinking cursor) stops the timer and shows the cursor.
        assert_eq!(b.tick(t0 + ms(5001), false), None);
        assert!(b.on());
        assert_eq!(b, Blink::default());
    }

    /// D19: a ring starts when a row was recorded in a focused window and the last one began 3 s
    /// or more ago; never unfocused, never inside the gap, never without a recorded row.
    #[test]
    fn a_ring_starts_on_a_recorded_row_in_a_focused_window_outside_the_gap() {
        let ms = Duration::from_millis;
        let t = ms(10_000);
        // Focused + recorded, no ring before: starts now.
        assert_eq!(ring_after(None, true, true, t), Some(t));
        // Unfocused: none, and the last start is kept.
        assert_eq!(ring_after(None, true, false, t), None);
        assert_eq!(ring_after(Some(ms(1)), true, false, t), Some(ms(1)));
        // Nothing recorded: no change.
        assert_eq!(ring_after(None, false, true, t), None);
        // Inside the gap: the last start stays (the ring is not restarted).
        assert_eq!(ring_after(Some(t), true, true, t + ms(2999)), Some(t));
        // At the gap: a new ring.
        assert_eq!(
            ring_after(Some(t), true, true, t + ms(3000)),
            Some(t + ms(3000))
        );
    }

    /// The ring the button is handed: only while unread, focused and inside `RING_LEN`.
    #[test]
    fn the_button_is_handed_a_ring_only_while_unread_focused_and_inside_its_second() {
        let ms = Duration::from_millis;
        let s = Some(ms(5000));
        assert_eq!(ring_for_frame(s, 3, true, ms(5000)), s);
        assert_eq!(ring_for_frame(s, 3, true, ms(5999)), s);
        assert_eq!(
            ring_for_frame(s, 3, true, ms(6000)),
            None,
            "the ring is over"
        );
        assert_eq!(
            ring_for_frame(s, 0, true, ms(5100)),
            None,
            "all read mid-ring"
        );
        assert_eq!(ring_for_frame(s, 3, false, ms(5100)), None, "unfocused");
        assert_eq!(ring_for_frame(None, 3, true, ms(5100)), None);
    }

    /// The arrival path end to end through `hear` and the rule: a bell in a background tab of a
    /// focused window rings; the same bell unfocused does not, and nothing is recorded for the
    /// active tab.
    #[test]
    fn hear_then_the_rule_rings_for_a_background_bell_only() {
        let now = Duration::from_secs(1);
        let (_, _, h) = heard(1, vec![], true, false, true);
        assert_eq!(ring_after(None, h.recorded, true, now), Some(now));
        let (_, _, h) = heard(1, vec![], false, false, true);
        assert!(h.recorded);
        assert_eq!(ring_after(None, h.recorded, false, now), None);
        let (_, _, h) = heard(1, vec![], true, true, true);
        assert!(!h.recorded);
        assert_eq!(ring_after(None, h.recorded, true, now), None);
    }

    fn msg(title: &str, body: &str) -> Message {
        Message {
            title: title.to_owned(),
            body: body.to_owned(),
        }
    }

    /// `hear` over a fresh inbox: (inbox, candidates, heard).
    fn heard(
        bells: u32,
        messages: Vec<Message>,
        focused: bool,
        active: bool,
        on: bool,
    ) -> (Inbox, Vec<ToastCandidate>, Heard) {
        let mut inbox = Inbox::new();
        let mut cands = Vec::new();
        let h = hear(
            &mut inbox,
            &mut cands,
            7,
            bells,
            messages,
            focused,
            active,
            on,
            Duration::from_secs(1),
        );
        (inbox, cands, h)
    }

    #[test]
    fn a_bell_is_routed_by_focus_and_by_whether_its_tab_is_active() {
        // focused, active: nothing.
        let (i, c, h) = heard(1, vec![], true, true, true);
        assert!(i.is_empty() && c.is_empty());
        assert_eq!(h, Heard::default());
        // focused, other tab: a row, no attention, no toast.
        let (i, c, h) = heard(2, vec![], true, false, true);
        assert_eq!((i.unread(), i.tab_unread(7), c.len()), (1, 1, 0));
        assert_eq!(i.entries().next().map(|n| n.count), Some(2));
        assert_eq!(
            h,
            Heard {
                recorded: true,
                attention: false
            }
        );
        // unfocused, active: attention only.
        let (i, _, h) = heard(1, vec![], false, true, true);
        assert!(i.is_empty());
        assert_eq!(
            h,
            Heard {
                recorded: false,
                attention: true
            }
        );
        // unfocused, other tab: row and attention.
        let (i, c, h) = heard(1, vec![], false, false, true);
        assert_eq!((i.unread(), c.len()), (1, 0));
        assert_eq!(
            h,
            Heard {
                recorded: true,
                attention: true
            }
        );
        // No bell: nothing, whatever the state.
        let (i, _, h) = heard(0, vec![], false, false, true);
        assert!(i.is_empty());
        assert_eq!(h, Heard::default());
    }

    #[test]
    fn a_point_under_a_toast_is_not_the_terminals_but_a_point_beside_it_is() {
        let body = Rect::new(10.0, 40.0, 800.0, 500.0);
        let toast = Rect::new(500.0, 400.0, 300.0, 100.0);
        let other = Rect::new(500.0, 290.0, 300.0, 100.0);
        // Inside the body, outside every toast: the terminal's.
        assert!(terminal_hit(body, &[toast, other], (100.0, 100.0)));
        assert!(terminal_hit(body, &[toast, other], (499.0, 450.0)));
        // Inside a toast (any of them, its buttons included): no press, report, selection start,
        // hover or wheel reaches the terminal.
        assert!(!terminal_hit(body, &[toast, other], (600.0, 450.0)));
        assert!(!terminal_hit(body, &[toast, other], (600.0, 300.0)));
        // The rect's edges: left and top inside, right and bottom outside (the toolkit's rule).
        assert!(!terminal_hit(body, &[toast], (500.0, 400.0)));
        assert!(terminal_hit(body, &[toast], (800.0, 450.0)));
        // Outside the body is never the terminal's, a toast or not.
        assert!(!terminal_hit(body, &[], (5.0, 100.0)));
        // No toast live: exactly the body test of before.
        for pos in [(10.0, 40.0), (809.9, 539.9), (810.0, 300.0), (400.0, 540.0)] {
            assert_eq!(terminal_hit(body, &[], pos), body.contains(pos), "{pos:?}");
        }
        assert!(over_any(&[toast], (600.0, 450.0)));
        assert!(!over_any(&[], (600.0, 450.0)));
    }

    #[test]
    fn a_message_is_routed_by_the_d6_table_and_only_a_background_focused_one_earns_a_toast() {
        let m = || vec![msg("T", "B")];
        let (i, c, h) = heard(0, m(), true, true, true);
        assert!(i.is_empty() && c.is_empty());
        assert_eq!(h, Heard::default());
        let (i, c, h) = heard(0, m(), true, false, true);
        assert_eq!((i.unread(), c.len()), (1, 1));
        assert_eq!(
            (c[0].tab, c[0].title.as_str(), c[0].body.as_str()),
            (7, "T", "B")
        );
        assert!(h.recorded && !h.attention);
        let (i, c, h) = heard(0, m(), false, true, true);
        assert!(i.is_empty() && c.is_empty());
        assert!(!h.recorded && h.attention);
        let (i, c, h) = heard(0, m(), false, false, true);
        assert_eq!((i.unread(), c.len()), (1, 0));
        assert!(h.recorded && h.attention);
    }

    #[test]
    fn with_the_setting_off_messages_change_nothing_and_bells_still_work() {
        for (focused, active) in [(true, true), (true, false), (false, true), (false, false)] {
            let (i, c, h) = heard(0, vec![msg("T", "B"), msg("", "x")], focused, active, false);
            assert!(i.is_empty() && c.is_empty(), "{focused} {active}");
            assert_eq!(h, Heard::default());
        }
        // A bell next to messages is the same with the setting on or off.
        let off = heard(1, vec![msg("T", "B")], false, false, false);
        let on_bell_only = heard(1, vec![], false, false, true);
        assert_eq!(off.2, on_bell_only.2);
        assert_eq!(off.0.len(), on_bell_only.0.len());
    }

    #[test]
    fn several_messages_and_a_bell_in_one_update_are_all_recorded() {
        let (i, c, h) = heard(
            3,
            vec![msg("a", "1"), msg("a", "1"), msg("", "2")],
            true,
            false,
            true,
        );
        // A bell row, one coalesced message row (x2) and a title-less one.
        assert_eq!(i.len(), 3);
        assert_eq!(
            c.len(),
            3,
            "a candidate per message; the toast slots decide"
        );
        assert!(h.recorded);
    }

    #[test]
    fn the_inbox_list_opens_on_the_button_and_closes_on_each_way_out() {
        use lune_ui::ui::Dismissal;
        let out = |dismissed, clicked, clear_all| shell::InboxOut {
            rect: Rect::new(0.0, 0.0, 360.0, 100.0),
            dismissed,
            clicked,
            clear_all,
        };
        // The button toggles.
        assert!(inbox_open_after(false, true, None));
        assert!(!inbox_open_after(true, true, Some(&out(None, None, false))));
        // Nothing asked: it stays as it is.
        assert!(inbox_open_after(true, false, Some(&out(None, None, false))));
        assert!(!inbox_open_after(false, false, None));
        // Escape, an outside press, a focus loss, a row press, Clear all.
        for dismissal in [
            Dismissal::Escape,
            Dismissal::OutsidePress,
            Dismissal::FocusLoss,
        ] {
            assert!(!inbox_open_after(
                true,
                false,
                Some(&out(Some(dismissal), None, false))
            ));
        }
        assert!(!inbox_open_after(
            true,
            false,
            Some(&out(None, Some(0), false))
        ));
        assert!(!inbox_open_after(true, false, Some(&out(None, None, true))));
        // An outside press on the button itself, in the one frame: it stays closed (the button
        // toggled it shut, the dismissal agrees).
        assert!(!inbox_open_after(
            true,
            true,
            Some(&out(Some(Dismissal::OutsidePress), None, false))
        ));
    }

    #[test]
    fn settle_keeps_the_inbox_true_after_every_way_the_tabs_change() {
        let mut tabs: TabSet<()> = TabSet::new();
        let a = tabs.push(());
        let b = tabs.push(());
        let c = tabs.push(());
        tabs.activate(a);
        let mut inbox = Inbox::new();
        let now = Duration::from_secs(1);
        for t in [a, b, c] {
            inbox.bell(t, 1, now);
        }
        // Focused: the active tab's row is read, the others stay.
        assert!(settle_inbox(&mut inbox, &tabs, true));
        assert_eq!(
            (
                inbox.tab_unread(a),
                inbox.tab_unread(b),
                inbox.tab_unread(c)
            ),
            (0, 1, 1)
        );
        assert!(
            !settle_inbox(&mut inbox, &tabs, true),
            "nothing more to change"
        );
        // Each way of switching: the new active tab reads at the next settle.
        tabs.activate(b);
        assert!(settle_inbox(&mut inbox, &tabs, true));
        assert_eq!(inbox.tab_unread(b), 0);
        tabs.activate_step(1);
        settle_inbox(&mut inbox, &tabs, true);
        assert_eq!(tabs.active(), Some(c));
        assert_eq!(inbox.tab_unread(c), 0);
        assert_eq!(inbox.unread(), 0);
        // Unfocused: a bell for the active tab stays unread until focus returns.
        inbox.bell(c, 1, now);
        assert!(!settle_inbox(&mut inbox, &tabs, false));
        assert_eq!(inbox.tab_unread(c), 1);
        assert!(settle_inbox(&mut inbox, &tabs, true));
        assert_eq!(inbox.tab_unread(c), 0);
        // A closed tab's rows go.
        inbox.bell(a, 1, now);
        tabs.close(a);
        assert!(settle_inbox(&mut inbox, &tabs, true));
        assert!(inbox.entries().all(|n| n.tab != a));
    }

    #[test]
    fn the_bell_asks_for_attention_only_while_unfocused_and_at_most_every_2_seconds() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut b = BellLimiter::default();
        // Focused: nothing, and the limiter is not used up.
        assert!(!b.due(t0, true));
        assert!(b.due(t0, false));
        assert!(!b.due(t0 + ms(1999), false));
        assert!(!b.due(t0 + ms(1500), true));
        assert!(b.due(t0 + ms(2000), false));
        assert!(!b.due(t0 + ms(3999), false));
        assert!(b.due(t0 + ms(4000), false));
    }

    /// A user's tab that shows a failed start, closed through `ctl`, holds back no save of the
    /// workspace any more (ledger 12).
    #[test]
    fn a_failed_tab_closed_through_ctl_leaves_the_save_free() {
        let tab = || Tab::empty(palettes::theme_of(&Settings::default().palette));
        let mut tabs: TabSet<Tab> = TabSet::new();
        let mut broken = tab();
        broken.failure = Some(SpawnFailure {
            kind: std::io::ErrorKind::NotFound,
            program: "zsh".to_owned(),
        });
        let failed = tabs.push(broken);
        tabs.push(tab());
        let mut guard = SaveGuard::new();
        guard.spawn_failed(failed);
        assert!(!guard.may_write());

        let ctx = Ctx {
            control_on: true,
            window: true,
            version: "0",
            instance: "instance",
            now: Instant::now(),
        };
        let close = crate::ctl::Request::TabClose {
            id: failed,
            any_origin: true,
        };
        let Outcome::Answer(_, effects) = control::handle(&mut tabs, close, false, &ctx) else {
            panic!("a close spawns nothing");
        };
        assert_eq!(effects, [ControlEffect::Close(vec![failed])]);
        assert!(take_tab(&mut tabs, &mut guard, failed).is_some());
        assert!(guard.may_write());
        assert!(take_tab(&mut tabs, &mut guard, failed).is_none());
    }

    /// A `tab new` without `--focus` adds a tab that is not shown and whose program, asking for
    /// focus reports, hears it has no focus, whatever a new session starts as; with `--focus` it
    /// is the shown, focused one.
    #[test]
    fn a_control_tab_behind_the_active_one_is_hidden_and_unfocused() {
        use crate::session::Geometry;
        use crate::session::fake_pty::{FakePty, Gate, Script, written};

        let tab = || Tab::empty(palettes::theme_of(&Settings::default().palette));
        for (focus, report) in [(false, b"\x1b[O"), (true, b"\x1b[I")] {
            let mut tabs: TabSet<Tab> = TabSet::new();
            tabs.push(tab());
            // The tab as `new_tab` makes it in a focused window.
            let (pty, child, output) = FakePty::scripted(Gate::Open);
            let config = SessionConfig {
                geometry: Geometry {
                    cols: 80,
                    rows: 24,
                    cell_px: (10.0, 20.0),
                    pixel_size: (800, 480),
                },
                scrollback: 100,
                xtversion: "Luneterm(0)".to_owned(),
                clipboard_write: false,
                windows_pty: None,
                palette: HostPalette::from_theme(&tab().theme),
                focused: true,
            };
            let mut new = tab();
            new.session = Some(Session::start(pty, config, Box::new(|| {})).expect("a session"));
            new.focused = true;
            let spec = OpenSpec {
                cwd: PathBuf::from("/"),
                group: None,
                title: None,
                focus,
                argv: Vec::new(),
            };
            let id = tabs.next_id();
            place_control_tab(&mut tabs, new, &spec, false);
            let added = tabs.get(id).expect("added");
            assert_eq!(added.focused, focus);
            let session = added.session.as_ref().expect("running");
            assert_eq!(session.is_visible(), focus);

            // The program turns focus reports on and is told where it stands.
            output
                .send(Script::Data(b"\x1b[?1004h".to_vec()))
                .expect("the child writes");
            let deadline = Instant::now() + Duration::from_secs(10);
            while !written(&child).ends_with(report) {
                assert!(
                    Instant::now() < deadline,
                    "focus {focus}: the child heard {:?}",
                    written(&child)
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn a_save_is_told_each_tabs_group_and_whether_it_runs_a_program() {
        let mut tabs: TabSet<Tab> = TabSet::new();
        let tab = |origin, program| {
            let mut t = Tab::empty(palettes::theme_of(&Settings::default().palette));
            t.origin = origin;
            t.program = program;
            t
        };
        let user = tabs.push(tab(Origin::User, false));
        let shell = tabs.push(tab(Origin::Control, false));
        tabs.push(tab(Origin::Control, true));
        let g = tabs.set_group(user, "work");
        tabs.set_group(shell, "work");
        tabs.recolor_group(g, GroupColor::Pink);
        tabs.set_collapsed(g, true);

        let infos = tab_infos(&tabs);
        assert_eq!(
            infos.iter().map(|i| i.program).collect::<Vec<_>>(),
            [false, false, true],
            "a control tab running a shell is a tab like any other"
        );
        let work = Group {
            name: "work".into(),
            color: GroupColor::Pink,
            collapsed: true,
        };
        assert_eq!(
            infos.into_iter().map(|i| i.group).collect::<Vec<_>>(),
            [Some(work.clone()), Some(work), None]
        );
    }

    #[test]
    fn input_inside_the_control_hold_is_dropped_and_from_its_end_delivered() {
        let t0 = Instant::now();
        let mut tab = Tab::empty(TermTheme::lunegit_one_dark());
        // No hold: through, and noted.
        assert!(admit_input(None, Some(&mut tab), t0));
        assert_eq!(tab.last_input, Some(t0));
        // A control focus at t0 holds until t0 + 400 ms, for every tab.
        let hold = Some(t0 + INPUT_HOLD);
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut other = Tab::empty(TermTheme::lunegit_one_dark());
        for at in [0, 1, 200, 399] {
            assert!(!admit_input(hold, Some(&mut tab), ms(at)), "{at} ms");
            assert!(!admit_input(hold, Some(&mut other), ms(at)), "{at} ms");
        }
        // Dropped input is no input: the idle time still runs from t0.
        assert_eq!(tab.last_input, Some(t0));
        assert_eq!(other.last_input, None);
        for at in [400, 401, 5000] {
            assert!(admit_input(hold, Some(&mut tab), ms(at)), "{at} ms");
            assert_eq!(tab.last_input, Some(ms(at)));
        }
        assert!(admit_input(hold, None, ms(400)));
    }

    #[test]
    fn the_cursor_follows_the_engines_and_stays_on_the_last_column() {
        let engine = ViewportCursor {
            x: 80,
            y: 3,
            visible: true,
            style: CursorStyle::Bar,
            blink: true,
        };
        let c = cursor_of(&engine, 80);
        assert_eq!((c.row, c.col), (3, 79));
        assert_eq!(c.shape, CursorShape::Bar);
        assert!(c.blink && c.visible);
        let c = cursor_of(&ViewportCursor { x: 5, ..engine }, 80);
        assert_eq!(c.col, 5);
        // An empty grid does not underflow.
        assert_eq!(cursor_of(&engine, 0).col, 0);
        let hidden = ViewportCursor {
            visible: false,
            style: CursorStyle::Underline,
            ..engine
        };
        let c = cursor_of(&hidden, 80);
        assert!(!c.visible);
        assert_eq!(c.shape, CursorShape::Underline);
    }

    #[test]
    fn the_session_palette_replaces_the_colours_and_keeps_the_alpha() {
        let base = TermTheme::lunegit_one_dark();
        let mut palette = HostPalette::from_theme(&base);
        assert_eq!(theme_with_palette(&base, &palette), base);
        palette.ansi[1] = [1, 2, 3];
        palette.foreground = [4, 5, 6];
        palette.background = [7, 8, 9];
        palette.cursor = [10, 11, 12];
        let t = theme_with_palette(&base, &palette);
        assert_eq!(t.palette[1], [1, 2, 3, base.palette[1][3]]);
        assert_eq!(t.foreground, [4, 5, 6, base.foreground[3]]);
        assert_eq!(t.background, [7, 8, 9, base.background[3]]);
        assert_eq!(t.cursor, [10, 11, 12, base.cursor[3]]);
        assert_eq!(t.palette[2], base.palette[2]);
    }

    #[test]
    fn the_failure_grid_shows_the_lines_from_the_top_left() {
        let failure = SpawnFailure {
            kind: std::io::ErrorKind::NotFound,
            program: "pwsh.exe".into(),
        };
        let g = failure_grid(40, 5, &failure);
        let row = |y: usize| -> String {
            (0..40)
                .map(|x| {
                    g.get(y, x)
                        .map_or(' ', |c| c.text().chars().next().unwrap_or(' '))
                })
                .collect::<String>()
                .trim_end()
                .to_owned()
        };
        assert_eq!(row(0), "Failed to start terminal");
        assert_eq!(row(1), "NotFound: pwsh.exe");
        assert_eq!(row(2), "");
        // A grid too small for the text cuts it instead of failing.
        let tiny = failure_grid(4, 1, &failure);
        assert_eq!(tiny.cols(), 4);
    }

    /// F2, review r10: an overlay opened during a press (a right press, Cmd+W) must not leave the
    /// press held. The class is every hold a press sets.
    #[test]
    fn a_release_under_an_overlay_ends_what_that_button_holds() {
        let all = Holds {
            selecting: true,
            captured: true,
            thumb: true,
            link: true,
        };
        // The primary button: selection, thumb and link press end; the program's press stays
        // (it belongs to its own button, which is not this one).
        let (h, e) = release_under_overlay(all, true, false);
        assert_eq!(
            h,
            Holds {
                captured: true,
                ..Holds::default()
            }
        );
        assert_eq!(
            e,
            Ended {
                end_selection: true,
                release_to_program: false
            }
        );
        // The program's button: it sees the release; the selection is left to its own button.
        let (h, e) = release_under_overlay(all, false, true);
        assert!(!h.captured && h.selecting && h.thumb && h.link);
        assert_eq!(
            e,
            Ended {
                end_selection: false,
                release_to_program: true
            }
        );
        // The primary button is also the program's: everything ends and the program is told.
        let (h, e) = release_under_overlay(all, true, true);
        assert!(!h.any());
        assert!(e.end_selection && e.release_to_program);
    }

    #[test]
    fn a_release_that_belongs_to_the_overlay_does_nothing() {
        // Nothing held: nothing to end, whichever button.
        for (left, program) in [(true, false), (false, false), (true, true)] {
            let (h, e) = release_under_overlay(Holds::default(), left, program);
            assert_eq!(h, Holds::default());
            assert_eq!(e, Ended::default());
        }
        // A press of the program's that is down, released on another button: untouched.
        let held = Holds {
            captured: true,
            ..Holds::default()
        };
        let (h, e) = release_under_overlay(held, false, false);
        assert_eq!(h, held);
        assert_eq!(e, Ended::default());
        assert!(held.any() && !Holds::default().any());
    }

    // ------------------------------------------------------------------- groups, by hand

    /// A set from a picture: one char per tab, `.` for no group, a letter for the group of that
    /// name. The first tab is active.
    fn tab_set(picture: &str) -> (TabSet<()>, Vec<TabId>) {
        let mut s = TabSet::new();
        let ids: Vec<TabId> = picture.chars().map(|_| s.push(())).collect();
        for (id, c) in ids.iter().zip(picture.chars()) {
            if c != '.' {
                s.set_group(*id, &c.to_string());
            }
        }
        s.activate(ids[0]);
        (s, ids)
    }

    fn picture(s: &TabSet<()>) -> String {
        s.ids()
            .into_iter()
            .map(|id| match s.group_of(id).and_then(|g| s.group(g)) {
                Some(group) => group.name.clone(),
                None => ".".to_owned(),
            })
            .collect()
    }

    fn group(s: &TabSet<()>, name: &str) -> GroupId {
        s.group_named(name).expect("a group of that name")
    }

    /// D22: the key, `+` and the app menu ask from the active tab; the tab menu's Duplicate Tab
    /// from the menu's tab, which it activates first.
    #[test]
    fn a_new_tab_asked_from_a_grouped_tab_joins_its_group_after_the_last_member() {
        let (mut s, ids) = tab_set(".aa.b");
        let new = place_new_tab(&mut s, (), &NewTabPlace::From(Some(ids[1])));
        assert_eq!(picture(&s), ".aaa.b");
        assert_eq!(s.index_of(new), Some(3));
        assert_eq!(s.active(), Some(new));
        // From a tab in no group, and from a tab that is gone: the end, in no group.
        for from in [Some(ids[0]), Some(999), None] {
            let (mut s, _) = tab_set(".aa.b");
            let new = place_new_tab(&mut s, (), &NewTabPlace::From(from));
            assert_eq!(picture(&s), ".aa.b.", "{from:?}");
            assert_eq!(s.active(), Some(new));
        }
    }

    /// A new tab asked for into a collapsed group expands it, so the pane shows the tab; other
    /// groups stay as they were.
    #[test]
    fn a_new_tab_joining_a_collapsed_group_expands_it() {
        for place_in in [true, false] {
            let (mut s, ids) = tab_set(".aa.b");
            let (a, b) = (group(&s, "a"), group(&s, "b"));
            s.set_collapsed(a, true);
            s.set_collapsed(b, true);
            let place = if place_in {
                NewTabPlace::InGroup(a)
            } else {
                NewTabPlace::From(Some(ids[1]))
            };
            let new = place_new_tab(&mut s, (), &place);
            assert_eq!(s.group_of(new), Some(a));
            assert!(s.group(a).is_some_and(|g| !g.collapsed), "{place_in}");
            assert!(s.group(b).is_some_and(|g| g.collapsed), "{place_in}");
        }
        // A tab for no group expands nothing.
        let (mut s, _) = tab_set(".aa");
        let a = group(&s, "a");
        s.set_collapsed(a, true);
        place_new_tab(&mut s, (), &NewTabPlace::From(None));
        assert!(s.group(a).is_some_and(|g| g.collapsed));
    }

    /// A pick in the pane caption's picker lands where the caption's own button puts a tab (the end,
    /// in no group); the strip's and the shortcut's pickers keep "after the active tab".
    #[test]
    fn the_caption_pickers_pick_goes_where_the_caption_button_puts_a_tab() {
        for at_end in [true, false] {
            let (mut s, ids) = tab_set(".aa.");
            s.activate(ids[1]);
            let place = picker_pick_place(at_end, s.active());
            let new = place_new_tab(&mut s, (), &place);
            if at_end {
                assert_eq!(picture(&s), ".aa..");
                assert_eq!(s.group_of(new), None);
            } else {
                assert_eq!(picture(&s), ".aaa.");
                assert_eq!(s.group_of(new), Some(group(&s, "a")));
            }
        }
        // Only a picker opened so is marked so.
        let (s, _) = tab_set(".a");
        let profiles = Profiles::default();
        let place = MenuPlace::At((0.0, 0.0));
        let menu = picker_menu(&s, &profiles, true, place, None, false).expect("menu");
        assert!(!menu.at_end);
        let caption = picker_menu(&s, &profiles, true, place, None, true).expect("menu");
        assert!(caption.at_end);
    }

    /// F13: a pick in the pane caption's picker (the arrow and the right-click) runs as an app
    /// menu row, through `run_menu_action`, which leaves the settings page and saves a name
    /// still being typed before the tab opens; the place of the caption's button goes with it. A
    /// card's picker runs the group's entry, whose own arm leaves the page.
    #[test]
    fn every_pick_of_a_tab_from_a_picker_runs_where_the_settings_page_is_left() {
        let (s, _) = tab_set(".ab");
        let a = group(&s, "a");
        let (profiles, ..) = two_for_the_picker();
        let place = MenuPlace::At((0.0, 0.0));
        let caption = picker_menu(&s, &profiles, true, place, None, true).expect("caption");
        let strip = picker_menu(&s, &profiles, false, place, None, false).expect("strip");
        let card = picker_menu(&s, &profiles, true, place, Some(a), false).expect("card");
        for n in 1..=3 {
            let action = MenuAction::NewTabIn(n);
            assert!(menu_action_leaves_page(action), "{action:?}");
            assert_eq!(
                menu_pick(&caption, action),
                MenuPick::App {
                    action,
                    at_end: true
                },
                "the caption's picker"
            );
            assert_eq!(
                menu_pick(&strip, action),
                MenuPick::App {
                    action,
                    at_end: false
                },
                "the strip's picker"
            );
            assert_eq!(
                menu_pick(&card, action),
                MenuPick::Group(GroupOp::NewTabIn(a, n)),
                "a card's picker"
            );
        }
        // The plain New Tab row leaves the page too; the rows that open a page or the dialog,
        // or only show or hide the pane, keep it.
        assert!(menu_action_leaves_page(MenuAction::NewTab));
        for keeps in [
            MenuAction::NewProfile,
            MenuAction::ManageProfiles,
            MenuAction::Settings,
            MenuAction::About,
            MenuAction::ShowSidePane,
            MenuAction::HideSidePane,
        ] {
            assert!(!menu_action_leaves_page(keeps), "{keeps:?}");
            assert_eq!(
                menu_pick(&caption, keeps),
                MenuPick::App {
                    action: keeps,
                    at_end: true
                }
            );
        }
    }

    /// The pane's header menu is the group's: its rows follow the collapsed state, its entries
    /// act on that group, and a group that is gone opens none.
    #[test]
    fn a_header_menu_is_about_its_group() {
        let (mut s, _) = tab_set(".aab");
        let a = group(&s, "a");
        for collapsed in [false, true] {
            s.set_collapsed(a, collapsed);
            let menu = group_menu(&s, a, (7.0, 9.0)).expect("a menu");
            assert_eq!(menu.kind, MenuKind::Group { collapsed });
            assert_eq!((menu.tab, menu.groups.own), (None, Some(a)));
            assert!(matches!(menu.place, MenuPlace::At((7.0, 9.0))));
            assert!(!menu_is_moot(&s, &menu));
        }
        assert!(group_menu(&s, GroupId::NONE, (0.0, 0.0)).is_none());
    }

    #[test]
    fn a_new_tab_in_a_group_goes_to_its_end_and_to_the_end_when_it_is_gone() {
        let (mut s, _) = tab_set(".aa.b");
        let a = group(&s, "a");
        let new = place_new_tab(&mut s, (), &NewTabPlace::InGroup(a));
        assert_eq!(picture(&s), ".aaa.b");
        assert_eq!(s.active(), Some(new));
        let new = place_new_tab(&mut s, (), &NewTabPlace::InGroup(GroupId::NONE));
        assert_eq!(picture(&s), ".aaa.b.");
        assert_eq!(s.active(), Some(new));
    }

    #[test]
    fn a_new_tab_group_is_a_new_tab_at_the_end_with_the_picked_colour() {
        let (mut s, _) = tab_set(".a");
        let place = NewTabPlace::NewGroup {
            name: "infra".to_owned(),
            color: GroupColor::Cyan,
        };
        let new = place_new_tab(&mut s, (), &place);
        assert_eq!(s.ids().last(), Some(&new));
        assert_eq!(s.active(), Some(new));
        let g = s.group_of(new).expect("grouped");
        let made = s.group(g).expect("group");
        assert_eq!(
            (made.name.as_str(), made.color),
            ("infra", GroupColor::Cyan)
        );
        // The name was taken meanwhile: it joins, and the group keeps its colour.
        let before = s.group(group(&s, "a")).expect("a").color;
        let taken = NewTabPlace::NewGroup {
            name: "a".to_owned(),
            color: GroupColor::Orange,
        };
        let joined = place_new_tab(&mut s, (), &taken);
        assert_eq!(s.group_of(joined), Some(group(&s, "a")));
        assert_eq!(s.group(group(&s, "a")).expect("a").color, before);
    }

    fn editor(state: Option<ModalState>) -> (GroupTarget, String, GroupColor) {
        match state {
            Some(ModalState::GroupEditor {
                target,
                text,
                color,
                frames: 0,
            }) => (target, text, color),
            other => panic!("no editor: {other:?}"),
        }
    }

    #[test]
    fn the_editor_opens_prefilled_with_the_first_free_number_and_the_next_colour() {
        let strings = crate::strings::english();
        let (mut s, ids) = tab_set("..");
        for target in [GroupTarget::NewTab, GroupTarget::Tab(ids[1])] {
            let (t, text, color) = editor(open_group_editor_state(&s, target, &strings));
            assert_eq!((t, text.as_str()), (target, "Group 1"));
            assert_eq!(color, GroupColor::Grey);
        }
        s.set_group(ids[0], "Group 1");
        let (_, text, color) = editor(open_group_editor_state(&s, GroupTarget::NewTab, &strings));
        assert_eq!((text.as_str(), color), ("Group 2", GroupColor::Blue));
        // An open group's editor shows its own name and colour.
        let g = group(&s, "Group 1");
        s.recolor_group(g, GroupColor::Pink);
        let (_, text, color) = editor(open_group_editor_state(&s, GroupTarget::Edit(g), &strings));
        assert_eq!((text.as_str(), color), ("Group 1", GroupColor::Pink));
        // Its own name is usable there, and taken everywhere else.
        assert_eq!(
            editor_name_problem(&s, GroupTarget::Edit(g), "Group 1"),
            None
        );
        for other in [GroupTarget::NewTab, GroupTarget::Tab(ids[0])] {
            assert_eq!(
                editor_name_problem(&s, other, "Group 1"),
                Some(groups::NameProblem::Taken)
            );
        }
        assert!(open_group_editor_state(&s, GroupTarget::Tab(999), &strings).is_none());
        assert!(open_group_editor_state(&s, GroupTarget::Edit(GroupId::NONE), &strings).is_none());
    }

    #[test]
    fn a_picked_colour_is_the_groups_at_once_and_only_a_change_counts() {
        let (mut s, _) = tab_set("a");
        let g = group(&s, "a");
        assert!(!live_recolor(&mut s, g, GroupColor::Grey), "no change");
        assert!(live_recolor(&mut s, g, GroupColor::Red));
        assert_eq!(s.group(g).expect("a").color, GroupColor::Red);
        assert!(!live_recolor(&mut s, g, GroupColor::Red));
        assert!(!live_recolor(&mut s, GroupId::NONE, GroupColor::Blue));
    }

    fn close_state(state: Option<ModalState>) -> (Vec<TabId>, String) {
        match state {
            Some(ModalState::CloseGroup { ids, message, .. }) => (ids, message),
            other => panic!("no question: {other:?}"),
        }
    }

    #[test]
    fn closing_a_group_asks_about_all_its_tabs_whatever_they_run() {
        let strings = crate::strings::english();
        let (s, ids) = tab_set(".aaa.");
        let (asked, message) = close_state(close_group_state(&s, group(&s, "a"), &strings));
        assert_eq!(asked, ids[1..4]);
        assert!(
            message.contains("\u{201c}a\u{201d} and its 3 tabs"),
            "{message}"
        );
        assert!(close_group_state(&s, GroupId::NONE, &strings).is_none());
        // One tab: still asked.
        let (s, ids) = tab_set("b");
        let (asked, message) = close_state(close_group_state(&s, group(&s, "b"), &strings));
        assert_eq!(asked, ids);
        assert!(message.ends_with("and its tab?"), "{message}");
    }

    #[test]
    fn a_close_question_forgets_tabs_that_left_and_goes_with_the_last_one() {
        let strings = crate::strings::english();
        let (mut s, ids) = tab_set(".aaa");
        let g = group(&s, "a");
        let mut modal = close_group_state(&s, g, &strings).expect("asked");
        assert!(!modal_is_moot(&s, &mut modal, Some(&strings)));
        // One is regrouped, one closes, one joins: the question is about the one asked that is
        // still a member.
        s.ungroup(ids[1]);
        s.close(ids[2]);
        s.set_group(ids[0], "a");
        assert!(!modal_is_moot(&s, &mut modal, Some(&strings)));
        let (asked, message) = close_state(Some(modal));
        assert_eq!(asked, [ids[3]]);
        assert!(message.ends_with("and its tab?"), "{message}");
        let mut modal = ModalState::CloseGroup {
            group: g,
            ids: asked,
            message,
        };
        s.close(ids[3]);
        assert!(modal_is_moot(&s, &mut modal, Some(&strings)));
    }

    /// The submenu is part of its tab menu: about that menu's tab and the groups as it opened
    /// with them, standing where it was put, and gone with the menu and its tab.
    #[test]
    fn the_submenu_is_about_the_tab_menus_tab_and_groups() {
        let strings = crate::strings::english();
        let (mut s, ids) = tab_set(".ab");
        let (a, b) = (group(&s, "a"), group(&s, "b"));
        let mut menu = OpenMenu {
            kind: MenuKind::Tab { closable: true },
            place: MenuPlace::At((10.0, 20.0)),
            tab: Some(ids[1]),
            groups: menu_groups(&s, Some(a)),
            profiles: MenuProfiles::default(),
            sub: None,
            at_end: false,
        };
        assert!(menu.submenu(&strings, true).is_none());
        let panel = Rect::new(10.0, 20.0, 220.0, 219.0);
        let beside = menus::submenu_place(panel, Rect::new(16.0, 205.0, 208.0, 28.0), 6.0);
        menu.sub = Some(beside);
        let (model, place) = menu.submenu(&strings, true).expect("open");
        assert_eq!((model.kind, place), (MenuKind::AddToGroup, beside));
        // The other group, then a new one: the tab's own is left out.
        assert_eq!(model.action_at(0), Some(MenuAction::AddToGroup(b)));
        assert_eq!(model.action_at(2), Some(MenuAction::AddToNewGroup));
        // A program regroups while it is open (`b` is dropped): the rows and their target do not
        // move.
        s.set_group(ids[0], "c");
        s.ungroup(ids[2]);
        assert!(s.group(b).is_none());
        assert_eq!(menu.submenu(&strings, true), Some((model, beside)));
        assert_ne!(menu_groups(&s, Some(a)), menu.groups);
        assert_eq!(menu.tab, Some(ids[1]));
        assert!(!menu_is_moot(&s, &menu));
        s.close(ids[1]);
        assert!(menu_is_moot(&s, &menu));
    }

    #[test]
    fn dialogs_and_menus_about_gone_tabs_and_groups_close() {
        let strings = crate::strings::english();
        let (mut s, ids) = tab_set(".ab");
        let (a, b) = (group(&s, "a"), group(&s, "b"));
        let mut edit_a = open_group_editor_state(&s, GroupTarget::Edit(a), &strings).expect("a");
        let mut edit_b = open_group_editor_state(&s, GroupTarget::Edit(b), &strings).expect("b");
        let mut for_tab =
            open_group_editor_state(&s, GroupTarget::Tab(ids[0]), &strings).expect("tab");
        let mut for_new = open_group_editor_state(&s, GroupTarget::NewTab, &strings).expect("new");
        let menu = |kind, tab, own| OpenMenu {
            kind,
            place: MenuPlace::At((0.0, 0.0)),
            tab,
            groups: menu_groups(&s, own),
            profiles: MenuProfiles::default(),
            sub: None,
            at_end: false,
        };
        let tab_menu = menu(MenuKind::Tab { closable: true }, Some(ids[0]), None);
        let a_menu = menu(MenuKind::Group { collapsed: false }, None, Some(a));
        let b_menu = menu(MenuKind::Group { collapsed: false }, None, Some(b));
        let app_menu = menu(MenuKind::App { pane: false }, None, None);
        assert_eq!(a_menu.groups.open.len(), 2);
        // The only member of `a` is ungrouped, and the first tab closes.
        s.ungroup(ids[1]);
        s.close(ids[0]);
        for (modal, moot) in [
            (&mut edit_a, true),
            (&mut edit_b, false),
            (&mut for_tab, true),
            (&mut for_new, false),
        ] {
            assert_eq!(modal_is_moot(&s, modal, Some(&strings)), moot, "{modal:?}");
        }
        for (menu, moot) in [
            (&tab_menu, true),
            (&a_menu, true),
            (&b_menu, false),
            (&app_menu, false),
        ] {
            assert_eq!(menu_is_moot(&s, menu), moot, "{:?}", menu.kind);
        }
    }

    /// Work and play.
    fn two_for_the_picker() -> (Profiles, ProfileId, ProfileId) {
        let mut profiles = Profiles::default();
        let (work, play) = (
            ProfileId::parse("p7k2m").expect("id"),
            ProfileId::parse("q3vz8").expect("id"),
        );
        for (id, name) in [(&work, "Work"), (&play, "Play")] {
            profiles
                .create(
                    id.clone(),
                    name,
                    crate::profiles::ProfileColor::Teal,
                    crate::profiles::Share::default(),
                )
                .expect("a profile");
        }
        (profiles, work, play)
    }

    #[test]
    fn the_picker_lists_the_profiles_where_it_was_asked_for_and_a_gone_group_gets_none() {
        let strings = crate::strings::english();
        let (mut s, _) = tab_set(".ab");
        let a = group(&s, "a");
        let (profiles, ..) = two_for_the_picker();
        let place = MenuPlace::At((3.0, 4.0));
        let strip = picker_menu(&s, &profiles, false, place, None, false).expect("the strip's");
        assert_eq!(strip.kind, MenuKind::NewTabPicker { pane: false });
        assert_eq!((strip.place, strip.tab, strip.sub), (place, None, None));
        assert_eq!(strip.groups.own, None);
        assert_eq!(strip.profiles, MenuProfiles::of(&profiles));
        let card = picker_menu(&s, &profiles, true, place, Some(a), false).expect("the card's");
        assert_eq!(card.kind, MenuKind::NewTabPicker { pane: true });
        assert_eq!(card.groups.own, Some(a));
        let rows = MenuModel::for_menu(card.kind, &card.groups, &card.profiles, &strings, false);
        assert_eq!(
            rows.entries.len(),
            6,
            "section, 3 places, separator, manage"
        );
        // A pick of a place goes to the card's group, its other rows run as the app menu's.
        let pick = MenuAction::NewTabIn(3);
        assert_eq!(
            card.groups.own.and_then(|g| menus::group_op(pick, g)),
            Some(GroupOp::NewTabIn(a, 3))
        );
        assert!(!menu_is_moot(&s, &card) && !menu_is_moot(&s, &strip));
        s.ungroup(
            *s.ids()
                .iter()
                .find(|id| s.group_of(**id) == Some(a))
                .expect("a's tab"),
        );
        assert!(menu_is_moot(&s, &card), "the group is gone");
        assert!(!menu_is_moot(&s, &strip));
        assert!(picker_menu(&s, &profiles, true, place, Some(a), false).is_none());
    }

    #[test]
    fn the_arrow_is_there_with_a_profile_and_lit_for_its_own_picker() {
        let (s, _) = tab_set(".ab");
        let a = group(&s, "a");
        let (profiles, ..) = two_for_the_picker();
        let place = MenuPlace::At((0.0, 0.0));
        let picker =
            |pane, group| picker_menu(&s, &profiles, pane, place, group, false).expect("menu");
        assert_eq!(new_tab_arrow(None, &Profiles::default(), false), None);
        // The caption's right-click opens a picker with no profile: still no arrow.
        let bare = picker_menu(&s, &Profiles::default(), true, place, None, true).expect("menu");
        assert_eq!(new_tab_arrow(Some(&bare), &Profiles::default(), true), None);
        assert_eq!(new_tab_arrow(None, &profiles, false), Some(false));
        for pane_view in [false, true] {
            let own = picker(pane_view, None);
            assert_eq!(
                new_tab_arrow(Some(&own), &profiles, pane_view),
                Some(true),
                "{pane_view}"
            );
            // The other view's button, and a card's picker, are not this arrow's.
            assert_eq!(
                new_tab_arrow(Some(&own), &profiles, !pane_view),
                Some(false)
            );
            let card = picker(pane_view, Some(a));
            assert_eq!(
                new_tab_arrow(Some(&card), &profiles, pane_view),
                Some(false)
            );
        }
        let app_menu = OpenMenu {
            kind: MenuKind::App { pane: false },
            ..picker(false, None)
        };
        assert_eq!(
            new_tab_arrow(Some(&app_menu), &profiles, false),
            Some(false)
        );
    }

    #[test]
    fn a_position_names_its_profile_and_the_menus_that_show_them_go_stale() {
        let (mut profiles, work, play) = two_for_the_picker();
        assert_eq!(profile_at_position(&profiles, 1), Some(None));
        assert_eq!(profile_at_position(&profiles, 2), Some(Some(work.clone())));
        assert_eq!(profile_at_position(&profiles, 3), Some(Some(play)));
        assert_eq!(profile_at_position(&profiles, 4), None);
        assert_eq!(profile_at_position(&profiles, 0), None);
        assert!(profiles.mark_deleting(&work));
        assert_eq!(profile_at_position(&profiles, 2), None);
        assert!(lists_profiles(MenuKind::App { pane: true }));
        assert!(lists_profiles(MenuKind::NewTabPicker { pane: false }));
        assert!(!lists_profiles(MenuKind::Terminal { selection: false }));
        assert!(!lists_profiles(MenuKind::Group { collapsed: true }));
    }

    /// Step 11, 11.4: every ask of the Profiles page against a scratch config directory and a
    /// scratch "real home". Nothing of the true home or config directory is read or written, and
    /// no assertion prints a file's contents.
    mod profiles_page {
        use std::cell::{Cell, RefCell};
        use std::fs;

        use super::*;
        use crate::profiles::{ProfileColor, Share, ShareRow};

        struct Scratch(PathBuf);

        impl Scratch {
            fn new(tag: &str) -> Scratch {
                let dir = std::env::temp_dir()
                    .join(format!("luneterm-page-{}-{tag}", std::process::id()));
                assert!(!dir.exists(), "{} already exists", dir.display());
                fs::create_dir_all(&dir).expect("scratch dir");
                Scratch(dir.canonicalize().expect("canonical scratch"))
            }

            fn config(&self) -> PathBuf {
                self.0.join("cfg")
            }

            fn real(&self) -> RealPaths {
                let home = self.0.join("real");
                fs::create_dir_all(&home).expect("real home");
                RealPaths::detect(&self.config(), Some(home), None, None).expect("real paths")
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        /// The model and the sinks an ask is applied to.
        struct World {
            profiles: Profiles,
            outcomes: HashMap<ProfileId, Outcomes>,
            config: PathBuf,
            real: Option<RealPaths>,
            saves: Cell<usize>,
            saved: RefCell<Option<Profiles>>,
            opened: RefCell<Vec<PathBuf>>,
            opens: Cell<bool>,
        }

        impl World {
            fn new(s: &Scratch) -> World {
                World {
                    profiles: listed(&[("p7k2m", "Work"), ("q8r3n", "Play")]),
                    outcomes: HashMap::new(),
                    config: s.config(),
                    real: Some(s.real()),
                    saves: Cell::new(0),
                    saved: RefCell::new(None),
                    opened: RefCell::new(Vec::new()),
                    opens: Cell::new(true),
                }
            }

            fn apply(&mut self, ask: &ProfileAsk) -> AfterAsk {
                let (saves, saved, opened, opens) =
                    (&self.saves, &self.saved, &self.opened, &self.opens);
                apply_profile_ask(
                    ask,
                    ProfileApply {
                        profiles: &mut self.profiles,
                        outcomes: &mut self.outcomes,
                        config_dir: Some(&self.config),
                        real: self.real.as_ref(),
                        os: Os::HOST,
                        save: &|p| {
                            saves.set(saves.get() + 1);
                            *saved.borrow_mut() = Some(p.clone());
                        },
                        open: &|dir| {
                            opened.borrow_mut().push(dir.to_path_buf());
                            if opens.get() {
                                Ok(())
                            } else {
                                Err(OpenError::Failed(std::io::ErrorKind::NotFound))
                            }
                        },
                    },
                )
            }

            fn saved(&self) -> Profiles {
                self.saved.borrow().clone().expect("saved")
            }

            fn home(&self, id: &ProfileId) -> PathBuf {
                profiles::home_dir(&self.config, id)
            }
        }

        fn work() -> ProfileId {
            ProfileId::parse("p7k2m").expect("id")
        }

        #[test]
        fn select_and_new_change_nothing_and_say_what_the_app_does() {
            let s = Scratch::new("select");
            let mut w = World::new(&s);
            let choice = Choice::Profile(work());
            assert_eq!(
                w.apply(&ProfileAsk::Select(choice.clone())),
                AfterAsk::Select(choice)
            );
            assert_eq!(w.apply(&ProfileAsk::New), AfterAsk::NewDialog);
            assert_eq!(w.saves.get(), 0);
            assert!(!w.config.join("profiles").exists(), "nothing made on disk");
        }

        #[test]
        fn rename_and_recolour_save_the_list_and_a_refused_name_does_not() {
            let s = Scratch::new("rename");
            let mut w = World::new(&s);
            let id = work();
            assert_eq!(
                w.apply(&ProfileAsk::Rename(id.clone(), "Client".to_owned())),
                AfterAsk::Changed
            );
            assert_eq!(w.saved().get(&id).expect("listed").name, "Client");
            for bad in ["", "play", "Default", "a\u{202E}b"] {
                assert_eq!(
                    w.apply(&ProfileAsk::Rename(id.clone(), bad.to_owned())),
                    AfterAsk::Nothing,
                    "{bad:?}"
                );
            }
            assert_eq!(w.saves.get(), 1);
            assert_eq!(
                w.apply(&ProfileAsk::Recolour(id.clone(), ProfileColor::Purple)),
                AfterAsk::Changed
            );
            assert_eq!(
                w.saved().get(&id).expect("listed").color,
                ProfileColor::Purple
            );
            assert_eq!(w.saves.get(), 2);
        }

        #[test]
        fn a_sharing_toggle_saves_prepares_and_reconciles_at_once() {
            let s = Scratch::new("share");
            let mut w = World::new(&s);
            let id = work();
            let off = Share::default();
            assert!(w.profiles.set_share(&id, off));
            assert_eq!(
                w.apply(&ProfileAsk::SetShare(id.clone(), ShareRow::Git, true)),
                AfterAsk::Changed
            );
            assert!(w.saved().get(&id).expect("listed").share.git);
            let gitconfig = w.home(&id).join(".gitconfig");
            assert!(gitconfig.is_file(), "the block is written at once");
            let done = w.outcomes.get(&id).expect("outcomes kept");
            assert!(
                done.iter()
                    .any(|(t, o)| t.item == Item::Git && *o == FileOutcome::Written)
            );
            // Off again: the block, and the file it alone made, are gone.
            assert_eq!(
                w.apply(&ProfileAsk::SetShare(id.clone(), ShareRow::Git, false)),
                AfterAsk::Changed
            );
            assert!(!w.saved().get(&id).expect("listed").share.git);
            assert!(!gitconfig.exists());
            assert!(
                w.outcomes
                    .get(&id)
                    .expect("outcomes")
                    .iter()
                    .any(|(t, o)| t.item == Item::Git && *o == FileOutcome::Removed)
            );
            // The cloud flag is saved; it has no file.
            assert_eq!(
                w.apply(&ProfileAsk::SetShare(id.clone(), ShareRow::Cloud, true)),
                AfterAsk::Changed
            );
            assert!(w.saved().get(&id).expect("listed").share.cloud);
            assert_eq!(w.saves.get(), 3);
        }

        #[test]
        fn a_home_that_cannot_be_prepared_saves_the_toggle_and_says_nothing_was_written() {
            let s = Scratch::new("share-nohome");
            let mut w = World::new(&s);
            let id = work();
            fs::create_dir_all(&w.config).expect("config");
            fs::write(w.config.join("profiles"), b"x").expect("a file in the way");
            assert_eq!(
                w.apply(&ProfileAsk::SetShare(id.clone(), ShareRow::Git, true)),
                AfterAsk::Changed
            );
            assert!(w.saved().get(&id).expect("listed").share.git);
            let done = w.outcomes.get(&id).expect("outcomes");
            assert!(!done.is_empty());
            assert!(
                done.iter()
                    .all(|(_, o)| matches!(o, FileOutcome::Skipped(Why::Io(_))))
            );
        }

        #[test]
        fn use_for_new_tabs_marks_one_profile_or_default() {
            let s = Scratch::new("newtab");
            let mut w = World::new(&s);
            let id = work();
            assert_eq!(
                w.apply(&ProfileAsk::SetNewTab(Some(id.clone()))),
                AfterAsk::Changed
            );
            assert_eq!(w.saved().new_tab, Some(id.clone()));
            assert_eq!(w.apply(&ProfileAsk::SetNewTab(None)), AfterAsk::Changed);
            assert_eq!(w.saved().new_tab, None);
        }

        #[test]
        fn reveal_prepares_the_home_and_opens_it() {
            let s = Scratch::new("reveal");
            let mut w = World::new(&s);
            let id = work();
            assert_eq!(w.apply(&ProfileAsk::Reveal(id.clone())), AfterAsk::Nothing);
            assert_eq!(*w.opened.borrow(), [w.home(&id)]);
            assert!(w.home(&id).is_dir(), "prepared before it is shown");
            // The opener fails: said, not silent.
            w.opens.set(false);
            assert_eq!(
                w.apply(&ProfileAsk::Reveal(id.clone())),
                AfterAsk::RevealFailed
            );
            // A home that cannot be made is never opened.
            let s2 = Scratch::new("reveal-nohome");
            let mut w = World::new(&s2);
            fs::create_dir_all(&w.config).expect("config");
            fs::write(w.config.join("profiles"), b"x").expect("a file in the way");
            assert_eq!(w.apply(&ProfileAsk::Reveal(id)), AfterAsk::RevealFailed);
            assert!(w.opened.borrow().is_empty());
        }

        #[test]
        fn an_ask_for_an_unlisted_or_deleting_profile_does_nothing() {
            let s = Scratch::new("refused");
            let mut w = World::new(&s);
            let id = work();
            assert!(w.profiles.mark_deleting(&id));
            let unlisted = ProfileId::parse("zzzzz").expect("id");
            for id in [id, unlisted] {
                for ask in [
                    ProfileAsk::Rename(id.clone(), "Other".to_owned()),
                    ProfileAsk::Recolour(id.clone(), ProfileColor::Pink),
                    ProfileAsk::SetShare(id.clone(), ShareRow::Git, true),
                    ProfileAsk::SetNewTab(Some(id.clone())),
                    ProfileAsk::Reveal(id.clone()),
                    ProfileAsk::Delete(id.clone()),
                ] {
                    assert_eq!(w.apply(&ask), AfterAsk::Nothing, "{ask:?}");
                }
            }
            assert_eq!(w.saves.get(), 0);
            assert!(w.opened.borrow().is_empty());
            assert!(!w.config.join("profiles").exists());
        }

        /// 11.4 and 11.3a: "Delete Profile..." asks first; the worker's commit takes the row out
        /// and the selection moves to the row above; a refusal leaves it where it was.
        #[test]
        fn delete_asks_first_and_the_commit_moves_the_selection_up() {
            let s = Scratch::new("delete");
            let mut w = World::new(&s);
            let play = ProfileId::parse("q8r3n").expect("id");
            assert_eq!(
                w.apply(&ProfileAsk::Delete(play.clone())),
                AfterAsk::ConfirmDelete(play.clone())
            );
            assert_eq!(w.saves.get(), 0, "nothing changes before the answer");
            // The answer: the same step the app takes, then a fake worker's messages.
            let plan =
                delete::begin::<u32>(&mut w.profiles, &play, &[], &w.config, w.real.as_ref());
            assert!(matches!(plan, delete::Begin::Go { .. }), "{plan:?}");
            let strings = crate::strings::english();
            let mut selected = Choice::Profile(play.clone());
            // A refusal: the row stays, and so does the selection.
            let refused = delete::Message::Done {
                id: play.clone(),
                name: "Play".to_owned(),
                tabs_closed: false,
                done: delete::Done::NotDeleted(delete::NotDeleted::InUse),
            };
            move_selection_on_commit(&mut selected, &w.profiles, &refused);
            delete::on_message(&mut w.profiles, &refused, &strings, None);
            assert_eq!(selected, Choice::Profile(play.clone()));
            assert!(w.profiles.get(&play).is_some() && !w.profiles.is_deleting(&play));
            // The commit: the second row goes, the first profile is selected.
            let committed = delete::Message::Committed(play.clone());
            move_selection_on_commit(&mut selected, &w.profiles, &committed);
            delete::on_message(&mut w.profiles, &committed, &strings, None);
            assert!(w.profiles.get(&play).is_none());
            assert_eq!(selected, Choice::Profile(work()));
            // The first profile goes: the row above it is Default.
            let committed = delete::Message::Committed(work());
            move_selection_on_commit(&mut selected, &w.profiles, &committed);
            delete::on_message(&mut w.profiles, &committed, &strings, None);
            assert_eq!(selected, Choice::Default);
            // A commit of another profile leaves the selection alone.
            let mut other = Choice::Default;
            move_selection_on_commit(&mut other, &listed(&[("p7k2m", "Work")]), &committed);
            assert_eq!(other, Choice::Default);
        }
    }
}
