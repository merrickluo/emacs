mod fonts;
mod scene;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::CStr;
use std::ops::Range;
use std::os::fd::RawFd;
use std::os::raw::{c_char, c_int};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, AsyncApp, BorderStyle, Bounds, ClipboardItem, Context, Corners, CursorStyle,
    DisplayId, Edges, ElementInputHandler, EntityInputHandler, ExternalPaths, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, Keystroke, Menu, MenuItem, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, NavigationDirection, NoAction,
    ParentElement, Pixels, Point, QuitMode, Render, RenderImage, ScrollDelta, ScrollEvent, Styled,
    Subscription, SystemMenuType, TextSystem, TitlebarOptions, TouchPhase, UTF16Selection, Window,
    WindowAppearance, WindowBounds, WindowDecorations, WindowHandle, WindowKind, WindowOptions,
    anchored, canvas, deferred, div, fill, point, px, quad, rgb, size, transparent_black,
};

use fonts::{FontRegistry, GpuiFontFaceInfo, GpuiFontMetrics, GpuiGlyphExtents};
use scene::{
    ClipRect, GPUI_OP_COPY_RECT, GPUI_OP_FILL_RECT, GPUI_OP_FRINGE, GPUI_OP_IMAGE,
    GPUI_OP_STROKE_RECT, GPUI_OP_TEXT_RUN, GPUI_OP_UNDERLINE, GlyphRunCache, GpuiDrawOp, SceneOp,
    WindowScene, paint_scene_offset, sanitize_line_text,
};

pub const GPUI_EVENT_NONE: u32 = 0;
pub const GPUI_EVENT_KEY: u32 = 1;
pub const GPUI_EVENT_RESIZE: u32 = 2;
pub const GPUI_EVENT_CLOSE: u32 = 3;
pub const GPUI_EVENT_FOCUS: u32 = 4;
pub const GPUI_EVENT_MOUSE_BUTTON: u32 = 5;
pub const GPUI_EVENT_MOUSE_MOVE: u32 = 6;
pub const GPUI_EVENT_MOUSE_EXIT: u32 = 7;
pub const GPUI_EVENT_SCROLL: u32 = 8;
pub const GPUI_EVENT_TOUCH_END: u32 = 9;
pub const GPUI_EVENT_SCALE_CHANGED: u32 = 10;
pub const GPUI_EVENT_PREEDIT: u32 = 11;
pub const GPUI_EVENT_TEXT_COMMIT: u32 = 12;
pub const GPUI_EVENT_APPEARANCE: u32 = 14;
pub const GPUI_EVENT_DROP_FILES: u32 = 15;
pub const GPUI_EVENT_SCROLL_BAR: u32 = 16;
pub const GPUI_EVENT_MENU_BAR: u32 = 17;

pub const GPUI_SB_ABOVE_BEFORE: u8 = 0;
pub const GPUI_SB_BELOW_AFTER: u8 = 1;
pub const GPUI_SB_HANDLE: u8 = 2;
pub const GPUI_SB_END_SCROLL: u8 = 3;

pub const GPUI_MENU_ENABLED: u32 = 1 << 0;
pub const GPUI_MENU_SEPARATOR: u32 = 1 << 1;
pub const GPUI_MENU_SUBMENU: u32 = 1 << 2;
pub const GPUI_MENU_TOGGLE: u32 = 1 << 3;
pub const GPUI_MENU_RADIO: u32 = 1 << 4;
pub const GPUI_MENU_SELECTED: u32 = 1 << 5;
pub const GPUI_MENU_TITLE: u32 = 1 << 6;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GpuiMenuItemFFI {
    pub id: i32,
    pub parent_id: i32,
    pub flags: u32,
    pub label: *const c_char,
    pub shortcut: *const c_char,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PopupMenuItem {
    id: i32,
    parent_id: i32,
    flags: u32,
    label: String,
    shortcut: String,
}

impl PopupMenuItem {
    fn enabled(&self) -> bool {
        self.flags & GPUI_MENU_ENABLED != 0
    }

    fn separator(&self) -> bool {
        self.flags & GPUI_MENU_SEPARATOR != 0
    }

    fn submenu(&self) -> bool {
        self.flags & GPUI_MENU_SUBMENU != 0
    }

    fn title(&self) -> bool {
        self.flags & GPUI_MENU_TITLE != 0
    }

    fn toggle(&self) -> bool {
        self.flags & GPUI_MENU_TOGGLE != 0
    }

    fn radio(&self) -> bool {
        self.flags & GPUI_MENU_RADIO != 0
    }

    fn selected(&self) -> bool {
        self.flags & GPUI_MENU_SELECTED != 0
    }

    fn is_selectable(&self) -> bool {
        self.enabled() && !self.separator() && !self.title()
    }
}

type ModalReply = Arc<(Mutex<Option<i32>>, Condvar)>;

fn new_modal_reply() -> ModalReply {
    Arc::new((Mutex::new(None), Condvar::new()))
}

fn resolve_reply(reply: &ModalReply, value: i32) {
    let (lock, cvar) = &**reply;
    if let Ok(mut guard) = lock.lock()
        && guard.is_none()
    {
        *guard = Some(value);
        cvar.notify_all();
    }
}

const MODAL_REPLY_TIMEOUT: Duration = Duration::from_secs(300);

fn try_wait_modal_reply(reply: &ModalReply, timeout: Duration) -> Option<i32> {
    let (lock, cvar) = &**reply;
    let mut guard = lock.lock().ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = *guard {
            return Some(value);
        }
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let (next, result) = cvar.wait_timeout(guard, remaining).ok()?;
        guard = next;
        if result.timed_out() && guard.is_none() {
            return None;
        }
    }
}

fn wait_modal_reply_or_cancel(rt: &RuntimeState, window_id: u64, reply: &ModalReply) -> i32 {
    match try_wait_modal_reply(reply, MODAL_REPLY_TIMEOUT) {
        Some(value) => value,
        None => {
            let _ = rt
                .cmd_tx
                .send_blocking(GpuiCommand::CancelModal { window_id });
            -1
        }
    }
}

fn run_modal_install(reply: &ModalReply, try_update: impl FnOnce() -> bool) -> bool {
    let installed = try_update();
    if !installed {
        resolve_reply(reply, -1);
    }
    installed
}

#[derive(Clone)]
struct PopupMenuState {
    x: i32,
    y: i32,
    title: String,
    items: Vec<PopupMenuItem>,
    open_submenu_id: Option<i32>,
    selected_idx: Option<usize>,
    reply: ModalReply,
}

#[derive(Clone)]
struct DialogState {
    header: String,
    message: String,
    buttons: Vec<PopupMenuItem>,
    selected_idx: usize,
    reply: ModalReply,
}

fn children_for_parent<'a>(items: &'a [PopupMenuItem], parent_id: i32) -> Vec<&'a PopupMenuItem> {
    items.iter().filter(|it| it.parent_id == parent_id).collect()
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = emacs_gpui, no_json, no_register)]
struct EmacsMenuAction {
    window_id: u64,
    item_id: i32,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = emacs_gpui, no_json, no_register)]
struct HideApp;

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = emacs_gpui, no_json, no_register)]
struct HideOtherApps;

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = emacs_gpui, no_json, no_register)]
struct UnhideAllApps;

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = emacs_gpui, no_json, no_register)]
struct QuitApp;

fn build_native_menu_items(
    window_id: u64,
    items: &[PopupMenuItem],
    parent_id: i32,
    depth: usize,
) -> Vec<MenuItem> {
    if depth >= 16 {
        return Vec::new();
    }
    children_for_parent(items, parent_id)
        .into_iter()
        .map(|item| {
            if item.separator() {
                MenuItem::separator()
            } else if item.submenu() {
                let children = build_native_menu_items(window_id, items, item.id, depth + 1);
                MenuItem::submenu(
                    Menu::new(item.label.clone())
                        .items(children)
                        .disabled(!item.enabled()),
                )
            } else if item.title() || !item.enabled() {
                MenuItem::action(item.label.clone(), NoAction)
                    .checked(item.selected())
                    .disabled(true)
            } else {
                MenuItem::action(
                    item.label.clone(),
                    EmacsMenuAction {
                        window_id,
                        item_id: item.id,
                    },
                )
                .checked(item.selected())
            }
        })
        .collect()
}

fn build_native_menu_bar(window_id: u64, items: &[PopupMenuItem]) -> Vec<Menu> {
    let mut menus = vec![Menu::new("Emacs").items([
        MenuItem::os_submenu("Services", SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action("Hide Emacs", HideApp),
        MenuItem::action("Hide Others", HideOtherApps),
        MenuItem::action("Show All", UnhideAllApps),
        MenuItem::separator(),
        MenuItem::action("Quit Emacs", QuitApp),
    ])];

    for item in children_for_parent(items, -1) {
        if item.separator() || item.title() {
            continue;
        }
        let children = build_native_menu_items(window_id, items, item.id, 0);
        menus.push(
            Menu::new(item.label.clone())
                .items(children)
                .disabled(!item.enabled()),
        );
    }

    menus
}

fn step_selectable_index(
    items: &[&PopupMenuItem],
    current: Option<usize>,
    delta: isize,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let len = items.len() as isize;
    let mut idx = match current {
        Some(i) => (i as isize + delta).rem_euclid(len),
        None => {
            if delta >= 0 {
                0
            } else {
                len - 1
            }
        }
    };
    let step = if delta >= 0 { 1 } else { -1 };
    for _ in 0..items.len() {
        if items[idx as usize].is_selectable() {
            return Some(idx as usize);
        }
        idx = (idx + step).rem_euclid(len);
    }
    None
}

enum ModalKeyOutcome {
    NotModal,
    Consumed,
    Dismissed,
}

fn cancel_modal_slots(
    popup_menu: &mut Option<PopupMenuState>,
    dialog: &mut Option<DialogState>,
) -> bool {
    let mut changed = false;
    if let Some(menu) = popup_menu.take() {
        resolve_reply(&menu.reply, -1);
        changed = true;
    }
    if let Some(d) = dialog.take() {
        resolve_reply(&d.reply, -1);
        changed = true;
    }
    changed
}

fn apply_modal_key(
    dialog: &mut Option<DialogState>,
    popup_menu: &mut Option<PopupMenuState>,
    key: &str,
    control: bool,
) -> ModalKeyOutcome {
    let cancel = key == "escape" || (control && key == "g");

    if dialog.is_some() {
        let mut dismiss = None;
        if let Some(d) = dialog.as_mut() {
            let len = d.buttons.len();
            if cancel {
                dismiss = Some(-1);
            } else {
                match key {
                    "enter" | "return" => {
                        dismiss = Some(d.buttons.get(d.selected_idx).map(|b| b.id).unwrap_or(-1));
                    }
                    "left" | "up" if len > 0 => {
                        d.selected_idx = (d.selected_idx + len - 1) % len;
                    }
                    "right" | "down" | "tab" if len > 0 => {
                        d.selected_idx = (d.selected_idx + 1) % len;
                    }
                    _ => {}
                }
            }
        }
        if let Some(value) = dismiss {
            let d = dialog.take().unwrap();
            resolve_reply(&d.reply, value);
            return ModalKeyOutcome::Dismissed;
        }
        return ModalKeyOutcome::Consumed;
    }

    if popup_menu.is_none() {
        return ModalKeyOutcome::NotModal;
    }
    let mut dismiss = None;
    if control && key == "g" {
        dismiss = Some(-1);
    } else if let Some(menu) = popup_menu.as_mut() {
        let root_items = children_for_parent(&menu.items, -1);
        match key {
            "escape" => {
                if menu.open_submenu_id.take().is_none() {
                    dismiss = Some(-1);
                }
            }
            "up" | "down" => {
                let delta = if key == "up" { -1 } else { 1 };
                menu.selected_idx = step_selectable_index(&root_items, menu.selected_idx, delta);
                menu.open_submenu_id = None;
            }
            "right" => {
                if let Some(idx) = menu.selected_idx
                    && let Some(item) = root_items.get(idx)
                    && item.submenu()
                    && item.enabled()
                {
                    menu.open_submenu_id = Some(item.id);
                }
            }
            "left" => {
                menu.open_submenu_id = None;
            }
            "enter" | "return" => {
                if let Some(idx) = menu.selected_idx
                    && let Some(item) = root_items.get(idx)
                    && item.is_selectable()
                {
                    if item.submenu() {
                        menu.open_submenu_id = Some(item.id);
                    } else if item.id >= 0 {
                        dismiss = Some(item.id);
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(value) = dismiss {
        let menu = popup_menu.take().unwrap();
        resolve_reply(&menu.reply, value);
        return ModalKeyOutcome::Dismissed;
    }
    ModalKeyOutcome::Consumed
}

pub const GPUI_CURSOR_DEFAULT: u32 = 0;
pub const GPUI_CURSOR_TEXT: u32 = 1;
pub const GPUI_CURSOR_HAND: u32 = 2;
pub const GPUI_CURSOR_WAIT: u32 = 3;
pub const GPUI_CURSOR_H_RESIZE: u32 = 4;
pub const GPUI_CURSOR_V_RESIZE: u32 = 5;
pub const GPUI_CURSOR_LEFT_EDGE: u32 = 6;
pub const GPUI_CURSOR_RIGHT_EDGE: u32 = 7;
pub const GPUI_CURSOR_TOP_EDGE: u32 = 8;
pub const GPUI_CURSOR_BOTTOM_EDGE: u32 = 9;
pub const GPUI_CURSOR_TOP_LEFT: u32 = 10;
pub const GPUI_CURSOR_TOP_RIGHT: u32 = 11;
pub const GPUI_CURSOR_BOTTOM_LEFT: u32 = 12;
pub const GPUI_CURSOR_BOTTOM_RIGHT: u32 = 13;
pub const GPUI_CURSOR_HIDDEN: u32 = 14;

pub const GPUI_MOD_SHIFT: u32 = 1 << 0;
pub const GPUI_MOD_CTRL: u32 = 1 << 1;
pub const GPUI_MOD_META: u32 = 1 << 2;
pub const GPUI_MOD_SUPER: u32 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuiEvent {
    pub kind: u32,
    pub code: u32,
    pub modifiers: u32,
    pub is_non_ascii: u8,
    pub focused: u8,
    pub scroll_precise: u8,
    pub _pad: u8,
    pub window_id: u64,
    pub width: i32,
    pub height: i32,
    pub delta_x: f64,
    pub delta_y: f64,
    pub timestamp_ms: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GpuiMonitorInfo {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub work_x: i32,
    pub work_y: i32,
    pub work_width: i32,
    pub work_height: i32,
    pub scale_factor: f64,
    pub is_primary: u8,
    pub _pad: [u8; 7],
    pub name: [c_char; 64],
}

impl Default for GpuiMonitorInfo {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            work_x: 0,
            work_y: 0,
            work_width: 0,
            work_height: 0,
            scale_factor: 1.0,
            is_primary: 0,
            _pad: [0; 7],
            name: [0; 64],
        }
    }
}

#[derive(Clone)]
struct CachedMonitor {
    id: DisplayId,
    info: GpuiMonitorInfo,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GpuiWindowConfig {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub bg_rgb: u32,
    pub border_rgb: u32,
    pub border_width: i32,
    pub parent_window_id: u64,
    pub title: *const c_char,
    pub undecorated: u8,
    pub no_accept_focus: u8,
    pub no_focus_on_map: u8,
    pub visible: u8,
    pub z_group: i8,
    pub override_redirect: u8,
    pub _pad: [u8; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuiScrollBarSpec {
    pub bar_id: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub whole: i32,
    pub portion: i32,
    pub position: i32,
    pub fg_rgb: u32,
    pub bg_rgb: u32,
    pub horizontal: u8,
    pub _pad: [u8; 3],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScrollBarState {
    bar_id: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    whole: i32,
    portion: i32,
    position: i32,
    fg_rgb: u32,
    bg_rgb: u32,
    horizontal: bool,
}

impl From<GpuiScrollBarSpec> for ScrollBarState {
    fn from(s: GpuiScrollBarSpec) -> Self {
        Self {
            bar_id: s.bar_id,
            x: s.x,
            y: s.y,
            width: s.width,
            height: s.height,
            whole: s.whole,
            portion: s.portion,
            position: s.position,
            fg_rgb: s.fg_rgb,
            bg_rgb: s.bg_rgb,
            horizontal: s.horizontal != 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollBarHit {
    AboveOrBefore,
    BelowOrAfter,
    Thumb { grab_offset: i32 },
}

#[derive(Clone, Copy, Debug)]
struct ActiveScrollDrag {
    target_window_id: u64,
    bar_id: u32,
    grab_offset: i32,
}

fn compute_scroll_bar_thumb(bar: &ScrollBarState) -> (i32, i32) {
    let track_len = if bar.horizontal { bar.width } else { bar.height }.max(1);
    if bar.whole <= 0 || bar.portion >= bar.whole {
        return (0, track_len);
    }
    let raw_len = ((i64::from(track_len) * i64::from(bar.portion.max(0)) + i64::from(bar.whole / 2))
        / i64::from(bar.whole)) as i32;
    let thumb_len = raw_len.clamp(20.min(track_len), track_len);
    let max_travel = (track_len - thumb_len).max(0);
    let scrollable = (bar.whole - bar.portion).max(0);
    let offset = if scrollable > 0 && max_travel > 0 {
        let clamped_pos = bar.position.clamp(0, scrollable);
        ((i64::from(clamped_pos) * i64::from(max_travel) + i64::from(scrollable / 2))
            / i64::from(scrollable)) as i32
    } else {
        0
    };
    (offset.clamp(0, max_travel), thumb_len)
}

fn hit_test_scroll_bar(bar: &ScrollBarState, px_x: i32, px_y: i32) -> Option<ScrollBarHit> {
    if bar.width <= 0
        || bar.height <= 0
        || px_x < bar.x
        || px_x >= bar.x + bar.width
        || px_y < bar.y
        || px_y >= bar.y + bar.height
    {
        return None;
    }
    let axis = if bar.horizontal {
        px_x - bar.x
    } else {
        px_y - bar.y
    };
    let (thumb_off, thumb_len) = compute_scroll_bar_thumb(bar);
    if axis < thumb_off {
        Some(ScrollBarHit::AboveOrBefore)
    } else if axis >= thumb_off + thumb_len {
        Some(ScrollBarHit::BelowOrAfter)
    } else {
        Some(ScrollBarHit::Thumb {
            grab_offset: axis - thumb_off,
        })
    }
}

fn scroll_bar_drag_position(
    bar: &ScrollBarState,
    pointer_axis_in_target: i32,
    grab_offset: i32,
) -> (i32, i32) {
    let track_origin = if bar.horizontal { bar.x } else { bar.y };
    let track_len = if bar.horizontal { bar.width } else { bar.height }.max(1);
    let (_, thumb_len) = compute_scroll_bar_thumb(bar);
    let max_travel = (track_len - thumb_len).max(0);
    let scrollable = (bar.whole - bar.portion).max(0);
    let axis_off = (pointer_axis_in_target - track_origin - grab_offset).clamp(0, max_travel);
    let new_pos = if max_travel > 0 && scrollable > 0 {
        ((i64::from(axis_off) * i64::from(scrollable) + i64::from(max_travel / 2))
            / i64::from(max_travel)) as i32
    } else {
        0
    };
    let denom = if bar.horizontal {
        scrollable.max(1)
    } else {
        bar.whole.max(1)
    };
    (new_pos, denom)
}

#[derive(Clone)]
struct ChildFrameState {
    window_id: u64,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    bg_rgb: u32,
    border_rgb: u32,
    border_width: i32,
    visible: bool,
    z_group: i8,
    cursor_style: CursorStyle,
    scene: WindowScene,
    scroll_bars: Vec<ScrollBarState>,
}

enum GpuiCommand {
    CreateWindow {
        window_id: u64,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        title: String,
        bg_rgb: u32,
        border_rgb: u32,
        border_width: i32,
        parent_window_id: u64,
        undecorated: bool,
        no_accept_focus: bool,
        no_focus_on_map: bool,
        visible: bool,
        z_group: i8,
        override_redirect: bool,
    },
    DestroyWindow {
        window_id: u64,
    },
    SetTitle {
        window_id: u64,
        title: String,
    },
    SetBackground {
        window_id: u64,
        bg_rgb: u32,
    },
    ResizeWindow {
        window_id: u64,
        width: i32,
        height: i32,
    },
    SetPosition {
        window_id: u64,
        x: i32,
        y: i32,
    },
    SetVisible {
        window_id: u64,
        visible: bool,
    },
    IconifyWindow {
        window_id: u64,
    },
    SetDecorations {
        window_id: u64,
        undecorated: bool,
    },
    RaiseLower {
        window_id: u64,
        raise: bool,
    },
    SetZGroup {
        window_id: u64,
        z_group: i8,
    },
    SetBorder {
        window_id: u64,
        border_width: i32,
        border_rgb: u32,
    },
    ReparentWindow {
        window_id: u64,
        new_parent_window_id: u64,
        x: i32,
        y: i32,
    },
    FocusWindow {
        window_id: u64,
    },
    SetCursor {
        window_id: u64,
        cursor_style: u32,
    },
    CommitScene {
        window_id: u64,
        clear_all: bool,
        clear_bg_rgb: u32,
        ops: Vec<SceneOp>,
    },
    DropImage {
        image: Arc<RenderImage>,
    },
    SetImeCursorRect {
        window_id: u64,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    ClipboardWrite {
        primary: bool,
        text: Option<String>,
    },
    ClipboardRead {
        primary: bool,
        reply: Arc<(Mutex<Option<Option<String>>>, Condvar)>,
    },
    SetScrollBars {
        window_id: u64,
        bars: Vec<ScrollBarState>,
    },
    ShowPopupMenu {
        window_id: u64,
        x: i32,
        y: i32,
        title: String,
        items: Vec<PopupMenuItem>,
        reply: ModalReply,
    },
    ShowDialog {
        window_id: u64,
        header: String,
        message: String,
        buttons: Vec<PopupMenuItem>,
        reply: ModalReply,
    },
    SetMenuBar {
        window_id: u64,
        items: Vec<PopupMenuItem>,
    },
    SetTextRenderingMode(u32),
    Shutdown,
    WindowOpened {
        window_id: u64,
        handle: Option<WindowHandle<EmacsWindowView>>,
        focus_on_open: bool,
    },
    CancelModal {
        window_id: u64,
    },
}

#[derive(Default)]
struct PendingWindowOps {
    creating: HashSet<u64>,
    queued: HashMap<u64, Vec<GpuiCommand>>,
}

impl PendingWindowOps {
    fn begin_create(&mut self, window_id: u64) {
        self.creating.insert(window_id);
    }

    #[cfg(test)]
    fn is_creating(&self, window_id: u64) -> bool {
        self.creating.contains(&window_id)
    }

    fn route(&mut self, cmd: GpuiCommand) -> Option<GpuiCommand> {
        if let GpuiCommand::CreateWindow {
            window_id,
            parent_window_id,
            ..
        } = &cmd
            && *parent_window_id != 0
            && self.creating.contains(parent_window_id)
        {
            self.creating.insert(*window_id);
            self.queued
                .entry(*parent_window_id)
                .or_default()
                .push(cmd);
            return None;
        }
        if let Some(key) = cmd.buffer_key()
            && self.creating.contains(&key)
        {
            self.queued.entry(key).or_default().push(cmd);
            return None;
        }
        Some(cmd)
    }

    fn finish_create(&mut self, window_id: u64) -> Vec<GpuiCommand> {
        self.creating.remove(&window_id);
        self.queued.remove(&window_id).unwrap_or_default()
    }

    fn abort_create(&mut self, window_id: u64) -> Vec<GpuiCommand> {
        self.creating.remove(&window_id);
        let queued = self.queued.remove(&window_id).unwrap_or_default();
        let mut failed = Vec::new();
        for cmd in queued {
            if let GpuiCommand::CreateWindow {
                window_id: child_id,
                parent_window_id,
                ..
            } = &cmd
                && *parent_window_id != 0
            {
                failed.extend(self.abort_create(*child_id));
            }
            failed.push(cmd);
        }
        failed
    }
}

impl GpuiCommand {
    fn buffer_key(&self) -> Option<u64> {
        let window_id = match self {
            GpuiCommand::DestroyWindow { window_id }
            | GpuiCommand::SetTitle { window_id, .. }
            | GpuiCommand::SetBackground { window_id, .. }
            | GpuiCommand::ResizeWindow { window_id, .. }
            | GpuiCommand::SetPosition { window_id, .. }
            | GpuiCommand::SetVisible { window_id, .. }
            | GpuiCommand::IconifyWindow { window_id }
            | GpuiCommand::SetDecorations { window_id, .. }
            | GpuiCommand::RaiseLower { window_id, .. }
            | GpuiCommand::SetZGroup { window_id, .. }
            | GpuiCommand::SetBorder { window_id, .. }
            | GpuiCommand::ReparentWindow { window_id, .. }
            | GpuiCommand::FocusWindow { window_id }
            | GpuiCommand::SetCursor { window_id, .. }
            | GpuiCommand::CommitScene { window_id, .. }
            | GpuiCommand::SetImeCursorRect { window_id, .. }
            | GpuiCommand::SetScrollBars { window_id, .. }
            | GpuiCommand::ShowPopupMenu { window_id, .. }
            | GpuiCommand::ShowDialog { window_id, .. }
            | GpuiCommand::SetMenuBar { window_id, .. } => *window_id,
            GpuiCommand::CreateWindow {
                parent_window_id, ..
            } => *parent_window_id,
            _ => return None,
        };
        (window_id != 0).then_some(window_id)
    }
}

fn resolve_failed_command(cmd: GpuiCommand) {
    match cmd {
        GpuiCommand::ShowPopupMenu { reply, .. } | GpuiCommand::ShowDialog { reply, .. } => {
            resolve_reply(&reply, -1);
        }
        _ => {}
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuiFrameStats {
    pub frames_painted: u64,
    pub last_paint_us: u64,
    pub avg_paint_us: u64,
    pub last_op_count: u64,
    pub fill_batches_merged: u64,
    pub glyph_cache_hits: u64,
    pub glyph_cache_misses: u64,
    pub glyph_cache_entries: u64,
}

#[derive(Default)]
struct FrameStatsTracker {
    stats: GpuiFrameStats,
    total_paint_us: u64,
}

impl FrameStatsTracker {
    fn record_merge(&mut self, merged: u64) {
        self.stats.fill_batches_merged = self.stats.fill_batches_merged.saturating_add(merged);
    }

    fn record_paint(&mut self, elapsed_us: u64, op_count: u64, cache_stats: (u64, u64, u64)) {
        self.stats.frames_painted = self.stats.frames_painted.saturating_add(1);
        self.stats.last_paint_us = elapsed_us;
        self.total_paint_us = self.total_paint_us.saturating_add(elapsed_us);
        self.stats.avg_paint_us = self.total_paint_us / self.stats.frames_painted.max(1);
        self.stats.last_op_count = op_count;
        self.stats.glyph_cache_hits = cache_stats.0;
        self.stats.glyph_cache_misses = cache_stats.1;
        self.stats.glyph_cache_entries = cache_stats.2;
    }
}

#[derive(Default)]
struct ClipboardSlot {
    local: Option<String>,
    baseline_external: Option<String>,
}

impl ClipboardSlot {
    fn record_write(&mut self, text: Option<String>, observed_after: Option<String>) {
        match text {
            None => {
                self.local = None;
                self.baseline_external = None;
            }
            Some(s) => {
                if observed_after.as_deref() == Some(s.as_str()) {
                    self.baseline_external = None;
                } else {
                    self.baseline_external = observed_after;
                }
                self.local = Some(s);
            }
        }
    }

    fn resolve_read(&mut self, observed: Option<String>) -> Option<String> {
        if let Some(local) = self.local.as_ref() {
            if observed.is_none() || observed == self.baseline_external {
                return Some(local.clone());
            }
            self.local = None;
            self.baseline_external = None;
        }
        observed
    }
}

fn read_gpui_selection(cx: &mut AsyncApp, primary: bool) -> Option<String> {
    cx.update(|cx| {
        let item = if primary {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            {
                cx.read_from_primary()
            }
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            {
                None
            }
        } else {
            cx.read_from_clipboard()
        };
        item.and_then(|i| i.text())
    })
}

struct WakeupFd {
    read_fd: RawFd,
    write_fd: RawFd,
    is_eventfd: bool,
}

impl WakeupFd {
    fn new() -> Result<Self, i32> {
        #[cfg(target_os = "linux")]
        {
            let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
            if fd < 0 {
                return Err(-1);
            }
            Ok(Self {
                read_fd: fd,
                write_fd: fd,
                is_eventfd: true,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self::new_pipe()
        }
    }

    #[cfg_attr(target_os = "linux", allow(dead_code))]
    fn new_pipe() -> Result<Self, i32> {
        let mut fds = [-1; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(-1);
        }
        for &fd in &fds {
            let fd_flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            if fd_flags < 0
                || unsafe { libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) } < 0
            {
                unsafe {
                    libc::close(fds[0]);
                    libc::close(fds[1]);
                }
                return Err(-1);
            }
            let fl_flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if fl_flags < 0
                || unsafe { libc::fcntl(fd, libc::F_SETFL, fl_flags | libc::O_NONBLOCK) } < 0
            {
                unsafe {
                    libc::close(fds[0]);
                    libc::close(fds[1]);
                }
                return Err(-1);
            }
        }
        Ok(Self {
            read_fd: fds[0],
            write_fd: fds[1],
            is_eventfd: false,
        })
    }

    fn read_fd(&self) -> RawFd {
        self.read_fd
    }

    fn notify(&self) {
        if self.is_eventfd {
            let val: u64 = 1;
            loop {
                let n = unsafe {
                    libc::write(
                        self.write_fd,
                        (&val as *const u64).cast::<libc::c_void>(),
                        std::mem::size_of::<u64>(),
                    )
                };
                if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
        } else {
            let byte: [u8; 1] = [1];
            loop {
                let n = unsafe {
                    libc::write(
                        self.write_fd,
                        byte.as_ptr().cast::<libc::c_void>(),
                        byte.len(),
                    )
                };
                if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
        }
    }

    fn drain(&self) {
        if self.is_eventfd {
            let mut val: u64 = 0;
            loop {
                let n = unsafe {
                    libc::read(
                        self.read_fd,
                        (&mut val as *mut u64).cast::<libc::c_void>(),
                        std::mem::size_of::<u64>(),
                    )
                };
                if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                if n <= 0 {
                    break;
                }
            }
        } else {
            let mut buf = [0u8; 64];
            loop {
                let n = unsafe {
                    libc::read(
                        self.read_fd,
                        buf.as_mut_ptr().cast::<libc::c_void>(),
                        buf.len(),
                    )
                };
                if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                if n <= 0 {
                    break;
                }
            }
        }
    }

    fn close(self) {
        unsafe {
            libc::close(self.read_fd);
            if self.write_fd != self.read_fd {
                libc::close(self.write_fd);
            }
        }
    }
}

struct RuntimeState {
    wakeup: WakeupFd,
    events: Mutex<VecDeque<GpuiEvent>>,
    cmd_tx: async_channel::Sender<GpuiCommand>,
    cmd_rx: Mutex<Option<async_channel::Receiver<GpuiCommand>>>,
    ready: (Mutex<bool>, Condvar),
    exited: (Mutex<bool>, Condvar),
    next_window_id: AtomicU64,
    next_image_id: AtomicU64,
    next_text_id: AtomicU32,
    screen_width: AtomicI32,
    screen_height: AtomicI32,
    is_dark: AtomicBool,
    window_scales: Mutex<HashMap<u64, f64>>,
    monitors: Mutex<Vec<CachedMonitor>>,
    images: Mutex<HashMap<u64, Arc<RenderImage>>>,
    event_texts: Mutex<HashMap<u32, String>>,
    clipboard_cache: Mutex<ClipboardSlot>,
    primary_cache: Mutex<ClipboardSlot>,
    frame_stats: Mutex<FrameStatsTracker>,
    full_redraw_requests: Mutex<HashSet<u64>>,
    start_instant: Instant,
    text_system: OnceLock<Arc<TextSystem>>,
    fonts: Mutex<FontRegistry>,
}

static RUNTIME: OnceLock<RuntimeState> = OnceLock::new();

fn init_runtime() -> Result<&'static RuntimeState, i32> {
    if let Some(rt) = RUNTIME.get() {
        return Ok(rt);
    }

    let wakeup = WakeupFd::new()?;

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let state = RuntimeState {
        wakeup,
        events: Mutex::new(VecDeque::new()),
        cmd_tx,
        cmd_rx: Mutex::new(Some(cmd_rx)),
        ready: (Mutex::new(false), Condvar::new()),
        exited: (Mutex::new(false), Condvar::new()),
        next_window_id: AtomicU64::new(1),
        next_image_id: AtomicU64::new(1),
        next_text_id: AtomicU32::new(1),
        screen_width: AtomicI32::new(1920),
        screen_height: AtomicI32::new(1080),
        is_dark: AtomicBool::new(false),
        window_scales: Mutex::new(HashMap::new()),
        monitors: Mutex::new(Vec::new()),
        images: Mutex::new(HashMap::new()),
        event_texts: Mutex::new(HashMap::new()),
        clipboard_cache: Mutex::new(ClipboardSlot::default()),
        primary_cache: Mutex::new(ClipboardSlot::default()),
        frame_stats: Mutex::new(FrameStatsTracker::default()),
        full_redraw_requests: Mutex::new(HashSet::new()),
        start_instant: Instant::now(),
        text_system: OnceLock::new(),
        fonts: Mutex::new(FontRegistry::new()),
    };

    if let Err(state) = RUNTIME.set(state) {
        state.wakeup.close();
    }

    Ok(RUNTIME.get().expect("RUNTIME initialized"))
}

fn runtime() -> Option<&'static RuntimeState> {
    RUNTIME.get()
}

fn timestamp_ms(rt: &RuntimeState) -> u64 {
    rt.start_instant.elapsed().as_millis() as u64
}

fn push_event(mut ev: GpuiEvent) {
    let Some(rt) = runtime() else {
        return;
    };
    if ev.timestamp_ms == 0 {
        ev.timestamp_ms = timestamp_ms(rt);
    }
    if let Ok(mut queue) = rt.events.lock() {
        queue.push_back(ev);
    }
    rt.wakeup.notify();
}

fn px_coord(p: Point<Pixels>) -> (i32, i32) {
    (f32::from(p.x).round() as i32, f32::from(p.y).round() as i32)
}

fn modifiers_to_bits(mods: &Modifiers) -> u32 {
    let mut bits = 0;
    if mods.shift {
        bits |= GPUI_MOD_SHIFT;
    }
    if mods.control {
        bits |= GPUI_MOD_CTRL;
    }
    if mods.alt {
        bits |= GPUI_MOD_META;
    }
    if mods.platform {
        bits |= GPUI_MOD_SUPER;
    }
    bits
}

fn mouse_button_to_emacs(btn: MouseButton) -> u32 {
    match btn {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
        MouseButton::Navigate(NavigationDirection::Back) => 4,
        MouseButton::Navigate(NavigationDirection::Forward) => 5,
    }
}

fn cursor_style_from_ffi(code: u32) -> CursorStyle {
    match code {
        GPUI_CURSOR_TEXT => CursorStyle::IBeam,
        GPUI_CURSOR_HAND => CursorStyle::PointingHand,
        GPUI_CURSOR_WAIT => CursorStyle::Arrow,
        GPUI_CURSOR_H_RESIZE => CursorStyle::ResizeLeftRight,
        GPUI_CURSOR_V_RESIZE => CursorStyle::ResizeUpDown,
        GPUI_CURSOR_LEFT_EDGE => CursorStyle::ResizeLeft,
        GPUI_CURSOR_RIGHT_EDGE => CursorStyle::ResizeRight,
        GPUI_CURSOR_TOP_EDGE => CursorStyle::ResizeUp,
        GPUI_CURSOR_BOTTOM_EDGE => CursorStyle::ResizeDown,
        GPUI_CURSOR_TOP_LEFT | GPUI_CURSOR_BOTTOM_RIGHT => CursorStyle::ResizeUpLeftDownRight,
        GPUI_CURSOR_TOP_RIGHT | GPUI_CURSOR_BOTTOM_LEFT => CursorStyle::ResizeUpRightDownLeft,
        GPUI_CURSOR_HIDDEN | GPUI_CURSOR_DEFAULT | _ => CursorStyle::Arrow,
    }
}

fn refresh_monitors(cx: &App) {
    let Some(rt) = runtime() else {
        return;
    };
    let primary_id = cx.primary_display().map(|d| d.id());
    if let Some(primary) = cx.primary_display() {
        let b = primary.bounds();
        let w = f32::from(b.size.width).round() as i32;
        let h = f32::from(b.size.height).round() as i32;
        if w > 0 && h > 0 {
            rt.screen_width.store(w, Ordering::Relaxed);
            rt.screen_height.store(h, Ordering::Relaxed);
        }
    }

    let prev_scales: HashMap<DisplayId, f64> = rt
        .monitors
        .lock()
        .ok()
        .map(|list| list.iter().map(|m| (m.id, m.info.scale_factor)).collect())
        .unwrap_or_default();

    let displays = cx.displays();
    let mut cached = Vec::with_capacity(displays.len());
    for (idx, disp) in displays.into_iter().enumerate() {
        let id = disp.id();
        let bounds = disp.bounds();
        let work = disp.visible_bounds();
        let mut info = GpuiMonitorInfo {
            x: f32::from(bounds.origin.x).round() as i32,
            y: f32::from(bounds.origin.y).round() as i32,
            width: f32::from(bounds.size.width).round() as i32,
            height: f32::from(bounds.size.height).round() as i32,
            work_x: f32::from(work.origin.x).round() as i32,
            work_y: f32::from(work.origin.y).round() as i32,
            work_width: f32::from(work.size.width).round() as i32,
            work_height: f32::from(work.size.height).round() as i32,
            scale_factor: prev_scales.get(&id).copied().unwrap_or(1.0),
            is_primary: u8::from(primary_id == Some(id)),
            ..Default::default()
        };
        let label = format!("GPUI-{idx}");
        for (dst, &byte) in info.name.iter_mut().zip(label.as_bytes().iter()) {
            *dst = byte as c_char;
        }
        cached.push(CachedMonitor { id, info });
    }

    if let Ok(mut list) = rt.monitors.lock() {
        *list = cached;
    }
}

fn update_window_scale(window_id: u64, window: &Window, cx: &App) {
    let Some(rt) = runtime() else {
        return;
    };
    let sf = f64::from(window.scale_factor()).max(0.5);
    if let Ok(mut map) = rt.window_scales.lock() {
        map.insert(window_id, sf);
    }
    if let Some(disp) = window.display(cx) {
        let id = disp.id();
        if let Ok(mut list) = rt.monitors.lock() {
            for mon in list.iter_mut() {
                if mon.id == id {
                    mon.info.scale_factor = sf;
                }
            }
        }
    }
}

fn store_event_text(text: String) -> u32 {
    let Some(rt) = runtime() else {
        return 0;
    };
    let mut id = rt.next_text_id.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        id = rt.next_text_id.fetch_add(1, Ordering::Relaxed);
    }
    if let Ok(mut map) = rt.event_texts.lock() {
        map.insert(id, text);
        id
    } else {
        0
    }
}

fn utf16_range_to_byte_range(s: &str, range: Range<usize>) -> Range<usize> {
    let mut start_byte = if range.start == 0 { 0 } else { s.len() };
    let mut end_byte = s.len();
    let mut utf16_idx = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if utf16_idx >= range.start && start_byte == s.len() {
            start_byte = byte_idx;
        }
        if utf16_idx >= range.end {
            end_byte = byte_idx;
            break;
        }
        utf16_idx += ch.len_utf16();
    }
    start_byte..end_byte.max(start_byte)
}

/// Return `(can_focus, should_activate, focus_on_open)` for a new window.
///
/// Emacs always creates frames with `visibility = nil` first (`x-create-frame-with-faces`),
/// so GPUI view focus must attach whenever focus is allowed, even before mapping.
fn initial_focus_policy(
    no_accept_focus: bool,
    no_focus_on_map: bool,
    visible: bool,
) -> (bool, bool, bool) {
    let can_focus = !no_accept_focus;
    let should_activate = can_focus && !no_focus_on_map;
    let focus_on_open = should_activate && visible;
    (can_focus, should_activate, focus_on_open)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopLevelResizeAction {
    ResizeNative(i32, i32),
    ResyncEmacs(i32, i32),
    Noop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TopLevelSizeState {
    requested: (i32, i32),
    compositor_sized: bool,
}

impl TopLevelSizeState {
    fn new(width: i32, height: i32) -> Self {
        Self {
            requested: (width, height),
            compositor_sized: false,
        }
    }

    fn on_bounds_observed(&mut self, width: i32, height: i32) {
        if width <= 0 || height <= 0 {
            return;
        }
        if (width - self.requested.0).abs() > 4 || (height - self.requested.1).abs() > 4 {
            self.compositor_sized = true;
            self.requested = (width, height);
        }
    }

    fn plan_resize(
        &mut self,
        req_width: i32,
        req_height: i32,
        vp_width: i32,
        vp_height: i32,
        maximized_or_fullscreen: bool,
    ) -> TopLevelResizeAction {
        if self.compositor_sized || maximized_or_fullscreen {
            if vp_width > 0 && vp_height > 0 && (vp_width != req_width || vp_height != req_height) {
                TopLevelResizeAction::ResyncEmacs(vp_width, vp_height)
            } else {
                TopLevelResizeAction::Noop
            }
        } else {
            let tw = req_width.max(1);
            let th = req_height.max(1);
            self.requested = (tw, th);
            TopLevelResizeAction::ResizeNative(tw, th)
        }
    }
}

fn appearance_is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

fn encode_drop_paths(paths: &[PathBuf]) -> Option<String> {
    let joined: Vec<&str> = paths
        .iter()
        .filter_map(|p| p.to_str())
        .filter(|s| !s.is_empty())
        .collect();
    if joined.is_empty() {
        None
    } else {
        Some(joined.join("\0"))
    }
}

struct EmacsWindowView {
    window_id: u64,
    bg_rgb: u32,
    cursor_style: CursorStyle,
    hovered_child_cursor: Option<CursorStyle>,
    last_scale_factor: f32,
    last_dark: Option<bool>,
    no_accept_focus: bool,
    no_focus_on_map: bool,
    size_state: TopLevelSizeState,
    marked_text: String,
    ime_cursor_rect: Bounds<Pixels>,
    focus_handle: FocusHandle,
    scene: WindowScene,
    glyph_cache: Rc<RefCell<GlyphRunCache>>,
    child_frames: Vec<ChildFrameState>,
    scroll_bars: Vec<ScrollBarState>,
    hovered_scroll_bar: Option<u32>,
    active_scroll_drag: Option<ActiveScrollDrag>,
    popup_menu: Option<PopupMenuState>,
    dialog: Option<DialogState>,
    _subscriptions: Vec<Subscription>,
}

fn hit_test_children(
    parent_id: u64,
    children: &[ChildFrameState],
    x: i32,
    y: i32,
) -> (u64, i32, i32, Option<CursorStyle>) {
    for child in children.iter().rev() {
        if child.visible
            && x >= child.x
            && x < child.x + child.width
            && y >= child.y
            && y < child.y + child.height
        {
            return (child.window_id, x - child.x, y - child.y, Some(child.cursor_style));
        }
    }
    (parent_id, x, y, None)
}

impl EmacsWindowView {
    fn hit_test(&self, pos: Point<Pixels>) -> (u64, i32, i32, Option<CursorStyle>) {
        let (x, y) = px_coord(pos);
        hit_test_children(self.window_id, &self.child_frames, x, y)
    }

    fn sort_children(&mut self) {
        self.child_frames.sort_by_key(|c| c.z_group);
    }

    fn cancel_modal(&mut self) -> bool {
        cancel_modal_slots(&mut self.popup_menu, &mut self.dialog)
    }

    fn scroll_bars_for(&self, target_window_id: u64) -> &[ScrollBarState] {
        if target_window_id == self.window_id {
            &self.scroll_bars
        } else {
            self.child_frames
                .iter()
                .find(|c| c.window_id == target_window_id)
                .map(|c| c.scroll_bars.as_slice())
                .unwrap_or(&[])
        }
    }

    fn frame_origin(&self, target_window_id: u64) -> (i32, i32) {
        if target_window_id == self.window_id {
            (0, 0)
        } else {
            self.child_frames
                .iter()
                .find(|c| c.window_id == target_window_id)
                .map(|c| (c.x, c.y))
                .unwrap_or((0, 0))
        }
    }

    fn handle_scroll_bar_mouse_up(
        &mut self,
        button: MouseButton,
        cx: &mut Context<Self>,
    ) -> bool {
        if button != MouseButton::Left {
            return false;
        }
        let Some(drag) = self.active_scroll_drag.take() else {
            return false;
        };
        let horizontal = self
            .scroll_bars_for(drag.target_window_id)
            .iter()
            .find(|b| b.bar_id == drag.bar_id)
            .is_some_and(|b| b.horizontal);
        cx.notify();
        push_event(GpuiEvent {
            kind: GPUI_EVENT_SCROLL_BAR,
            code: drag.bar_id,
            modifiers: u32::from(GPUI_SB_END_SCROLL),
            focused: u8::from(horizontal),
            window_id: drag.target_window_id,
            ..Default::default()
        });
        true
    }

    fn handle_modal_key(&mut self, key: &str, control: bool, cx: &mut Context<Self>) -> bool {
        match apply_modal_key(&mut self.dialog, &mut self.popup_menu, key, control) {
            ModalKeyOutcome::NotModal => false,
            ModalKeyOutcome::Consumed => {
                cx.notify();
                true
            }
            ModalKeyOutcome::Dismissed => {
                cx.notify();
                true
            }
        }
    }
}

struct MenuColors {
    bg: u32,
    border: u32,
    fg: u32,
    muted: u32,
    hover_bg: u32,
    sep: u32,
}

fn modal_colors(dark: bool) -> MenuColors {
    if dark {
        MenuColors {
            bg: 0x25262b,
            border: 0x43464f,
            fg: 0xe6e8ee,
            muted: 0x8c909c,
            hover_bg: 0x3b4252,
            sep: 0x383a42,
        }
    } else {
        MenuColors {
            bg: 0xfafafb,
            border: 0xd0d3dc,
            fg: 0x1e2026,
            muted: 0x767a85,
            hover_bg: 0xe4e8f2,
            sep: 0xe2e4eb,
        }
    }
}

fn render_menu_panel(
    items: &[&PopupMenuItem],
    selected_idx: Option<usize>,
    open_submenu_id: Option<i32>,
    colors: &MenuColors,
    is_root: bool,
    menu_title: &str,
    cx: &mut Context<EmacsWindowView>,
) -> gpui::Div {
    let mut panel = div()
        .occlude()
        .flex()
        .flex_col()
        .min_w(px(210.0))
        .max_w(px(360.0))
        .p(px(4.0))
        .rounded_md()
        .border_1()
        .border_color(rgb(colors.border))
        .bg(rgb(colors.bg))
        .text_color(rgb(colors.fg))
        .text_sm();

    if is_root && !menu_title.is_empty() {
        panel = panel
            .child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_color(rgb(colors.muted))
                    .child(menu_title.to_string()),
            )
            .child(div().h(px(1.0)).my(px(2.0)).bg(rgb(colors.sep)));
    }

    for (idx, item) in items.iter().enumerate() {
        if item.separator() {
            panel = panel.child(div().h(px(1.0)).my(px(2.0)).bg(rgb(colors.sep)));
            continue;
        }
        if item.title() {
            panel = panel.child(
                div()
                    .px(px(8.0))
                    .py(px(3.0))
                    .text_color(rgb(colors.muted))
                    .child(item.label.clone()),
            );
            continue;
        }

        let enabled = item.enabled();
        let is_submenu = item.submenu();
        let item_id = item.id;
        let highlighted = if is_root {
            selected_idx == Some(idx) || (is_submenu && open_submenu_id == Some(item_id))
        } else {
            false
        };
        let prefix = if item.toggle() {
            if item.selected() { "✓ " } else { "  " }
        } else if item.radio() {
            if item.selected() { "● " } else { "○ " }
        } else {
            ""
        };
        let label_text = format!("{prefix}{}", item.label);
        let suffix_text = if is_submenu {
            "▸".to_string()
        } else {
            item.shortcut.clone()
        };

        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .px(px(8.0))
            .py(px(4.0))
            .rounded_sm()
            .text_color(rgb(if enabled { colors.fg } else { colors.muted }))
            .child(div().child(label_text));

        if !suffix_text.is_empty() {
            row = row.child(
                div()
                    .text_color(rgb(colors.muted))
                    .child(suffix_text),
            );
        }

        if highlighted {
            row = row.bg(rgb(colors.hover_bg));
        }
        if enabled {
            let hover_bg = colors.hover_bg;
            row = row.hover(move |s| s.bg(rgb(hover_bg)));
            row = row.on_mouse_move(cx.listener(move |this, _, _window, cx| {
                if let Some(menu) = this.popup_menu.as_mut() {
                    let mut changed = false;
                    if is_root && menu.selected_idx != Some(idx) {
                        menu.selected_idx = Some(idx);
                        changed = true;
                    }
                    let next_sub = if is_submenu { Some(item_id) } else if is_root { None } else { menu.open_submenu_id };
                    if menu.open_submenu_id != next_sub {
                        menu.open_submenu_id = next_sub;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }
            }));
            row = row.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    if let Some(menu) = this.popup_menu.as_mut() {
                        if is_submenu {
                            menu.open_submenu_id = Some(item_id);
                            cx.notify();
                        } else if item_id >= 0 {
                            let reply = menu.reply.clone();
                            this.popup_menu = None;
                            resolve_reply(&reply, item_id);
                            cx.notify();
                        }
                    }
                    cx.stop_propagation();
                }),
            );
        }

        panel = panel.child(row);
    }

    panel
}

fn paint_scroll_bars(
    bars: &[ScrollBarState],
    ox: i32,
    oy: i32,
    hovered_id: Option<u32>,
    dragging_id: Option<u32>,
    window: &mut Window,
) {
    for bar in bars {
        if bar.width <= 0 || bar.height <= 0 {
            continue;
        }
        let track_bounds = Bounds::new(
            point(px((bar.x + ox) as f32), px((bar.y + oy) as f32)),
            size(px(bar.width as f32), px(bar.height as f32)),
        );
        window.paint_quad(fill(track_bounds, rgb(bar.bg_rgb)));

        let (thumb_off, thumb_len) = compute_scroll_bar_thumb(bar);
        let pad = 2;
        let thumb_bounds = if bar.horizontal {
            let h = (bar.height - pad * 2).max(2);
            Bounds::new(
                point(
                    px((bar.x + ox + thumb_off) as f32),
                    px((bar.y + oy + pad) as f32),
                ),
                size(px(thumb_len as f32), px(h as f32)),
            )
        } else {
            let w = (bar.width - pad * 2).max(2);
            Bounds::new(
                point(
                    px((bar.x + ox + pad) as f32),
                    px((bar.y + oy + thumb_off) as f32),
                ),
                size(px(w as f32), px(thumb_len as f32)),
            )
        };
        let active = dragging_id == Some(bar.bar_id) || hovered_id == Some(bar.bar_id);
        let mut color = gpui::Hsla::from(rgb(bar.fg_rgb));
        color.a = if active { 0.72 } else { 0.42 };
        window.paint_quad(quad(
            thumb_bounds,
            Corners::all(px(3.0)),
            color,
            Edges::default(),
            transparent_black(),
            BorderStyle::Solid,
        ));
    }
}

impl EntityInputHandler for EmacsWindowView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let utf16_len = self.marked_text.encode_utf16().count();
        let clamped = range.start.min(utf16_len)..range.end.min(utf16_len);
        *adjusted_range = Some(clamped.clone());
        let br = utf16_range_to_byte_range(&self.marked_text, clamped);
        Some(self.marked_text[br].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self.marked_text.encode_utf16().count();
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        (!self.marked_text.is_empty()).then(|| 0..self.marked_text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        if !self.marked_text.is_empty() {
            self.marked_text.clear();
            push_event(GpuiEvent {
                kind: GPUI_EVENT_PREEDIT,
                code: 0,
                window_id: self.window_id,
                ..Default::default()
            });
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if !self.marked_text.is_empty() {
            self.marked_text.clear();
            push_event(GpuiEvent {
                kind: GPUI_EVENT_PREEDIT,
                code: 0,
                window_id: self.window_id,
                ..Default::default()
            });
        }
        if !text.is_empty() {
            let text_id = store_event_text(text.to_string());
            if text_id != 0 {
                push_event(GpuiEvent {
                    kind: GPUI_EVENT_TEXT_COMMIT,
                    code: text_id,
                    window_id: self.window_id,
                    ..Default::default()
                });
            }
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.marked_text = new_text.to_string();
        let code = if new_text.is_empty() {
            0
        } else {
            store_event_text(self.marked_text.clone())
        };
        push_event(GpuiEvent {
            kind: GPUI_EVENT_PREEDIT,
            code,
            window_id: self.window_id,
            ..Default::default()
        });
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(
            point(
                element_bounds.origin.x + self.ime_cursor_rect.origin.x,
                element_bounds.origin.y + self.ime_cursor_rect.origin.y,
            ),
            self.ime_cursor_rect.size,
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.marked_text.encode_utf16().count())
    }
}

fn push_mouse_button_event(
    window_id: u64,
    button: MouseButton,
    x: i32,
    y: i32,
    modifiers: &Modifiers,
    pressed: bool,
) {
    push_event(GpuiEvent {
        kind: GPUI_EVENT_MOUSE_BUTTON,
        code: mouse_button_to_emacs(button),
        modifiers: modifiers_to_bits(modifiers),
        focused: u8::from(pressed),
        window_id,
        width: x,
        height: y,
        ..Default::default()
    });
}

impl Render for EmacsWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_id = self.window_id;
        let ops = self.scene.ops.clone();
        let top_scroll_bars = self.scroll_bars.clone();
        let hovered_sb = self.hovered_scroll_bar;
        let dragging_sb = self.active_scroll_drag.map(|d| d.bar_id);
        let child_snapshots: Vec<(
            i32,
            i32,
            i32,
            i32,
            u32,
            u32,
            i32,
            std::rc::Rc<Vec<SceneOp>>,
            Vec<ScrollBarState>,
        )> = self
            .child_frames
            .iter()
            .filter(|c| c.visible && c.width > 0 && c.height > 0)
            .map(|c| {
                (
                    c.x,
                    c.y,
                    c.width,
                    c.height,
                    c.bg_rgb,
                    c.border_rgb,
                    c.border_width,
                    c.scene.ops.clone(),
                    c.scroll_bars.clone(),
                )
            })
            .collect();

        let sf = window.scale_factor();
        if (sf - self.last_scale_factor).abs() > 0.001 {
            self.last_scale_factor = sf;
            update_window_scale(window_id, window, cx);
            push_event(GpuiEvent {
                kind: GPUI_EVENT_SCALE_CHANGED,
                window_id,
                delta_x: f64::from(sf),
                ..Default::default()
            });
        }

        let input_focus = self.focus_handle.clone();
        let entity = cx.entity().clone();
        let glyph_cache = self.glyph_cache.clone();
        let effective_cursor = self.hovered_child_cursor.unwrap_or(self.cursor_style);

        let mut root = div()
            .id(("emacs-gpui-frame", window_id))
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(self.bg_rgb))
            .cursor(effective_cursor)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let paint_start = Instant::now();
                        window.handle_input(
                            &input_focus,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                        let mut cache = glyph_cache.borrow_mut();
                        let mut total_ops = ops.len() as u64;
                        paint_scene_offset(&ops, 0, 0, None, &mut cache, window);
                        paint_scroll_bars(
                            &top_scroll_bars,
                            0,
                            0,
                            hovered_sb,
                            dragging_sb,
                            window,
                        );
                        for (cx_pos, cy_pos, cw, ch, cbg, cborder_rgb, cborder_w, cops, csbs) in
                            &child_snapshots
                        {
                            total_ops = total_ops.saturating_add(cops.len() as u64);
                            let child_bounds = Bounds::new(
                                point(px(*cx_pos as f32), px(*cy_pos as f32)),
                                size(px(*cw as f32), px(*ch as f32)),
                            );
                            window.paint_quad(fill(child_bounds, rgb(*cbg)));
                            paint_scene_offset(
                                cops,
                                *cx_pos,
                                *cy_pos,
                                Some(ClipRect {
                                    x: *cx_pos,
                                    y: *cy_pos,
                                    w: *cw,
                                    h: *ch,
                                }),
                                &mut cache,
                                window,
                            );
                            paint_scroll_bars(
                                csbs,
                                *cx_pos,
                                *cy_pos,
                                hovered_sb,
                                dragging_sb,
                                window,
                            );
                            if *cborder_w > 0 {
                                window.paint_quad(quad(
                                    child_bounds,
                                    Corners::default(),
                                    transparent_black(),
                                    Edges::all(px(*cborder_w as f32)),
                                    rgb(*cborder_rgb),
                                    BorderStyle::Solid,
                                ));
                            }
                        }
                        if let Some(rt) = runtime()
                            && let Ok(mut tracker) = rt.frame_stats.lock()
                        {
                            tracker.record_paint(
                                paint_start.elapsed().as_micros() as u64,
                                total_ops,
                                cache.stats(),
                            );
                        }
                    },
                )
                .size_full(),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                if this.handle_modal_key(
                    event.keystroke.key.as_str(),
                    event.keystroke.modifiers.control,
                    cx,
                ) {
                    cx.stop_propagation();
                    return;
                }
                if let Some((code, modifiers, is_non_ascii)) = translate_keystroke(&event.keystroke)
                {
                    push_event(GpuiEvent {
                        kind: GPUI_EVENT_KEY,
                        code,
                        modifiers,
                        is_non_ascii,
                        window_id,
                        ..Default::default()
                    });
                    cx.stop_propagation();
                }
            }))
            .on_any_mouse_down(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                if !this.no_accept_focus && !this.focus_handle.is_focused(window) {
                    window.focus(&this.focus_handle, cx);
                }
                let (target_id, x, y, _) = this.hit_test(event.position);
                if event.button == MouseButton::Left
                    && let Some((bar_id, horiz, part, px_x, px_y, grab_offset)) = this
                        .scroll_bars_for(target_id)
                        .iter()
                        .find_map(|bar| {
                            hit_test_scroll_bar(bar, x, y).map(|hit| match hit {
                                ScrollBarHit::Thumb { grab_offset } => {
                                    let axis = if bar.horizontal { x } else { y };
                                    let (new_pos, denom) =
                                        scroll_bar_drag_position(bar, axis, grab_offset);
                                    (
                                        bar.bar_id,
                                        bar.horizontal,
                                        GPUI_SB_HANDLE,
                                        new_pos,
                                        denom,
                                        Some(grab_offset),
                                    )
                                }
                                ScrollBarHit::AboveOrBefore => (
                                    bar.bar_id,
                                    bar.horizontal,
                                    GPUI_SB_ABOVE_BEFORE,
                                    0,
                                    0,
                                    None,
                                ),
                                ScrollBarHit::BelowOrAfter => (
                                    bar.bar_id,
                                    bar.horizontal,
                                    GPUI_SB_BELOW_AFTER,
                                    0,
                                    0,
                                    None,
                                ),
                            })
                        })
                {
                    if let Some(grab_offset) = grab_offset {
                        this.active_scroll_drag = Some(ActiveScrollDrag {
                            target_window_id: target_id,
                            bar_id,
                            grab_offset,
                        });
                        cx.notify();
                    }
                    push_event(GpuiEvent {
                        kind: GPUI_EVENT_SCROLL_BAR,
                        code: bar_id,
                        modifiers: u32::from(part),
                        focused: u8::from(horiz),
                        window_id: target_id,
                        width: px_x,
                        height: px_y,
                        ..Default::default()
                    });
                    return;
                }
                push_mouse_button_event(
                    target_id,
                    event.button,
                    x,
                    y,
                    &event.modifiers,
                    true,
                );
            }))
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                if cx.has_active_drag() {
                    return;
                }
                if let Some(drag) = this.active_scroll_drag {
                    let (ox, oy) = this.frame_origin(drag.target_window_id);
                    let lx = f32::from(event.position.x).round() as i32 - ox;
                    let ly = f32::from(event.position.y).round() as i32 - oy;
                    if let Some(bar) = this
                        .scroll_bars_for(drag.target_window_id)
                        .iter()
                        .find(|b| b.bar_id == drag.bar_id)
                    {
                        let axis = if bar.horizontal { lx } else { ly };
                        let (new_pos, denom) =
                            scroll_bar_drag_position(bar, axis, drag.grab_offset);
                        push_event(GpuiEvent {
                            kind: GPUI_EVENT_SCROLL_BAR,
                            code: bar.bar_id,
                            modifiers: u32::from(GPUI_SB_HANDLE),
                            focused: u8::from(bar.horizontal),
                            window_id: drag.target_window_id,
                            width: new_pos,
                            height: denom,
                            ..Default::default()
                        });
                    }
                    return;
                }
                let (target_id, x, y, child_cursor) = this.hit_test(event.position);
                let hovered_sb = this
                    .scroll_bars_for(target_id)
                    .iter()
                    .find(|bar| hit_test_scroll_bar(bar, x, y).is_some())
                    .map(|bar| bar.bar_id);
                let effective_child_cursor = if hovered_sb.is_some() {
                    Some(CursorStyle::Arrow)
                } else {
                    child_cursor
                };
                if effective_child_cursor != this.hovered_child_cursor
                    || hovered_sb != this.hovered_scroll_bar
                {
                    this.hovered_child_cursor = effective_child_cursor;
                    this.hovered_scroll_bar = hovered_sb;
                    cx.notify();
                }
                push_event(GpuiEvent {
                    kind: GPUI_EVENT_MOUSE_MOVE,
                    modifiers: modifiers_to_bits(&event.modifiers),
                    window_id: target_id,
                    width: x,
                    height: y,
                    ..Default::default()
                });
            }))
            .on_drop::<ExternalPaths>(cx.listener(
                move |this, paths: &ExternalPaths, window, _cx| {
                    if let Some(encoded) = encode_drop_paths(paths.paths()) {
                        let text_id = store_event_text(encoded);
                        if text_id != 0 {
                            let (target_id, x, y, _) = this.hit_test(window.mouse_position());
                            push_event(GpuiEvent {
                                kind: GPUI_EVENT_DROP_FILES,
                                code: text_id,
                                modifiers: modifiers_to_bits(&window.modifiers()),
                                window_id: target_id,
                                width: x,
                                height: y,
                                ..Default::default()
                            });
                        }
                    }
                },
            ))
            .on_mouse_exit(cx.listener(move |this, _event, _window, cx| {
                if this.hovered_child_cursor.take().is_some() {
                    cx.notify();
                }
                push_event(GpuiEvent {
                    kind: GPUI_EVENT_MOUSE_EXIT,
                    window_id,
                    ..Default::default()
                });
            }))
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _window, _cx| {
                let (target_id, x, y, _) = this.hit_test(event.position);
                let (scroll_precise, dx, dy) = match event.delta {
                    ScrollDelta::Pixels(p) => {
                        (1u8, f64::from(f32::from(p.x)), f64::from(f32::from(p.y)))
                    }
                    ScrollDelta::Lines(l) => (0u8, f64::from(l.x), f64::from(l.y)),
                };
                if dx != 0.0 || dy != 0.0 {
                    push_event(GpuiEvent {
                        kind: GPUI_EVENT_SCROLL,
                        modifiers: modifiers_to_bits(&event.modifiers),
                        scroll_precise,
                        window_id: target_id,
                        width: x,
                        height: y,
                        delta_x: dx,
                        delta_y: dy,
                        ..Default::default()
                    });
                }
                if event.touch_phase == TouchPhase::Ended {
                    push_event(GpuiEvent {
                        kind: GPUI_EVENT_TOUCH_END,
                        window_id: target_id,
                        width: x,
                        height: y,
                        ..Default::default()
                    });
                }
            }));

        for button in [
            MouseButton::Left,
            MouseButton::Middle,
            MouseButton::Right,
            MouseButton::Navigate(NavigationDirection::Back),
            MouseButton::Navigate(NavigationDirection::Forward),
        ] {
            root = root.on_mouse_up(
                button,
                cx.listener(move |this, event: &MouseUpEvent, _window, cx| {
                    if this.handle_scroll_bar_mouse_up(event.button, cx) {
                        return;
                    }
                    let (target_id, x, y, _) = this.hit_test(event.position);
                    push_mouse_button_event(
                        target_id,
                        event.button,
                        x,
                        y,
                        &event.modifiers,
                        false,
                    );
                }),
            );
        }
        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            root = root.on_mouse_up_out(
                button,
                cx.listener(move |this, event: &MouseUpEvent, _window, cx| {
                    if this.handle_scroll_bar_mouse_up(event.button, cx) {
                        return;
                    }
                    let (target_id, x, y, _) = this.hit_test(event.position);
                    push_mouse_button_event(
                        target_id,
                        event.button,
                        x,
                        y,
                        &event.modifiers,
                        false,
                    );
                }),
            );
        }

        if let Some(menu) = self.popup_menu.as_ref() {
            let colors = modal_colors(self.last_dark.unwrap_or(false));
            let root_items = children_for_parent(&menu.items, -1);
            let root_panel = render_menu_panel(
                &root_items,
                menu.selected_idx,
                menu.open_submenu_id,
                &colors,
                true,
                &menu.title,
                cx,
            );
            let mut container = div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(4.0))
                .on_mouse_down_out(cx.listener(move |this, _, _window, cx| {
                    if let Some(m) = this.popup_menu.take() {
                        resolve_reply(&m.reply, -1);
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
                .child(root_panel);

            if let Some(sub_id) = menu.open_submenu_id {
                let sub_items = children_for_parent(&menu.items, sub_id);
                if !sub_items.is_empty() {
                    let sub_panel = render_menu_panel(
                        &sub_items,
                        None,
                        None,
                        &colors,
                        false,
                        "",
                        cx,
                    );
                    container = container.child(sub_panel);
                }
            }

            let pos = point(px(menu.x as f32), px(menu.y as f32));
            root = root.child(
                deferred(
                    anchored()
                        .position(pos)
                        .snap_to_window_with_margin(px(8.0))
                        .child(container),
                )
                .with_priority(10),
            );
        }

        if let Some(dialog) = self.dialog.as_ref() {
            let colors = modal_colors(self.last_dark.unwrap_or(false));
            let mut btn_row = div().flex().flex_row().justify_end().gap(px(8.0));
            for (idx, btn) in dialog.buttons.iter().enumerate() {
                let btn_id = btn.id;
                let enabled = btn.enabled();
                let selected = idx == dialog.selected_idx;
                let hover_bg = colors.hover_bg;
                let mut button_el = div()
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(colors.border))
                    .text_color(rgb(if enabled { colors.fg } else { colors.muted }))
                    .child(btn.label.clone());
                if selected {
                    button_el = button_el.bg(rgb(colors.hover_bg));
                }
                if enabled {
                    button_el = button_el.hover(move |s| s.bg(rgb(hover_bg)));
                    button_el = button_el.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            if let Some(d) = this.dialog.take() {
                                resolve_reply(&d.reply, btn_id);
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }),
                    );
                }
                btn_row = btn_row.child(button_el);
            }

            let card = div()
                .occlude()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .min_w(px(280.0))
                .max_w(px(460.0))
                .p(px(16.0))
                .rounded_md()
                .border_1()
                .border_color(rgb(colors.border))
                .bg(rgb(colors.bg))
                .text_color(rgb(colors.fg))
                .text_sm()
                .child(div().text_color(rgb(colors.muted)).child(dialog.header.clone()))
                .child(div().child(dialog.message.clone()))
                .child(btn_row);

            root = root.child(
                deferred(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(card),
                )
                .with_priority(20),
            );
        }

        root
    }
}

fn modifier_bits(keystroke: &Keystroke) -> u32 {
    modifiers_to_bits(&keystroke.modifiers)
}

fn named_keysym(name: &str) -> Option<u32> {
    match name {
        "backspace" => Some(0xff08),
        "tab" => Some(0xff09),
        "backtab" => Some(0xfe20),
        "enter" | "return" => Some(0xff0d),
        "pause" => Some(0xff13),
        "scrolllock" => Some(0xff14),
        "escape" => Some(0xff1b),
        "print" => Some(0xff61),
        "insert" => Some(0xff63),
        "menu" => Some(0xff67),
        "delete" => Some(0xffff),
        "home" => Some(0xff50),
        "left" => Some(0xff51),
        "up" => Some(0xff52),
        "right" => Some(0xff53),
        "down" => Some(0xff54),
        "pageup" => Some(0xff55),
        "pagedown" => Some(0xff56),
        "end" => Some(0xff57),
        "f1" => Some(0xffbe),
        "f2" => Some(0xffbf),
        "f3" => Some(0xffc0),
        "f4" => Some(0xffc1),
        "f5" => Some(0xffc2),
        "f6" => Some(0xffc3),
        "f7" => Some(0xffc4),
        "f8" => Some(0xffc5),
        "f9" => Some(0xffc6),
        "f10" => Some(0xffc7),
        "f11" => Some(0xffc8),
        "f12" => Some(0xffc9),
        "f13" => Some(0xffca),
        "f14" => Some(0xffcb),
        "f15" => Some(0xffcc),
        "f16" => Some(0xffcd),
        "f17" => Some(0xffce),
        "f18" => Some(0xffcf),
        "f19" => Some(0xffd0),
        "f20" => Some(0xffd1),
        _ => None,
    }
}

fn single_char(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let ch = chars.next()?;
    if chars.next().is_none() {
        Some(ch)
    } else {
        None
    }
}

/// Translate a GPUI `Keystroke` into `(code, modifiers, is_non_ascii)` for Emacs.
pub fn translate_keystroke(keystroke: &Keystroke) -> Option<(u32, u32, u8)> {
    let key = keystroke.key.as_str();
    let mods = modifier_bits(keystroke);

    if let Some(sym) = named_keysym(key) {
        return Some((sym, mods, 1));
    }

    if key == "space" {
        return Some((0x20, mods, 0));
    }

    let has_non_shift_mod =
        keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

    if !has_non_shift_mod {
        if let Some(ch) = keystroke.key_char.as_deref().and_then(single_char)
            && (ch as u32) >= 0x20
        {
            return Some((ch as u32, 0, 0));
        }
        if let Some(ch) = single_char(key) {
            let resolved = if keystroke.modifiers.shift && ch.is_ascii_lowercase() {
                ch.to_ascii_uppercase()
            } else {
                ch
            };
            return Some((resolved as u32, 0, 0));
        }
        return None;
    }

    if !keystroke.modifiers.control
        && let Some(ch) = keystroke.key_char.as_deref().and_then(single_char)
        && (ch as u32) >= 0x20
    {
        let mut clean_mods = mods;
        if single_char(key).is_some_and(|k| k != ch) {
            clean_mods &= !GPUI_MOD_SHIFT;
        }
        return Some((ch as u32, clean_mods, 0));
    }

    if let Some(ch) = single_char(key) {
        return Some((ch as u32, mods, 0));
    }

    None
}

fn resolve_top_parent(child_to_parent: &HashMap<u64, u64>, mut id: u64) -> u64 {
    let mut depth = 0;
    while let Some(&parent) = child_to_parent.get(&id) {
        if parent == id || depth > 32 {
            break;
        }
        id = parent;
        depth += 1;
    }
    id
}

async fn handle_commands(
    cmd_rx: async_channel::Receiver<GpuiCommand>,
    cx: &mut AsyncApp,
) {
    let mut windows: HashMap<u64, WindowHandle<EmacsWindowView>> = HashMap::new();
    let mut child_to_parent: HashMap<u64, u64> = HashMap::new();
    let mut last_menu_bar: Option<(u64, Vec<PopupMenuItem>)> = None;
    let mut pending = PendingWindowOps::default();
    let mut inbox: VecDeque<GpuiCommand> = VecDeque::new();

    loop {
        let cmd = if let Some(cmd) = inbox.pop_front() {
            cmd
        } else {
            match cmd_rx.recv().await {
                Ok(cmd) => cmd,
                Err(_) => break,
            }
        };
        let Some(cmd) = pending.route(cmd) else {
            continue;
        };
        match cmd {
            GpuiCommand::CreateWindow {
                window_id,
                x,
                y,
                width,
                height,
                title,
                bg_rgb,
                border_rgb,
                border_width,
                parent_window_id,
                undecorated,
                no_accept_focus,
                no_focus_on_map,
                visible,
                z_group,
                override_redirect,
            } => {
                if parent_window_id != 0 {
                    let top_id = resolve_top_parent(&child_to_parent, parent_window_id);
                    if let Some(handle) = windows.get(&top_id) {
                        let parent_sf = runtime()
                            .and_then(|rt| {
                                rt.window_scales
                                    .lock()
                                    .ok()
                                    .and_then(|m| m.get(&top_id).copied())
                            })
                            .unwrap_or(1.0);
                        if let Some(rt) = runtime()
                            && let Ok(mut scales) = rt.window_scales.lock()
                        {
                            scales.insert(window_id, parent_sf);
                        }
                        let _ = handle.update(cx, |view, _, cx| {
                            view.child_frames.push(ChildFrameState {
                                window_id,
                                x,
                                y,
                                width: width.max(1),
                                height: height.max(1),
                                bg_rgb,
                                border_rgb,
                                border_width: border_width.max(0),
                                visible,
                                z_group,
                                cursor_style: CursorStyle::Arrow,
                                scene: WindowScene::default(),
                                scroll_bars: Vec::new(),
                            });
                            view.sort_children();
                            cx.notify();
                        });
                        child_to_parent.insert(window_id, top_id);
                        if (parent_sf - 1.0).abs() > 0.001 {
                            push_event(GpuiEvent {
                                kind: GPUI_EVENT_SCALE_CHANGED,
                                window_id,
                                delta_x: parent_sf,
                                ..Default::default()
                            });
                        }
                        let queued = pending.finish_create(window_id);
                        for cmd in queued.into_iter().rev() {
                            inbox.push_front(cmd);
                        }
                    } else {
                        push_event(GpuiEvent {
                            kind: GPUI_EVENT_CLOSE,
                            window_id,
                            ..Default::default()
                        });
                    }
                    continue;
                }

                let initial_w = width.max(100);
                let initial_h = height.max(80);
                let w = initial_w as f32;
                let h = initial_h as f32;
                let title_str: gpui::SharedString = title.into();
                let kind = if override_redirect || z_group > 0 {
                    WindowKind::Floating
                } else {
                    WindowKind::Normal
                };
                let window_decorations = Some(if undecorated {
                    WindowDecorations::Client
                } else {
                    WindowDecorations::Server
                });
                let titlebar = if undecorated {
                    None
                } else {
                    Some(TitlebarOptions {
                        title: Some(title_str),
                        ..Default::default()
                    })
                };
                let (can_focus, should_activate, focus_on_open) =
                    initial_focus_policy(no_accept_focus, no_focus_on_map, visible);

                let open_task = cx.update(|cx| {
                    let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            titlebar,
                            focus: should_activate,
                            show: visible,
                            kind,
                            app_id: Some("emacs".to_string()),
                            window_decorations,
                            ..Default::default()
                        },
                        move |window, cx| {
                            window.on_window_should_close(cx, move |window, cx| {
                                if let Some(Some(view)) = window.root::<EmacsWindowView>() {
                                    view.update(cx, |view, cx| {
                                        if view.cancel_modal() {
                                            cx.notify();
                                        }
                                    });
                                }
                                push_event(GpuiEvent {
                                    kind: GPUI_EVENT_CLOSE,
                                    window_id,
                                    ..Default::default()
                                });
                                false
                            });

                            let focus_handle = cx.focus_handle();
                            if can_focus {
                                window.focus(&focus_handle, cx);
                            }
                            let initial_sf = window.scale_factor();
                            let initial_dark = appearance_is_dark(window.appearance());
                            if let Some(rt) = runtime() {
                                rt.is_dark.store(initial_dark, Ordering::Relaxed);
                            }
                            update_window_scale(window_id, window, cx);
                            refresh_monitors(cx);
                            if (initial_sf - 1.0).abs() > 0.001 {
                                push_event(GpuiEvent {
                                    kind: GPUI_EVENT_SCALE_CHANGED,
                                    window_id,
                                    delta_x: f64::from(initial_sf),
                                    ..Default::default()
                                });
                            }

                            cx.new(|cx| {
                                let bounds_sub = cx.observe_window_bounds(
                                    window,
                                    move |view: &mut EmacsWindowView, window, cx| {
                                        update_window_scale(window_id, window, cx);
                                        refresh_monitors(cx);
                                        let sz = window.viewport_size();
                                        let w = f32::from(sz.width).round() as i32;
                                        let h = f32::from(sz.height).round() as i32;
                                        if w > 0 && h > 0 {
                                            view.size_state.on_bounds_observed(w, h);
                                            push_event(GpuiEvent {
                                                kind: GPUI_EVENT_RESIZE,
                                                window_id,
                                                width: w,
                                                height: h,
                                                ..Default::default()
                                            });
                                        }
                                    },
                                );
                                let active_sub = cx.observe_window_activation(
                                    window,
                                    move |view: &mut EmacsWindowView, window, cx| {
                                        let active = window.is_window_active();
                                        if active
                                            && !view.no_accept_focus
                                            && !view.focus_handle.is_focused(window)
                                        {
                                            window.focus(&view.focus_handle, cx);
                                        }
                                        push_event(GpuiEvent {
                                            kind: GPUI_EVENT_FOCUS,
                                            window_id,
                                            focused: u8::from(active),
                                            ..Default::default()
                                        });
                                    },
                                );
                                // `gpui_platform_linux` holds a mutable RefCell borrow while
                                // invoking appearance observers; only push an event here.
                                let appearance_sub = cx.observe_window_appearance(
                                    window,
                                    move |view: &mut EmacsWindowView, window, _cx| {
                                        let dark = appearance_is_dark(window.appearance());
                                        if view.last_dark != Some(dark) {
                                            view.last_dark = Some(dark);
                                            if let Some(rt) = runtime() {
                                                rt.is_dark.store(dark, Ordering::Relaxed);
                                            }
                                            push_event(GpuiEvent {
                                                kind: GPUI_EVENT_APPEARANCE,
                                                window_id,
                                                focused: u8::from(dark),
                                                ..Default::default()
                                            });
                                        }
                                    },
                                );

                                EmacsWindowView {
                                    window_id,
                                    bg_rgb,
                                    cursor_style: CursorStyle::Arrow,
                                    hovered_child_cursor: None,
                                    last_scale_factor: initial_sf,
                                    last_dark: Some(initial_dark),
                                    no_accept_focus,
                                    no_focus_on_map,
                                    size_state: TopLevelSizeState::new(initial_w, initial_h),
                                    marked_text: String::new(),
                                    ime_cursor_rect: Bounds::new(
                                        point(px(0.0), px(0.0)),
                                        size(px(8.0), px(18.0)),
                                    ),
                                    focus_handle,
                                    scene: WindowScene::default(),
                                    glyph_cache: Rc::new(RefCell::new(GlyphRunCache::default())),
                                    child_frames: Vec::new(),
                                    scroll_bars: Vec::new(),
                                    hovered_scroll_bar: None,
                                    active_scroll_drag: None,
                                    popup_menu: None,
                                    dialog: None,
                                    _subscriptions: vec![bounds_sub, active_sub, appearance_sub],
                                }
                            })
                        },
                    )
                });
                let Some(rt) = runtime() else {
                    continue;
                };
                let cmd_tx = rt.cmd_tx.clone();
                pending.begin_create(window_id);
                cx.spawn(async move |_cx| {
                    let handle = open_task.await.ok();
                    let _ = cmd_tx
                        .send(GpuiCommand::WindowOpened {
                            window_id,
                            handle,
                            focus_on_open,
                        })
                        .await;
                })
                .detach();
            }
            GpuiCommand::WindowOpened {
                window_id,
                handle,
                focus_on_open,
            } => {
                if let Some(handle) = handle {
                    windows.insert(window_id, handle);
                    if focus_on_open {
                        let _ = cx.update(|cx| cx.activate(true));
                        push_event(GpuiEvent {
                            kind: GPUI_EVENT_FOCUS,
                            window_id,
                            focused: 1,
                            ..Default::default()
                        });
                    }
                    let queued = pending.finish_create(window_id);
                    for cmd in queued.into_iter().rev() {
                        inbox.push_front(cmd);
                    }
                } else {
                    for cmd in pending.abort_create(window_id) {
                        resolve_failed_command(cmd);
                    }
                    push_event(GpuiEvent {
                        kind: GPUI_EVENT_CLOSE,
                        window_id,
                        ..Default::default()
                    });
                }
            }
            GpuiCommand::DestroyWindow { window_id } => {
                if let Some(rt) = runtime()
                    && let Ok(mut scales) = rt.window_scales.lock()
                {
                    scales.remove(&window_id);
                }
                if let Some(top_id) = child_to_parent.remove(&window_id) {
                    if let Some(handle) = windows.get(&top_id) {
                        let _ = handle.update(cx, |view, _, cx| {
                            view.child_frames.retain(|c| c.window_id != window_id);
                            cx.notify();
                        });
                    }
                } else if let Some(handle) = windows.remove(&window_id) {
                    child_to_parent.retain(|_, &mut p| p != window_id);
                    let _ = handle.update(cx, |view, window, _| {
                        view.cancel_modal();
                        window.remove_window();
                    });
                }
            }
            GpuiCommand::SetTitle { window_id, title } => {
                if let Some(handle) = windows.get(&window_id) {
                    let _ = handle.update(cx, |_, window, _| {
                        window.set_window_title(&title);
                    });
                }
            }
            GpuiCommand::SetBackground { window_id, bg_rgb } => {
                if let Some(handle) = windows.get(&window_id) {
                    let _ = handle.update(cx, |view, _, cx| {
                        view.bg_rgb = bg_rgb;
                        cx.notify();
                    });
                } else if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            child.bg_rgb = bg_rgb;
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::ResizeWindow {
                window_id,
                width,
                height,
            } => {
                if let Some(handle) = windows.get(&window_id) {
                    let _ = handle.update(cx, |view, window, _| {
                        let sz = window.viewport_size();
                        let vp_w = f32::from(sz.width).round() as i32;
                        let vp_h = f32::from(sz.height).round() as i32;
                        match view.size_state.plan_resize(
                            width,
                            height,
                            vp_w,
                            vp_h,
                            window.is_maximized() || window.is_fullscreen(),
                        ) {
                            TopLevelResizeAction::ResizeNative(tw, th) => {
                                window.resize(size(px(tw as f32), px(th as f32)));
                            }
                            TopLevelResizeAction::ResyncEmacs(rw, rh) => {
                                push_event(GpuiEvent {
                                    kind: GPUI_EVENT_RESIZE,
                                    window_id,
                                    width: rw,
                                    height: rh,
                                    ..Default::default()
                                });
                            }
                            TopLevelResizeAction::Noop => {}
                        }
                    });
                } else if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            child.width = width.max(1);
                            child.height = height.max(1);
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::SetPosition { window_id, x, y } => {
                if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            child.x = x;
                            child.y = y;
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::SetVisible { window_id, visible } => {
                if let Some(handle) = windows.get(&window_id) {
                    if visible {
                        let _ = handle.update(cx, |view, window, cx| {
                            if !view.no_accept_focus && !view.focus_handle.is_focused(window) {
                                window.focus(&view.focus_handle, cx);
                            }
                            if !view.no_accept_focus && !view.no_focus_on_map {
                                window.activate_window();
                                cx.activate(true);
                            }
                        });
                    }
                } else if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            child.visible = visible;
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::IconifyWindow { window_id } => {
                if let Some(handle) = windows.get(&window_id) {
                    let _ = handle.update(cx, |_, window, _| {
                        window.minimize_window();
                    });
                } else if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            child.visible = false;
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::SetDecorations {
                window_id,
                undecorated,
            } => {
                if let Some(handle) = windows.get(&window_id) {
                    let dec = if undecorated {
                        WindowDecorations::Client
                    } else {
                        WindowDecorations::Server
                    };
                    let _ = handle.update(cx, |_, window, _| {
                        window.request_decorations(dec);
                    });
                }
            }
            GpuiCommand::RaiseLower { window_id, raise } => {
                if let Some(handle) = windows.get(&window_id) {
                    if raise {
                        let _ = handle.update(cx, |_, window, _| {
                            window.activate_window();
                        });
                    }
                } else if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(idx) =
                            view.child_frames.iter().position(|c| c.window_id == window_id)
                        {
                            let child = view.child_frames.remove(idx);
                            if raise {
                                view.child_frames.push(child);
                            } else {
                                view.child_frames.insert(0, child);
                            }
                            view.sort_children();
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::SetZGroup { window_id, z_group } => {
                if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            child.z_group = z_group;
                            view.sort_children();
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::SetBorder {
                window_id,
                border_width,
                border_rgb,
            } => {
                if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            child.border_width = border_width.max(0);
                            child.border_rgb = border_rgb;
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::ReparentWindow {
                window_id,
                new_parent_window_id,
                x,
                y,
            } => {
                if new_parent_window_id != 0
                    && let Some(&old_top) = child_to_parent.get(&window_id)
                {
                    let new_top = resolve_top_parent(&child_to_parent, new_parent_window_id);
                    if old_top == new_top {
                        if let Some(handle) = windows.get(&old_top) {
                            let _ = handle.update(cx, |view, _, cx| {
                                if let Some(child) =
                                    view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                                {
                                    child.x = x;
                                    child.y = y;
                                    cx.notify();
                                }
                            });
                        }
                    } else if let Some(old_handle) = windows.get(&old_top) {
                        let mut extracted: Option<ChildFrameState> = None;
                        let _ = old_handle.update(cx, |view, _, cx| {
                            if let Some(idx) =
                                view.child_frames.iter().position(|c| c.window_id == window_id)
                            {
                                extracted = Some(view.child_frames.remove(idx));
                                cx.notify();
                            }
                        });
                        if let Some(mut child) = extracted
                            && let Some(new_handle) = windows.get(&new_top)
                        {
                            child.x = x;
                            child.y = y;
                            let _ = new_handle.update(cx, |view, _, cx| {
                                view.child_frames.push(child);
                                view.sort_children();
                                cx.notify();
                            });
                            child_to_parent.insert(window_id, new_top);
                        }
                    }
                }
            }
            GpuiCommand::FocusWindow { window_id } => {
                let target_id = resolve_top_parent(&child_to_parent, window_id);
                if let Some(handle) = windows.get(&target_id) {
                    let _ = handle.update(cx, |view, window, cx| {
                        window.activate_window();
                        window.focus(&view.focus_handle, cx);
                        cx.activate(true);
                    });
                }
            }
            GpuiCommand::SetCursor {
                window_id,
                cursor_style,
            } => {
                let style = cursor_style_from_ffi(cursor_style);
                if let Some(handle) = windows.get(&window_id) {
                    let _ = handle.update(cx, |view, _, cx| {
                        if view.cursor_style != style {
                            view.cursor_style = style;
                            cx.notify();
                        }
                    });
                } else if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            child.cursor_style = style;
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::CommitScene {
                window_id,
                clear_all,
                clear_bg_rgb,
                ops,
            } => {
                let incoming_len = ops.len();
                if let Some(handle) = windows.get(&window_id) {
                    let _ = handle.update(cx, |view, _, cx| {
                        if clear_all {
                            view.bg_rgb = clear_bg_rgb;
                        }
                        let merged = view.scene.apply_commit(clear_all, ops);
                        let scene_len = view.scene.ops.len();
                        if let Some(rt) = runtime() {
                            if clear_all {
                                if let Ok(mut set) = rt.full_redraw_requests.lock() {
                                    set.remove(&window_id);
                                }
                            } else if incoming_len >= 32
                                && scene_len > 1200
                                && scene_len > incoming_len.saturating_mul(2)
                                && let Ok(mut set) = rt.full_redraw_requests.lock()
                            {
                                // Partial redraws leave stale retained ops around;
                                // ask Emacs for a clean full redraw before overdraw
                                // and compaction cost grow further.
                                set.insert(window_id);
                            }
                            if merged > 0
                                && let Ok(mut tracker) = rt.frame_stats.lock()
                            {
                                tracker.record_merge(merged);
                            }
                        }
                        cx.notify();
                    });
                } else if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                        {
                            if clear_all {
                                child.bg_rgb = clear_bg_rgb;
                            }
                            let merged = child.scene.apply_commit(clear_all, ops);
                            if merged > 0
                                && let Some(rt) = runtime()
                                && let Ok(mut tracker) = rt.frame_stats.lock()
                            {
                                tracker.record_merge(merged);
                            }
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::DropImage { image } => {
                let _ = cx.update(|cx| {
                    cx.drop_image(image, None);
                });
            }
            GpuiCommand::SetImeCursorRect {
                window_id,
                x,
                y,
                width,
                height,
            } => {
                if let Some(handle) = windows.get(&window_id) {
                    let rect = Bounds::new(
                        point(px(x as f32), px(y as f32)),
                        size(px(width.max(1) as f32), px(height.max(1) as f32)),
                    );
                    let _ = handle.update(cx, |view, _, _| {
                        view.ime_cursor_rect = rect;
                    });
                }
            }
            GpuiCommand::ClipboardWrite { primary, text } => {
                if let Some(s) = text.as_ref() {
                    let s = s.clone();
                    let _ = cx.update(|cx| {
                        let item = ClipboardItem::new_string(s);
                        if primary {
                            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                            cx.write_to_primary(item);
                            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
                            let _ = item;
                        } else {
                            cx.write_to_clipboard(item);
                        }
                    });
                }
                let observed_after = read_gpui_selection(cx, primary);
                if let Some(rt) = runtime() {
                    let cache = if primary {
                        &rt.primary_cache
                    } else {
                        &rt.clipboard_cache
                    };
                    if let Ok(mut guard) = cache.lock() {
                        guard.record_write(text, observed_after);
                    }
                }
            }
            GpuiCommand::ClipboardRead { primary, reply } => {
                let from_gpui = read_gpui_selection(cx, primary);
                let resolved = if let Some(rt) = runtime() {
                    let cache = if primary {
                        &rt.primary_cache
                    } else {
                        &rt.clipboard_cache
                    };
                    match cache.lock() {
                        Ok(mut guard) => guard.resolve_read(from_gpui),
                        Err(_) => from_gpui,
                    }
                } else {
                    from_gpui
                };

                let (lock, cvar) = &*reply;
                if let Ok(mut guard) = lock.lock() {
                    *guard = Some(resolved);
                    cvar.notify_all();
                }
            }
            GpuiCommand::SetScrollBars { window_id, bars } => {
                if let Some(handle) = windows.get(&window_id) {
                    let _ = handle.update(cx, |view, _, cx| {
                        if view.scroll_bars != bars {
                            view.scroll_bars = bars;
                            cx.notify();
                        }
                    });
                } else if let Some(&top_id) = child_to_parent.get(&window_id)
                    && let Some(handle) = windows.get(&top_id)
                {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Some(child) =
                            view.child_frames.iter_mut().find(|c| c.window_id == window_id)
                            && child.scroll_bars != bars
                        {
                            child.scroll_bars = bars;
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::ShowPopupMenu {
                window_id,
                x,
                y,
                title,
                items,
                reply,
            } => {
                let top_id = resolve_top_parent(&child_to_parent, window_id);
                let Some(handle) = windows.get(&top_id) else {
                    resolve_reply(&reply, -1);
                    continue;
                };
                let (ox, oy) = if top_id != window_id {
                    let mut off = (0, 0);
                    let _ = handle.update(cx, |view, _, _| {
                        off = view.frame_origin(window_id);
                    });
                    off
                } else {
                    (0, 0)
                };
                let first_sel = {
                    let roots = children_for_parent(&items, -1);
                    step_selectable_index(&roots, None, 1)
                };
                let reply_for_install = reply.clone();
                run_modal_install(&reply_for_install, || {
                    handle
                        .update(cx, |view, _, cx| {
                            if let Some(prev) = view.popup_menu.take() {
                                resolve_reply(&prev.reply, -1);
                            }
                            view.popup_menu = Some(PopupMenuState {
                                x: x + ox,
                                y: y + oy,
                                title,
                                items,
                                open_submenu_id: None,
                                selected_idx: first_sel,
                                reply,
                            });
                            cx.notify();
                        })
                        .is_ok()
                });
            }
            GpuiCommand::ShowDialog {
                window_id,
                header,
                message,
                buttons,
                reply,
            } => {
                let top_id = resolve_top_parent(&child_to_parent, window_id);
                let Some(handle) = windows.get(&top_id) else {
                    resolve_reply(&reply, -1);
                    continue;
                };
                let first_enabled = buttons.iter().position(|b| b.enabled()).unwrap_or(0);
                let reply_for_install = reply.clone();
                run_modal_install(&reply_for_install, || {
                    handle
                        .update(cx, |view, _, cx| {
                            if let Some(prev) = view.dialog.take() {
                                resolve_reply(&prev.reply, -1);
                            }
                            if let Some(m) = view.popup_menu.take() {
                                resolve_reply(&m.reply, -1);
                            }
                            view.dialog = Some(DialogState {
                                header,
                                message,
                                buttons,
                                selected_idx: first_enabled,
                                reply,
                            });
                            cx.notify();
                        })
                        .is_ok()
                });
            }
            GpuiCommand::SetMenuBar { window_id, items } => {
                let unchanged = last_menu_bar
                    .as_ref()
                    .is_some_and(|(prev_win, prev_items)| {
                        *prev_win == window_id && *prev_items == items
                    });
                if !unchanged {
                    let menus = build_native_menu_bar(window_id, &items);
                    last_menu_bar = Some((window_id, items));
                    let _ = cx.update(|cx| cx.set_menus(menus));
                }
            }
            GpuiCommand::CancelModal { window_id } => {
                let top_id = resolve_top_parent(&child_to_parent, window_id);
                if let Some(handle) = windows.get(&top_id) {
                    let _ = handle.update(cx, |view, _, cx| {
                        if view.cancel_modal() {
                            cx.notify();
                        }
                    });
                }
            }
            GpuiCommand::SetTextRenderingMode(mode) => {
                let trm = match mode {
                    1 => gpui::TextRenderingMode::Subpixel,
                    2 => gpui::TextRenderingMode::Grayscale,
                    _ => gpui::TextRenderingMode::PlatformDefault,
                };
                let _ = cx.update(|cx| {
                    cx.set_text_rendering_mode(trm);
                    cx.refresh_windows();
                });
            }
            GpuiCommand::Shutdown => {
                for (_, cmds) in pending.queued.drain() {
                    for cmd in cmds {
                        resolve_failed_command(cmd);
                    }
                }
                pending.creating.clear();
                for (_, handle) in windows.drain() {
                    let _ = handle.update(cx, |view, window, _| {
                        view.cancel_modal();
                        window.remove_window();
                    });
                }
                let _ = cx.update(|cx| cx.quit());
                break;
            }
        }
    }
}

fn cstr_to_string(ptr: *const c_char, fallback: &str) -> String {
    if ptr.is_null() {
        return fallback.to_string();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// Minimal ABI version symbol for Phase 0-3 verification.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_abi_version() -> u32 {
    3
}

/// Initialize the GPUI IPC channel and wakeup fd. Returns the non-blocking
/// read descriptor on success, or -1 on error.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_init_ipc() -> c_int {
    match init_runtime() {
        Ok(rt) => rt.wakeup.read_fd(),
        Err(_) => -1,
    }
}

/// Run the GPUI application event loop on the OS main thread.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_run_app() {
    let Ok(rt) = init_runtime() else {
        return;
    };

    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(|cx: &mut App| {
            let _ = rt.text_system.set(cx.text_system().clone());
            cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
            refresh_monitors(cx);

            cx.on_action(|action: &EmacsMenuAction, _cx| {
                push_event(GpuiEvent {
                    kind: GPUI_EVENT_MENU_BAR,
                    code: action.item_id as u32,
                    window_id: action.window_id,
                    ..Default::default()
                });
            });
            cx.on_action(|_: &HideApp, cx| cx.hide());
            cx.on_action(|_: &HideOtherApps, cx| cx.hide_other_apps());
            cx.on_action(|_: &UnhideAllApps, cx| cx.unhide_other_apps());
            cx.on_action(|_: &QuitApp, _cx| {
                push_event(GpuiEvent {
                    kind: GPUI_EVENT_CLOSE,
                    window_id: 0,
                    ..Default::default()
                });
            });
            #[cfg(target_os = "macos")]
            cx.set_menus(build_native_menu_bar(0, &[]));

            let cmd_rx = rt.cmd_rx.lock().ok().and_then(|mut guard| guard.take());
            if let Some(rx) = cmd_rx {
                cx.spawn(async move |cx| {
                    handle_commands(rx, cx).await;
                })
                .detach();
            }

            let (lock, cvar) = &rt.ready;
            if let Ok(mut ready) = lock.lock() {
                *ready = true;
                cvar.notify_all();
            }
        });

    let (lock, cvar) = &rt.exited;
    if let Ok(mut exited) = lock.lock() {
        *exited = true;
        cvar.notify_all();
    }
}

/// Set GPUI's global text rendering mode (0=default, 1=subpixel, 2=grayscale).
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_text_rendering_mode(mode: u32) {
    let Some(rt) = runtime() else {
        return;
    };
    let _ = rt.cmd_tx.send_blocking(GpuiCommand::SetTextRenderingMode(mode));
}

/// Block up to `timeout_ms` waiting for GPUI's `Application::run` loop to start.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_wait_ready(timeout_ms: u32) -> bool {
    let Some(rt) = runtime() else {
        return false;
    };
    let (lock, cvar) = &rt.ready;
    let Ok(mut ready) = lock.lock() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    while !*ready {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        let Ok((guard, timeout)) = cvar.wait_timeout(ready, remaining) else {
            return false;
        };
        ready = guard;
        if timeout.timed_out() && !*ready {
            return false;
        }
    }
    true
}

/// Queue creation of a GPUI window (or embedded child frame) and return its
/// assigned window ID (> 0).
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_create_window_ex(cfg: *const GpuiWindowConfig) -> u64 {
    if cfg.is_null() {
        return 0;
    }
    let Some(rt) = runtime() else {
        return 0;
    };
    let c = unsafe { *cfg };
    let window_id = rt.next_window_id.fetch_add(1, Ordering::Relaxed);
    let title = cstr_to_string(c.title, "Emacs");
    let _ = rt.cmd_tx.send_blocking(GpuiCommand::CreateWindow {
        window_id,
        x: c.x,
        y: c.y,
        width: c.width,
        height: c.height,
        title,
        bg_rgb: c.bg_rgb,
        border_rgb: c.border_rgb,
        border_width: c.border_width,
        parent_window_id: c.parent_window_id,
        undecorated: c.undecorated != 0,
        no_accept_focus: c.no_accept_focus != 0,
        no_focus_on_map: c.no_focus_on_map != 0,
        visible: c.visible != 0,
        z_group: c.z_group,
        override_redirect: c.override_redirect != 0,
    });
    window_id
}

/// Queue creation of a top-level GPUI window and return its assigned window ID (> 0).
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_create_window(
    width: i32,
    height: i32,
    title: *const c_char,
    bg_rgb: u32,
) -> u64 {
    let cfg = GpuiWindowConfig {
        x: 0,
        y: 0,
        width,
        height,
        bg_rgb,
        border_rgb: 0,
        border_width: 0,
        parent_window_id: 0,
        title,
        undecorated: 0,
        no_accept_focus: 0,
        no_focus_on_map: 0,
        visible: 1,
        z_group: 0,
        override_redirect: 0,
        _pad: [0; 2],
    };
    gpui_rust_create_window_ex(&cfg)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_destroy_window(window_id: u64) {
    if let Some(rt) = runtime() {
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::DestroyWindow { window_id });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_window_title(window_id: u64, title: *const c_char) {
    if let Some(rt) = runtime() {
        let title = cstr_to_string(title, "Emacs");
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::SetTitle { window_id, title });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_window_bg(window_id: u64, bg_rgb: u32) {
    if let Some(rt) = runtime() {
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::SetBackground { window_id, bg_rgb });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_resize_window(window_id: u64, width: i32, height: i32) {
    if let Some(rt) = runtime() {
        let _ = rt.cmd_tx.send_blocking(GpuiCommand::ResizeWindow {
            window_id,
            width,
            height,
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_window_position(window_id: u64, x: i32, y: i32) {
    if let Some(rt) = runtime() {
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::SetPosition { window_id, x, y });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_window_visible(window_id: u64, visible: bool) {
    if let Some(rt) = runtime() {
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::SetVisible { window_id, visible });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_iconify_window(window_id: u64) {
    if let Some(rt) = runtime() {
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::IconifyWindow { window_id });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_window_decorations(window_id: u64, undecorated: bool) {
    if let Some(rt) = runtime() {
        let _ = rt.cmd_tx.send_blocking(GpuiCommand::SetDecorations {
            window_id,
            undecorated,
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_raise_lower_window(window_id: u64, raise: bool) {
    if let Some(rt) = runtime() {
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::RaiseLower { window_id, raise });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_window_z_group(window_id: u64, z_group: i8) {
    if let Some(rt) = runtime() {
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::SetZGroup { window_id, z_group });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_window_border(
    window_id: u64,
    border_width: i32,
    border_rgb: u32,
) {
    if let Some(rt) = runtime() {
        let _ = rt.cmd_tx.send_blocking(GpuiCommand::SetBorder {
            window_id,
            border_width,
            border_rgb,
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_reparent_window(
    window_id: u64,
    new_parent_window_id: u64,
    x: i32,
    y: i32,
) {
    if let Some(rt) = runtime() {
        let _ = rt.cmd_tx.send_blocking(GpuiCommand::ReparentWindow {
            window_id,
            new_parent_window_id,
            x,
            y,
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_focus_window(window_id: u64) {
    if let Some(rt) = runtime() {
        let _ = rt
            .cmd_tx
            .send_blocking(GpuiCommand::FocusWindow { window_id });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_window_cursor(window_id: u64, cursor_style: u32) {
    if let Some(rt) = runtime() {
        let _ = rt.cmd_tx.send_blocking(GpuiCommand::SetCursor {
            window_id,
            cursor_style,
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_get_window_scale_factor(window_id: u64) -> f64 {
    let Some(rt) = runtime() else {
        return 1.0;
    };
    rt.window_scales
        .lock()
        .ok()
        .and_then(|map| map.get(&window_id).copied())
        .unwrap_or(1.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_is_dark_appearance() -> bool {
    runtime()
        .map(|rt| rt.is_dark.load(Ordering::Relaxed))
        .unwrap_or(false)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_scroll_bars(
    window_id: u64,
    bars: *const GpuiScrollBarSpec,
    count: usize,
) {
    let Some(rt) = runtime() else {
        return;
    };
    let parsed = if bars.is_null() || count == 0 {
        Vec::new()
    } else {
        let slice = unsafe { std::slice::from_raw_parts(bars, count) };
        slice.iter().copied().map(ScrollBarState::from).collect()
    };
    let _ = rt
        .cmd_tx
        .send_blocking(GpuiCommand::SetScrollBars { window_id, bars: parsed });
}

fn parse_menu_items(items: *const GpuiMenuItemFFI, count: usize) -> Vec<PopupMenuItem> {
    if items.is_null() || count == 0 {
        return Vec::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(items, count) };
    slice
        .iter()
        .map(|it| PopupMenuItem {
            id: it.id,
            parent_id: it.parent_id,
            flags: it.flags,
            label: cstr_to_string(it.label, ""),
            shortcut: cstr_to_string(it.shortcut, ""),
        })
        .collect()
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_show_popup_menu(
    window_id: u64,
    x: i32,
    y: i32,
    title: *const c_char,
    items: *const GpuiMenuItemFFI,
    count: usize,
) -> i32 {
    let Some(rt) = runtime() else {
        return -1;
    };
    let title_str = if title.is_null() {
        String::new()
    } else {
        cstr_to_string(title, "")
    };
    let parsed = parse_menu_items(items, count);
    if parsed.is_empty() {
        return -1;
    }
    let reply = new_modal_reply();
    if rt
        .cmd_tx
        .send_blocking(GpuiCommand::ShowPopupMenu {
            window_id,
            x,
            y,
            title: title_str,
            items: parsed,
            reply: reply.clone(),
        })
        .is_err()
    {
        return -1;
    }
    wait_modal_reply_or_cancel(rt, window_id, &reply)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_menu_bar(
    window_id: u64,
    items: *const GpuiMenuItemFFI,
    count: usize,
) {
    let Some(rt) = runtime() else {
        return;
    };
    let parsed = parse_menu_items(items, count);
    let _ = rt.cmd_tx.send_blocking(GpuiCommand::SetMenuBar {
        window_id,
        items: parsed,
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_show_dialog(
    window_id: u64,
    header: *const c_char,
    message: *const c_char,
    buttons: *const GpuiMenuItemFFI,
    count: usize,
) -> i32 {
    let Some(rt) = runtime() else {
        return -1;
    };
    let header_str = cstr_to_string(header, "Question");
    let message_str = cstr_to_string(message, "");
    let parsed = parse_menu_items(buttons, count);
    if parsed.is_empty() {
        return -1;
    }
    let reply = new_modal_reply();
    if rt
        .cmd_tx
        .send_blocking(GpuiCommand::ShowDialog {
            window_id,
            header: header_str,
            message: message_str,
            buttons: parsed,
            reply: reply.clone(),
        })
        .is_err()
    {
        return -1;
    }
    wait_modal_reply_or_cancel(rt, window_id, &reply)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_get_frame_stats(out: *mut GpuiFrameStats) -> bool {
    if out.is_null() {
        return false;
    }
    let Some(rt) = runtime() else {
        return false;
    };
    let Ok(tracker) = rt.frame_stats.lock() else {
        return false;
    };
    unsafe {
        *out = tracker.stats;
    }
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_take_full_redraw_request(window_id: u64) -> bool {
    let Some(rt) = runtime() else {
        return false;
    };
    rt.full_redraw_requests
        .lock()
        .map(|mut set| set.remove(&window_id))
        .unwrap_or(false)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_get_monitors(
    out_monitors: *mut GpuiMonitorInfo,
    max_count: usize,
) -> usize {
    let Some(rt) = runtime() else {
        return 0;
    };
    let mut list: Vec<GpuiMonitorInfo> = rt
        .monitors
        .lock()
        .ok()
        .map(|cached| cached.iter().map(|m| m.info).collect())
        .unwrap_or_default();

    if list.is_empty() {
        let w = rt.screen_width.load(Ordering::Relaxed).max(640);
        let h = rt.screen_height.load(Ordering::Relaxed).max(480);
        let mut fallback = GpuiMonitorInfo {
            width: w,
            height: h,
            work_width: w,
            work_height: h,
            scale_factor: 1.0,
            is_primary: 1,
            ..Default::default()
        };
        for (dst, &byte) in fallback.name.iter_mut().zip(b"GPUI-0".iter()) {
            *dst = byte as c_char;
        }
        list.push(fallback);
    }

    if out_monitors.is_null() || max_count == 0 {
        return list.len();
    }

    let copy_count = list.len().min(max_count);
    unsafe {
        std::ptr::copy_nonoverlapping(list.as_ptr(), out_monitors, copy_count);
    }
    copy_count
}

/// Pop the next pending event into `out_event`. Returns `false` and drains the
/// wakeup fd when the queue is empty.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_poll_event(out_event: *mut GpuiEvent) -> bool {
    let Some(rt) = runtime() else {
        return false;
    };
    let Ok(mut queue) = rt.events.lock() else {
        return false;
    };
    match queue.pop_front() {
        Some(ev) => {
            drop(queue);
            if !out_event.is_null() {
                unsafe { *out_event = ev };
            }
            true
        }
        None => {
            rt.wakeup.drain();
            false
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_get_screen_size(out_width: *mut i32, out_height: *mut i32) {
    let (w, h) = match runtime() {
        Some(rt) => (
            rt.screen_width.load(Ordering::Relaxed),
            rt.screen_height.load(Ordering::Relaxed),
        ),
        None => (1920, 1080),
    };
    if !out_width.is_null() {
        unsafe { *out_width = w };
    }
    if !out_height.is_null() {
        unsafe { *out_height = h };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_shutdown() {
    let Some(rt) = runtime() else {
        return;
    };
    let _ = rt.cmd_tx.send_blocking(GpuiCommand::Shutdown);
    let (lock, cvar) = &rt.exited;
    if let Ok(mut exited) = lock.lock() {
        let deadline = Instant::now() + Duration::from_millis(500);
        while !*exited {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let Ok((guard, timeout)) = cvar.wait_timeout(exited, remaining) else {
                break;
            };
            exited = guard;
            if timeout.timed_out() {
                break;
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_family_count() -> usize {
    let Some(rt) = runtime() else {
        return 0;
    };
    let Some(ts) = rt.text_system.get() else {
        return 0;
    };
    rt.fonts
        .lock()
        .map(|mut reg| reg.family_count(ts))
        .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_family_name(
    index: usize,
    buf: *mut c_char,
    buf_len: usize,
) -> bool {
    if buf.is_null() || buf_len == 0 {
        return false;
    }
    let Some(rt) = runtime() else {
        return false;
    };
    let Some(ts) = rt.text_system.get() else {
        return false;
    };
    let Ok(mut reg) = rt.fonts.lock() else {
        return false;
    };
    let Some(name) = reg.family_name(ts, index) else {
        return false;
    };
    let bytes = name.as_bytes();
    let copy_len = bytes.len().min(buf_len - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), buf, copy_len);
        *buf.add(copy_len) = 0;
    }
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_list_faces(
    family: *const c_char,
    out_faces: *mut GpuiFontFaceInfo,
    max_faces: usize,
) -> usize {
    if out_faces.is_null() || max_faces == 0 {
        return 0;
    }
    let Some(rt) = runtime() else {
        return 0;
    };
    let Some(ts) = rt.text_system.get() else {
        return 0;
    };
    let requested = cstr_to_string(family, "monospace");
    let Ok(mut reg) = rt.fonts.lock() else {
        return 0;
    };
    let faces = reg.list_faces(ts, &requested);
    let count = faces.len().min(max_faces);
    if count > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(faces.as_ptr(), out_faces, count);
        }
    }
    count
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_open(
    family: *const c_char,
    weight: i32,
    slant: i32,
    pixel_size: f32,
    out: *mut GpuiFontMetrics,
) -> bool {
    if out.is_null() {
        return false;
    }
    let Some(rt) = runtime() else {
        return false;
    };
    let Some(ts) = rt.text_system.get() else {
        return false;
    };
    let requested = cstr_to_string(family, "monospace");
    let Ok(mut reg) = rt.fonts.lock() else {
        return false;
    };
    let Some(metrics) = reg.open_font(ts, &requested, weight, slant, pixel_size) else {
        return false;
    };
    unsafe { *out = metrics };
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_close(font_handle: u32) {
    let Some(rt) = runtime() else {
        return;
    };
    if let Ok(mut reg) = rt.fonts.lock() {
        reg.close_font(font_handle);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_has_char(font_handle: u32, codepoint: u32) -> bool {
    let Some(rt) = runtime() else {
        return false;
    };
    let Some(ts) = rt.text_system.get() else {
        return false;
    };
    rt.fonts
        .lock()
        .map(|mut reg| reg.has_char(ts, font_handle, codepoint))
        .unwrap_or(false)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_family_has_char(family: *const c_char, codepoint: u32) -> i32 {
    if family.is_null() {
        return 0;
    }
    let Some(rt) = runtime() else {
        return 0;
    };
    let Some(ts) = rt.text_system.get() else {
        return 0;
    };
    let Ok(requested) = (unsafe { CStr::from_ptr(family) }).to_str() else {
        return 0;
    };
    let requested = requested.trim();
    if requested.is_empty() {
        return 0;
    }
    let found = rt
        .fonts
        .lock()
        .map(|mut reg| reg.family_has_char(ts, requested, codepoint))
        .unwrap_or(false);
    i32::from(found)
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_match_families(
    family: *const c_char,
    lang: *const c_char,
    required_chars: *const u32,
    required_count: usize,
    any_char: i32,
    out_buf: *mut c_char,
    out_len: usize,
) -> usize {
    if out_buf.is_null() || out_len == 0 {
        return 0;
    }
    let Some(rt) = runtime() else {
        return 0;
    };
    let Some(ts) = rt.text_system.get() else {
        return 0;
    };
    let fam_str = cstr_to_string(family, "");
    let lang_str = cstr_to_string(lang, "");
    let family_opt = if fam_str.is_empty() {
        None
    } else {
        Some(fam_str.as_str())
    };
    let lang_opt = if lang_str.is_empty() {
        None
    } else {
        Some(lang_str.as_str())
    };
    let req_slice = if required_count > 0 && !required_chars.is_null() {
        unsafe { std::slice::from_raw_parts(required_chars, required_count) }
    } else {
        &[]
    };

    let Ok(mut reg) = rt.fonts.lock() else {
        return 0;
    };
    let matched = reg.match_families(ts, family_opt, lang_opt, req_slice, any_char != 0);

    let mut written = 0usize;
    let mut count = 0usize;
    for name in matched {
        let bytes = name.as_bytes();
        if bytes.contains(&0) {
            continue;
        }
        let needed = bytes.len() + 1;
        if written + needed > out_len {
            break;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr().cast::<c_char>(),
                out_buf.add(written),
                bytes.len(),
            );
            *out_buf.add(written + bytes.len()) = 0;
        }
        written += needed;
        count += 1;
    }
    count
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_font_text_extents(
    font_handle: u32,
    codepoints: *const u32,
    count: usize,
    out: *mut GpuiGlyphExtents,
) {
    if out.is_null() {
        return;
    }
    let slice = if count > 0 && !codepoints.is_null() {
        unsafe { std::slice::from_raw_parts(codepoints, count) }
    } else {
        &[]
    };
    let extents = match (runtime(), runtime().and_then(|rt| rt.text_system.get())) {
        (Some(rt), Some(ts)) => rt
            .fonts
            .lock()
            .map(|mut reg| reg.text_extents(ts, font_handle, slice))
            .unwrap_or_default(),
        _ => GpuiGlyphExtents {
            width: (count as i32) * 8,
            lbearing: 0,
            rbearing: (count as i32) * 8,
            ascent: 12,
            descent: 4,
        },
    };
    unsafe { *out = extents };
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_commit_ops(
    window_id: u64,
    clear_all: bool,
    clear_bg_rgb: u32,
    ops_ptr: *const GpuiDrawOp,
    op_count: usize,
    text_ptr: *const u8,
    text_len: usize,
) {
    let Some(rt) = runtime() else {
        return;
    };
    if window_id == 0 {
        return;
    }

    let raw_ops = if op_count > 0 && !ops_ptr.is_null() {
        unsafe { std::slice::from_raw_parts(ops_ptr, op_count) }
    } else {
        &[]
    };
    let text_buf = if text_len > 0 && !text_ptr.is_null() {
        unsafe { std::slice::from_raw_parts(text_ptr, text_len) }
    } else {
        &[]
    };

    let mut scene_ops = Vec::with_capacity(raw_ops.len());
    {
        let mut reg = rt.fonts.lock().ok();
        let text_system = rt.text_system.get();
        for op in raw_ops {
            let clip = if op.has_clip != 0 {
                Some(ClipRect {
                    x: op.clip_x,
                    y: op.clip_y,
                    w: op.clip_w,
                    h: op.clip_h,
                })
            } else {
                None
            };
            match op.kind {
                GPUI_OP_FILL_RECT => scene_ops.push(SceneOp::FillRect {
                    x: op.x,
                    y: op.y,
                    w: op.width,
                    h: op.height,
                    color_rgb: op.color_rgb,
                    clip,
                }),
                GPUI_OP_STROKE_RECT => scene_ops.push(SceneOp::StrokeRect {
                    x: op.x,
                    y: op.y,
                    w: op.width,
                    h: op.height,
                    thickness: op.thickness,
                    color_rgb: op.color_rgb,
                    clip,
                }),
                GPUI_OP_UNDERLINE => scene_ops.push(SceneOp::Underline {
                    x: op.x,
                    y: op.y,
                    w: op.width,
                    thickness: op.thickness,
                    color_rgb: op.color_rgb,
                    wavy: op.wavy != 0,
                    clip,
                }),
                GPUI_OP_TEXT_RUN => {
                    let start = op.text_offset as usize;
                    let end = start.saturating_add(op.text_len as usize);
                    if end > text_buf.len() || start >= end {
                        continue;
                    }
                    let text = sanitize_line_text(&text_buf[start..end]);
                    if text.is_empty() {
                        continue;
                    }
                    match reg
                        .as_deref_mut()
                        .and_then(|r| r.get_paint_font(text_system, op.font_handle, &text))
                    {
                        Some(fonts::PaintFont::Swash {
                            font_handle,
                            face,
                            font_size,
                        }) => scene_ops.push(SceneOp::SwashTextRun {
                            x: op.x,
                            y: op.y,
                            w: op.width,
                            h: op.height,
                            baseline_y: op.baseline_y,
                            color_rgb: op.color_rgb,
                            font_handle,
                            face,
                            font_size,
                            text: gpui::SharedString::from(text),
                            clip,
                        }),
                        Some(fonts::PaintFont::Gpui {
                            font,
                            font_size,
                            force_width,
                            char_x,
                        }) => scene_ops.push(SceneOp::TextRun {
                            x: op.x,
                            y: op.y,
                            w: op.width,
                            h: op.height,
                            baseline_y: op.baseline_y,
                            color_rgb: op.color_rgb,
                            font,
                            font_size,
                            force_width,
                            char_x,
                            text,
                            clip,
                        }),
                        None => scene_ops.push(SceneOp::TextRun {
                            x: op.x,
                            y: op.y,
                            w: op.width,
                            h: op.height,
                            baseline_y: op.baseline_y,
                            color_rgb: op.color_rgb,
                            font: gpui::font("DejaVu Sans Mono"),
                            font_size: 14.0,
                            force_width: None,
                            char_x: None,
                            text,
                            clip,
                        }),
                    }
                }
                GPUI_OP_COPY_RECT => scene_ops.push(SceneOp::CopyRect {
                    src_x: op.src_x,
                    src_y: op.src_y,
                    dst_x: op.x,
                    dst_y: op.y,
                    w: op.width,
                    h: op.height,
                    bg_rgb: op.color_rgb,
                }),
                GPUI_OP_FRINGE => {
                    let start = op.text_offset as usize;
                    let end = start.saturating_add(op.text_len as usize);
                    let row_count = (op.height.max(0) as usize).min((end - start) / 2);
                    if end <= text_buf.len() && start <= end && row_count > 0 {
                        let rows: Vec<u16> = text_buf[start..start + row_count * 2]
                            .chunks_exact(2)
                            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                            .collect();
                        scene_ops.push(SceneOp::FringeBitmap {
                            x: op.x,
                            y: op.y,
                            w: op.width,
                            h: op.height,
                            color_rgb: op.color_rgb,
                            rows: Arc::from(rows),
                            clip,
                        });
                    }
                }
                GPUI_OP_IMAGE => {
                    if let Ok(images) = rt.images.lock()
                        && let Some(image) = images.get(&op.image_id)
                    {
                        scene_ops.push(SceneOp::Image {
                            x: op.x,
                            y: op.y,
                            w: op.width,
                            h: op.height,
                            image: image.clone(),
                            clip,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    let _ = rt.cmd_tx.send_blocking(GpuiCommand::CommitScene {
        window_id,
        clear_all,
        clear_bg_rgb,
        ops: scene_ops,
    });
}

fn build_render_image(width: u32, height: u32, bgra_pixels: Vec<u8>) -> Option<Arc<RenderImage>> {
    let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if width == 0 || height == 0 || bgra_pixels.len() != expected {
        return None;
    }
    let rgba_img = image::RgbaImage::from_raw(width, height, bgra_pixels)?;
    let frame = image::Frame::new(rgba_img);
    Some(Arc::new(RenderImage::new(vec![frame])))
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_image_upload(
    width: u32,
    height: u32,
    bgra_pixels: *const u8,
    byte_len: usize,
) -> u64 {
    let Some(rt) = runtime() else {
        return 0;
    };
    if bgra_pixels.is_null() || width == 0 || height == 0 {
        return 0;
    }
    let Some(expected) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return 0;
    };
    if byte_len != expected {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(bgra_pixels, byte_len) }.to_vec();
    let Some(image) = build_render_image(width, height, bytes) else {
        return 0;
    };
    let id = rt.next_image_id.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut map) = rt.images.lock() {
        map.insert(id, image);
        id
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_image_release(image_id: u64) {
    if image_id == 0 {
        return;
    }
    let Some(rt) = runtime() else {
        return;
    };
    let removed = rt
        .images
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&image_id));
    if let Some(image) = removed {
        let _ = rt.cmd_tx.send_blocking(GpuiCommand::DropImage { image });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_take_event_text(
    text_id: u32,
    out_buf: *mut u8,
    cap: usize,
) -> usize {
    if text_id == 0 {
        return 0;
    }
    let Some(rt) = runtime() else {
        return 0;
    };
    let Ok(mut map) = rt.event_texts.lock() else {
        return 0;
    };
    if out_buf.is_null() || cap == 0 {
        return map.get(&text_id).map_or(0, |s| s.len());
    }
    let Some(text) = map.remove(&text_id) else {
        return 0;
    };
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(cap);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, copy_len);
    }
    copy_len
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_drop_event_text(text_id: u32) {
    if text_id == 0 {
        return;
    }
    let Some(rt) = runtime() else {
        return;
    };
    if let Ok(mut map) = rt.event_texts.lock() {
        map.remove(&text_id);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_set_ime_cursor_rect(
    window_id: u64,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) {
    if window_id == 0 {
        return;
    }
    if let Some(rt) = runtime() {
        let _ = rt.cmd_tx.send_blocking(GpuiCommand::SetImeCursorRect {
            window_id,
            x,
            y,
            width,
            height,
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_clipboard_set(
    primary: bool,
    utf8_data: *const u8,
    len: usize,
) -> bool {
    let Some(rt) = runtime() else {
        return false;
    };
    let text = if utf8_data.is_null() {
        None
    } else if len == 0 {
        Some(String::new())
    } else {
        let bytes = unsafe { std::slice::from_raw_parts(utf8_data, len) };
        Some(String::from_utf8_lossy(bytes).into_owned())
    };
    let cache = if primary {
        &rt.primary_cache
    } else {
        &rt.clipboard_cache
    };
    if let Ok(mut guard) = cache.lock() {
        guard.local = text.clone();
    }
    let _ = rt
        .cmd_tx
        .send_blocking(GpuiCommand::ClipboardWrite { primary, text });
    true
}

fn cached_clipboard_text(rt: &RuntimeState, primary: bool) -> Option<String> {
    let cache = if primary {
        &rt.primary_cache
    } else {
        &rt.clipboard_cache
    };
    cache.lock().ok().and_then(|g| g.local.clone())
}

#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_clipboard_get(
    primary: bool,
    out_buf: *mut u8,
    cap: usize,
) -> isize {
    let Some(rt) = runtime() else {
        return -1;
    };
    let reply = Arc::new((Mutex::new(None), Condvar::new()));
    let _ = rt.cmd_tx.send_blocking(GpuiCommand::ClipboardRead {
        primary,
        reply: reply.clone(),
    });

    let mut result: Option<String> = None;
    let (lock, cvar) = &*reply;
    if let Ok(mut guard) = lock.lock() {
        let deadline = Instant::now() + Duration::from_millis(300);
        loop {
            if let Some(opt) = guard.take() {
                result = opt;
                break;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            match cvar.wait_timeout(guard, remaining) {
                Ok((next, timeout)) => {
                    guard = next;
                    if let Some(opt) = guard.take() {
                        result = opt;
                        break;
                    }
                    if timeout.timed_out() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }
    if result.is_none() {
        result = cached_clipboard_text(rt, primary);
    }

    let Some(text) = result else {
        return -1;
    };
    let bytes = text.as_bytes();
    if !out_buf.is_null() && cap > 0 {
        let copy_len = bytes.len().min(cap);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, copy_len);
        }
    }
    bytes.len() as isize
}

#[cfg(test)]
mod tests {
    use gpui::Modifiers;

    use super::*;

    fn ks(key: &str, key_char: Option<&str>, mods: Modifiers) -> Keystroke {
        Keystroke {
            modifiers: mods,
            key: key.to_string(),
            key_char: key_char.map(|s| s.to_string()),
        }
    }

    #[test]
    fn abi_version_is_positive() {
        assert_eq!(gpui_abi_version(), 3);
    }

    #[test]
    fn maps_mouse_buttons_and_cursor_styles() {
        assert_eq!(mouse_button_to_emacs(MouseButton::Left), 1);
        assert_eq!(mouse_button_to_emacs(MouseButton::Middle), 2);
        assert_eq!(mouse_button_to_emacs(MouseButton::Right), 3);
        assert_eq!(
            mouse_button_to_emacs(MouseButton::Navigate(NavigationDirection::Back)),
            4
        );
        assert_eq!(
            mouse_button_to_emacs(MouseButton::Navigate(NavigationDirection::Forward)),
            5
        );

        let mods = Modifiers {
            control: true,
            alt: true,
            shift: true,
            platform: false,
            ..Default::default()
        };
        assert_eq!(
            modifiers_to_bits(&mods),
            GPUI_MOD_CTRL | GPUI_MOD_META | GPUI_MOD_SHIFT
        );

        assert_eq!(cursor_style_from_ffi(GPUI_CURSOR_TEXT), CursorStyle::IBeam);
        assert_eq!(
            cursor_style_from_ffi(GPUI_CURSOR_HAND),
            CursorStyle::PointingHand
        );
        assert_eq!(
            cursor_style_from_ffi(GPUI_CURSOR_H_RESIZE),
            CursorStyle::ResizeLeftRight
        );
        assert_eq!(
            cursor_style_from_ffi(GPUI_CURSOR_V_RESIZE),
            CursorStyle::ResizeUpDown
        );
        assert_eq!(
            cursor_style_from_ffi(GPUI_CURSOR_DEFAULT),
            CursorStyle::Arrow
        );
    }

    #[test]
    fn translates_modified_and_special_keys() {
        assert_eq!(
            translate_keystroke(&ks(
                "x",
                Some("\x18"),
                Modifiers {
                    control: true,
                    ..Default::default()
                }
            )),
            Some((b'x' as u32, GPUI_MOD_CTRL, 0))
        );

        assert_eq!(
            translate_keystroke(&ks(
                "c",
                Some("\x03"),
                Modifiers {
                    control: true,
                    ..Default::default()
                }
            )),
            Some((b'c' as u32, GPUI_MOD_CTRL, 0))
        );

        assert_eq!(
            translate_keystroke(&ks(
                "x",
                Some("x"),
                Modifiers {
                    alt: true,
                    ..Default::default()
                }
            )),
            Some((b'x' as u32, GPUI_MOD_META, 0))
        );

        assert_eq!(
            translate_keystroke(&ks(
                "a",
                Some("A"),
                Modifiers {
                    shift: true,
                    ..Default::default()
                }
            )),
            Some((b'A' as u32, 0, 0))
        );

        assert_eq!(
            translate_keystroke(&ks("enter", None, Modifiers::default())),
            Some((0xff0d, 0, 1))
        );
        assert_eq!(
            translate_keystroke(&ks("backspace", None, Modifiers::default())),
            Some((0xff08, 0, 1))
        );
        assert_eq!(
            translate_keystroke(&ks("left", None, Modifiers::default())),
            Some((0xff51, 0, 1))
        );
        assert_eq!(
            translate_keystroke(&ks("f1", None, Modifiers::default())),
            Some((0xffbe, 0, 1))
        );
    }

    #[test]
    fn builds_render_image_from_bgra_pixels() {
        assert!(build_render_image(0, 4, vec![]).is_none());
        assert!(build_render_image(2, 2, vec![0; 8]).is_none());
        let img = build_render_image(2, 2, vec![255; 16]).expect("valid 2x2 image");
        assert_eq!(img.frame_count(), 1);
    }

    #[test]
    fn stores_and_takes_event_text_and_extended_keysyms() {
        let _ = init_runtime();
        let id = store_event_text("Hello 世界".to_string());
        assert_ne!(id, 0);
        let needed = gpui_rust_take_event_text(id, std::ptr::null_mut(), 0);
        assert_eq!(needed, "Hello 世界".len());
        let mut buf = vec![0u8; needed];
        let copied = gpui_rust_take_event_text(id, buf.as_mut_ptr(), buf.len());
        assert_eq!(copied, needed);
        assert_eq!(std::str::from_utf8(&buf).unwrap(), "Hello 世界");
        assert_eq!(gpui_rust_take_event_text(id, std::ptr::null_mut(), 0), 0);

        let drop_id = store_event_text("discarded".to_string());
        gpui_rust_drop_event_text(drop_id);
        assert_eq!(gpui_rust_take_event_text(drop_id, std::ptr::null_mut(), 0), 0);

        assert_eq!(
            translate_keystroke(&ks("backtab", None, Modifiers::default())),
            Some((0xfe20, 0, 1))
        );
        assert_eq!(
            translate_keystroke(&ks("menu", None, Modifiers::default())),
            Some((0xff67, 0, 1))
        );
        assert_eq!(
            translate_keystroke(&ks("f13", None, Modifiers::default())),
            Some((0xffca, 0, 1))
        );

        assert_eq!(utf16_range_to_byte_range("a😀b", 1..3), 1..5);
    }

    #[test]
    fn hit_tests_visible_child_frames_in_z_order() {
        let mut children = vec![
            ChildFrameState {
                window_id: 10,
                x: 10,
                y: 10,
                width: 100,
                height: 80,
                bg_rgb: 0xffffff,
                border_rgb: 0x000000,
                border_width: 1,
                visible: true,
                z_group: 1,
                cursor_style: CursorStyle::PointingHand,
                scene: WindowScene::default(),
                scroll_bars: Vec::new(),
            },
            ChildFrameState {
                window_id: 11,
                x: 20,
                y: 20,
                width: 100,
                height: 80,
                bg_rgb: 0xffffff,
                border_rgb: 0x000000,
                border_width: 1,
                visible: true,
                z_group: -1,
                cursor_style: CursorStyle::IBeam,
                scene: WindowScene::default(),
                scroll_bars: Vec::new(),
            },
            ChildFrameState {
                window_id: 12,
                x: 0,
                y: 0,
                width: 200,
                height: 200,
                bg_rgb: 0xffffff,
                border_rgb: 0x000000,
                border_width: 0,
                visible: false,
                z_group: 1,
                cursor_style: CursorStyle::Arrow,
                scene: WindowScene::default(),
                scroll_bars: Vec::new(),
            },
        ];
        children.sort_by_key(|c| c.z_group);
        // z_group=1 (id=10) is on top of z_group=-1 (id=11), invisible id=12 skipped.
        assert_eq!(
            hit_test_children(1, &children, 25, 25),
            (10, 15, 15, Some(CursorStyle::PointingHand))
        );
        // Outside id=10 but inside id=11.
        assert_eq!(
            hit_test_children(1, &children, 115, 95),
            (11, 95, 75, Some(CursorStyle::IBeam))
        );
        // Outside all children falls back to parent.
        assert_eq!(hit_test_children(1, &children, 5, 5), (1, 5, 5, None));
    }

    #[test]
    fn initial_focus_policy_keeps_view_focus_when_created_invisible() {
        assert_eq!(initial_focus_policy(false, false, false), (true, true, false));
        assert_eq!(initial_focus_policy(false, false, true), (true, true, true));
        assert_eq!(initial_focus_policy(false, true, true), (true, false, false));
        assert_eq!(initial_focus_policy(true, false, true), (false, false, false));
    }

    #[test]
    fn tiling_compositor_configure_blocks_startup_shrink_and_resyncs() {
        let mut state = TopLevelSizeState::new(896, 862);
        state.on_bounds_observed(896, 862);
        assert!(!state.compositor_sized);
        state.on_bounds_observed(1397, 1229);
        assert!(state.compositor_sized);
        assert_eq!(
            state.plan_resize(896, 890, 1397, 1229, false),
            TopLevelResizeAction::ResyncEmacs(1397, 1229)
        );
    }

    #[test]
    fn floating_window_resizes_until_maximized_or_compositor_sized() {
        let mut state = TopLevelSizeState::new(896, 862);
        state.on_bounds_observed(896, 862);
        assert_eq!(
            state.plan_resize(1000, 700, 896, 862, false),
            TopLevelResizeAction::ResizeNative(1000, 700)
        );
        assert_eq!(state.requested, (1000, 700));
        assert_eq!(
            state.plan_resize(900, 600, 1920, 1080, true),
            TopLevelResizeAction::ResyncEmacs(1920, 1080)
        );
    }

    #[test]
    fn encodes_drop_paths_and_maps_appearance_variants() {
        assert!(!appearance_is_dark(WindowAppearance::Light));
        assert!(!appearance_is_dark(WindowAppearance::VibrantLight));
        assert!(appearance_is_dark(WindowAppearance::Dark));
        assert!(appearance_is_dark(WindowAppearance::VibrantDark));

        assert_eq!(encode_drop_paths(&[]), None);
        let paths = vec![
            PathBuf::from("/tmp/hello.txt"),
            PathBuf::from("/tmp/world 世界.el"),
        ];
        assert_eq!(
            encode_drop_paths(&paths).as_deref(),
            Some("/tmp/hello.txt\0/tmp/world 世界.el")
        );
    }

    #[test]
    fn computes_and_hit_tests_vertical_and_horizontal_scroll_bars() {
        let vbar = ScrollBarState {
            bar_id: 1,
            x: 780,
            y: 0,
            width: 16,
            height: 400,
            whole: 1000,
            portion: 250,
            position: 375,
            fg_rgb: 0x888888,
            bg_rgb: 0x222222,
            horizontal: false,
        };
        let (voff, vlen) = compute_scroll_bar_thumb(&vbar);
        assert_eq!(vlen, 100);
        assert_eq!(voff, 150);
        assert_eq!(hit_test_scroll_bar(&vbar, 785, 50), Some(ScrollBarHit::AboveOrBefore));
        assert_eq!(
            hit_test_scroll_bar(&vbar, 785, 170),
            Some(ScrollBarHit::Thumb { grab_offset: 20 })
        );
        assert_eq!(hit_test_scroll_bar(&vbar, 785, 350), Some(ScrollBarHit::BelowOrAfter));
        assert_eq!(scroll_bar_drag_position(&vbar, 320, 20), (750, 1000));

        let hbar = ScrollBarState {
            bar_id: 2,
            x: 0,
            y: 500,
            width: 400,
            height: 16,
            whole: 800,
            portion: 400,
            position: 200,
            fg_rgb: 0x888888,
            bg_rgb: 0x222222,
            horizontal: true,
        };
        let (hoff, hlen) = compute_scroll_bar_thumb(&hbar);
        assert_eq!(hlen, 200);
        assert_eq!(hoff, 100);
        assert_eq!(
            hit_test_scroll_bar(&hbar, 150, 505),
            Some(ScrollBarHit::Thumb { grab_offset: 50 })
        );
        assert_eq!(scroll_bar_drag_position(&hbar, 250, 50), (400, 400));
    }

    #[test]
    fn filters_popup_menu_submenus_steps_selection_and_resolves_reply() {
        let items = vec![
            PopupMenuItem {
                id: -1,
                parent_id: -1,
                flags: GPUI_MENU_SEPARATOR,
                label: String::new(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 3,
                parent_id: -1,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_SUBMENU,
                label: "File".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 11,
                parent_id: 3,
                flags: GPUI_MENU_ENABLED,
                label: "Open".to_string(),
                shortcut: "C-x C-f".to_string(),
            },
            PopupMenuItem {
                id: 19,
                parent_id: -1,
                flags: 0,
                label: "Disabled".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 27,
                parent_id: -1,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_TOGGLE | GPUI_MENU_SELECTED,
                label: "Auto Save".to_string(),
                shortcut: String::new(),
            },
        ];

        let root = children_for_parent(&items, -1);
        assert_eq!(root.len(), 4);
        assert_eq!(children_for_parent(&items, 3).len(), 1);
        assert_eq!(step_selectable_index(&root, None, 1), Some(1));
        assert_eq!(step_selectable_index(&root, Some(1), 1), Some(3));
        assert_eq!(step_selectable_index(&root, Some(3), -1), Some(1));

        let reply = new_modal_reply();
        resolve_reply(&reply, 27);
        resolve_reply(&reply, 99);
        assert_eq!(
            try_wait_modal_reply(&reply, Duration::from_millis(100)),
            Some(27)
        );
    }

    fn menu_item(id: i32, parent_id: i32, flags: u32, label: &str) -> PopupMenuItem {
        PopupMenuItem {
            id,
            parent_id,
            flags,
            label: label.to_string(),
            shortcut: String::new(),
        }
    }

    #[test]
    fn ctrl_g_cancels_modal_dialog_and_popup_menu() {
        let dialog_reply = new_modal_reply();
        let mut dialog = Some(DialogState {
            header: "Question".to_string(),
            message: "Proceed?".to_string(),
            buttons: vec![menu_item(0, -1, GPUI_MENU_ENABLED, "Yes")],
            selected_idx: 0,
            reply: dialog_reply.clone(),
        });
        let mut popup = None;

        let outcome = apply_modal_key(&mut dialog, &mut popup, "g", true);
        assert!(matches!(outcome, ModalKeyOutcome::Dismissed));
        assert!(dialog.is_none());
        assert_eq!(
            try_wait_modal_reply(&dialog_reply, Duration::from_millis(50)),
            Some(-1)
        );

        let menu_reply = new_modal_reply();
        let mut dialog = None;
        let mut popup = Some(PopupMenuState {
            x: 0,
            y: 0,
            title: String::new(),
            items: vec![menu_item(5, -1, GPUI_MENU_ENABLED, "Open")],
            open_submenu_id: None,
            selected_idx: Some(0),
            reply: menu_reply.clone(),
        });

        let outcome = apply_modal_key(&mut dialog, &mut popup, "g", true);
        assert!(matches!(outcome, ModalKeyOutcome::Dismissed));
        assert!(popup.is_none());
        assert_eq!(
            try_wait_modal_reply(&menu_reply, Duration::from_millis(50)),
            Some(-1)
        );
    }

    fn window_create_cmd(window_id: u64, parent_window_id: u64) -> GpuiCommand {
        GpuiCommand::CreateWindow {
            window_id,
            x: 0,
            y: 0,
            width: 80,
            height: 24,
            title: String::new(),
            bg_rgb: 0,
            border_rgb: 0,
            border_width: 0,
            parent_window_id,
            undecorated: false,
            no_accept_focus: false,
            no_focus_on_map: false,
            visible: true,
            z_group: -1,
            override_redirect: false,
        }
    }

    #[test]
    fn pending_window_creation_defers_only_commands_for_creating_windows() {
        let mut pending = PendingWindowOps::default();
        pending.begin_create(42);
        assert!(
            pending
                .route(GpuiCommand::SetTitle {
                    window_id: 42,
                    title: "a".into(),
                })
                .is_none()
        );
        assert!(pending.route(window_create_cmd(43, 42)).is_none());
        assert!(
            pending
                .route(GpuiCommand::SetBackground {
                    window_id: 43,
                    bg_rgb: 1,
                })
                .is_none()
        );
        assert!(
            pending
                .route(GpuiCommand::SetTitle {
                    window_id: 7,
                    title: "other".into(),
                })
                .is_some()
        );
        assert!(
            pending
                .route(GpuiCommand::SetTextRenderingMode(2))
                .is_some()
        );
        assert!(pending.is_creating(43));

        let queued = pending.finish_create(42);
        assert_eq!(queued.len(), 2);
        assert!(matches!(
            &queued[0],
            GpuiCommand::SetTitle { window_id: 42, .. }
        ));
        assert!(matches!(
            &queued[1],
            GpuiCommand::CreateWindow {
                window_id: 43,
                parent_window_id: 42,
                ..
            }
        ));
        assert!(pending.is_creating(43));
        assert!(
            pending
                .route(GpuiCommand::SetTitle {
                    window_id: 42,
                    title: "now".into(),
                })
                .is_some()
        );

        let child_queued = pending.finish_create(43);
        assert_eq!(child_queued.len(), 1);
        assert!(matches!(
            &child_queued[0],
            GpuiCommand::SetBackground { window_id: 43, .. }
        ));
    }

    #[test]
    fn failed_window_creation_resolves_deferred_modal_replies() {
        let mut pending = PendingWindowOps::default();
        pending.begin_create(10);
        let reply = new_modal_reply();
        assert!(pending.route(window_create_cmd(11, 10)).is_none());
        assert!(
            pending
                .route(GpuiCommand::ShowPopupMenu {
                    window_id: 11,
                    x: 0,
                    y: 0,
                    title: String::new(),
                    items: vec![menu_item(5, -1, GPUI_MENU_ENABLED, "Open")],
                    reply: reply.clone(),
                })
                .is_none()
        );

        let failed = pending.abort_create(10);
        assert!(failed.len() >= 2);
        for cmd in failed {
            resolve_failed_command(cmd);
        }
        assert_eq!(
            try_wait_modal_reply(&reply, Duration::from_millis(50)),
            Some(-1)
        );
        assert!(!pending.is_creating(10));
        assert!(!pending.is_creating(11));
    }

    #[test]
    fn failed_command_resolves_dialog_reply() {
        let reply = new_modal_reply();
        resolve_failed_command(GpuiCommand::ShowDialog {
            window_id: 1,
            header: String::new(),
            message: String::new(),
            buttons: vec![menu_item(0, -1, GPUI_MENU_ENABLED, "Ok")],
            reply: reply.clone(),
        });
        assert_eq!(
            try_wait_modal_reply(&reply, Duration::from_millis(50)),
            Some(-1)
        );
    }

    #[test]
    fn failed_modal_install_resolves_reply_so_emacs_never_hangs() {
        let reply = new_modal_reply();
        assert!(!run_modal_install(&reply, || false));
        assert_eq!(
            try_wait_modal_reply(&reply, Duration::from_millis(50)),
            Some(-1)
        );
    }

    #[test]
    fn cancelling_modal_state_resolves_all_replies() {
        let popup_reply = new_modal_reply();
        let dialog_reply = new_modal_reply();
        let mut popup = Some(PopupMenuState {
            x: 0,
            y: 0,
            title: String::new(),
            items: vec![menu_item(5, -1, GPUI_MENU_ENABLED, "Open")],
            open_submenu_id: None,
            selected_idx: Some(0),
            reply: popup_reply.clone(),
        });
        let mut dialog = Some(DialogState {
            header: "Question".to_string(),
            message: "Proceed?".to_string(),
            buttons: vec![menu_item(0, -1, GPUI_MENU_ENABLED, "Yes")],
            selected_idx: 0,
            reply: dialog_reply.clone(),
        });

        assert!(cancel_modal_slots(&mut popup, &mut dialog));
        assert!(popup.is_none());
        assert!(dialog.is_none());
        assert_eq!(
            try_wait_modal_reply(&popup_reply, Duration::from_millis(50)),
            Some(-1)
        );
        assert_eq!(
            try_wait_modal_reply(&dialog_reply, Duration::from_millis(50)),
            Some(-1)
        );
        assert!(!cancel_modal_slots(&mut popup, &mut dialog));
    }

    #[test]
    fn successful_modal_install_keeps_reply_pending_until_user_chooses() {
        let reply = new_modal_reply();
        assert!(run_modal_install(&reply, || true));
        assert_eq!(
            try_wait_modal_reply(&reply, Duration::from_millis(20)),
            None
        );
        resolve_reply(&reply, 7);
        assert_eq!(
            try_wait_modal_reply(&reply, Duration::from_millis(100)),
            Some(7)
        );
    }

    #[test]
    fn clipboard_slot_handles_unfocused_wayland_write_and_external_updates() {
        let mut slot = ClipboardSlot::default();
        // Unfocused Wayland rejects set_selection, leaving an external value.
        slot.record_write(
            Some("Hello GPUI 世界".to_string()),
            Some("external-old".to_string()),
        );
        assert_eq!(
            slot.resolve_read(Some("external-old".to_string())),
            Some("Hello GPUI 世界".to_string())
        );

        // Once another desktop app copies new content, read sees the new external text.
        assert_eq!(
            slot.resolve_read(Some("external-new".to_string())),
            Some("external-new".to_string())
        );

        // Accepted Wayland write works normally.
        slot.record_write(Some("accepted".to_string()), Some("accepted".to_string()));
        assert_eq!(
            slot.resolve_read(Some("accepted".to_string())),
            Some("accepted".to_string())
        );

        // Disowning clears the local override.
        slot.record_write(None, Some("accepted".to_string()));
        assert_eq!(
            slot.resolve_read(Some("external-after-disown".to_string())),
            Some("external-after-disown".to_string())
        );
    }

    #[test]
    fn wakeup_pipe_notify_and_drain_roundtrip() {
        let wakeup = WakeupFd::new_pipe().expect("pipe wakeup creation should succeed");
        let mut pfd = libc::pollfd {
            fd: wakeup.read_fd(),
            events: libc::POLLIN,
            revents: 0,
        };

        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 0);

        wakeup.notify();
        wakeup.notify();
        pfd.revents = 0;
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 1);
        assert_ne!(pfd.revents & libc::POLLIN, 0);

        wakeup.drain();
        pfd.revents = 0;
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 0);

        wakeup.close();
    }

    #[test]
    fn poll_event_keeps_wakeup_readable_until_queue_is_empty() {
        let rt = init_runtime().expect("runtime must initialize");
        let mut ev = GpuiEvent::default();
        while gpui_rust_poll_event(&mut ev) {}
        let mut pfd = libc::pollfd {
            fd: rt.wakeup.read_fd(),
            events: libc::POLLIN,
            revents: 0,
        };

        push_event(GpuiEvent {
            kind: GPUI_EVENT_KEY,
            ..Default::default()
        });
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 1);
        assert!(gpui_rust_poll_event(&mut ev));
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 1);
        assert!(!gpui_rust_poll_event(&mut ev));
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 0);

        push_event(GpuiEvent {
            kind: GPUI_EVENT_KEY,
            ..Default::default()
        });
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 1);
        assert!(gpui_rust_poll_event(&mut ev));
        assert!(!gpui_rust_poll_event(&mut ev));
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 0);
    }

    #[test]
    fn builds_native_menu_bar_with_app_menu_and_hierarchy() {
        let empty = build_native_menu_bar(1, &[]);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].name.as_ref(), "Emacs");

        let items = vec![
            PopupMenuItem {
                id: -2,
                parent_id: -1,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_SUBMENU,
                label: "File".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 3,
                parent_id: -2,
                flags: GPUI_MENU_ENABLED,
                label: "Open File...".to_string(),
                shortcut: "C-x C-f".to_string(),
            },
            PopupMenuItem {
                id: -1,
                parent_id: -2,
                flags: GPUI_MENU_SEPARATOR,
                label: String::new(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 11,
                parent_id: -2,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_SUBMENU,
                label: "Recent".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 19,
                parent_id: 11,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_TOGGLE | GPUI_MENU_SELECTED,
                label: "Remember Recent".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 27,
                parent_id: -2,
                flags: 0,
                label: "Unavailable".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 35,
                parent_id: -2,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_TITLE,
                label: "Section Header".to_string(),
                shortcut: String::new(),
            },
        ];

        let menus = build_native_menu_bar(42, &items);
        assert_eq!(menus.len(), 2);
        assert_eq!(menus[0].name.as_ref(), "Emacs");
        assert_eq!(menus[1].name.as_ref(), "File");
        assert!(!menus[1].disabled);
        assert_eq!(menus[1].items.len(), 5);

        match &menus[1].items[0] {
            MenuItem::Action {
                name,
                action,
                disabled,
                checked,
                ..
            } => {
                assert_eq!(name.as_ref(), "Open File...");
                assert!(!disabled);
                assert!(!checked);
                let act = action
                    .as_any()
                    .downcast_ref::<EmacsMenuAction>()
                    .expect("enabled leaf must carry EmacsMenuAction");
                assert_eq!(act.window_id, 42);
                assert_eq!(act.item_id, 3);
            }
            _ => panic!("expected Action at index 0"),
        }
        assert!(matches!(menus[1].items[1], MenuItem::Separator));
        match &menus[1].items[2] {
            MenuItem::Submenu(sub) => {
                assert_eq!(sub.name.as_ref(), "Recent");
                assert_eq!(sub.items.len(), 1);
                assert!(sub.items[0].is_checked());
                assert!(!sub.items[0].is_disabled());
            }
            _ => panic!("expected Submenu at index 2"),
        }
        for idx in [3, 4] {
            match &menus[1].items[idx] {
                MenuItem::Action {
                    action, disabled, ..
                } => {
                    assert!(*disabled);
                    assert!(action.as_any().downcast_ref::<NoAction>().is_some());
                }
                _ => panic!("expected disabled NoAction at index {idx}"),
            }
        }
    }

    #[test]
    fn native_menu_bar_cycle_depth_guard_stops_recursion() {
        let cyclic = vec![
            PopupMenuItem {
                id: -2,
                parent_id: -1,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_SUBMENU,
                label: "Loop".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 5,
                parent_id: -2,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_SUBMENU,
                label: "Self".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 6,
                parent_id: 5,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_SUBMENU,
                label: "Child".to_string(),
                shortcut: String::new(),
            },
            PopupMenuItem {
                id: 5,
                parent_id: 6,
                flags: GPUI_MENU_ENABLED | GPUI_MENU_SUBMENU,
                label: "Back".to_string(),
                shortcut: String::new(),
            },
        ];

        let menus = build_native_menu_bar(1, &cyclic);
        assert_eq!(menus.len(), 2);
    }
}
