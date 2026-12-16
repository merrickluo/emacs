mod fonts;
mod scene;

use std::collections::{HashMap, VecDeque};
use std::ffi::CStr;
use std::ops::Range;
use std::os::fd::RawFd;
use std::os::raw::{c_char, c_int};
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, AsyncApp, Bounds, ClipboardItem, Context, CursorStyle, DisplayId,
    ElementInputHandler, EntityInputHandler, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    NavigationDirection, ParentElement, Pixels, Point, QuitMode, Render, RenderImage, ScrollDelta,
    ScrollEvent, Styled, Subscription, TextSystem, TitlebarOptions, TouchPhase, UTF16Selection,
    Window, WindowBounds, WindowHandle, WindowOptions, canvas, div, point, px, rgb, size,
};

use fonts::{FontRegistry, GpuiFontMetrics, GpuiGlyphExtents};
use scene::{
    ClipRect, GPUI_OP_COPY_RECT, GPUI_OP_FILL_RECT, GPUI_OP_FRINGE, GPUI_OP_IMAGE,
    GPUI_OP_STROKE_RECT, GPUI_OP_TEXT_RUN, GPUI_OP_UNDERLINE, GpuiDrawOp, SceneOp, WindowScene,
    paint_scene, sanitize_line_text,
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

enum GpuiCommand {
    CreateWindow {
        window_id: u64,
        width: i32,
        height: i32,
        title: String,
        bg_rgb: u32,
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
    Shutdown,
}

struct RuntimeState {
    event_fd: RawFd,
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
    window_scales: Mutex<HashMap<u64, f64>>,
    monitors: Mutex<Vec<CachedMonitor>>,
    images: Mutex<HashMap<u64, Arc<RenderImage>>>,
    event_texts: Mutex<HashMap<u32, String>>,
    clipboard_cache: Mutex<Option<String>>,
    primary_cache: Mutex<Option<String>>,
    start_instant: Instant,
    text_system: OnceLock<Arc<TextSystem>>,
    fonts: Mutex<FontRegistry>,
}

static RUNTIME: OnceLock<RuntimeState> = OnceLock::new();

fn init_runtime() -> Result<&'static RuntimeState, i32> {
    if let Some(rt) = RUNTIME.get() {
        return Ok(rt);
    }

    let event_fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if event_fd < 0 {
        return Err(-1);
    }

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let state = RuntimeState {
        event_fd,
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
        window_scales: Mutex::new(HashMap::new()),
        monitors: Mutex::new(Vec::new()),
        images: Mutex::new(HashMap::new()),
        event_texts: Mutex::new(HashMap::new()),
        clipboard_cache: Mutex::new(None),
        primary_cache: Mutex::new(None),
        start_instant: Instant::now(),
        text_system: OnceLock::new(),
        fonts: Mutex::new(FontRegistry::new()),
    };

    if RUNTIME.set(state).is_err() {
        unsafe {
            libc::close(event_fd);
        }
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
    let val: u64 = 1;
    let _ = unsafe {
        libc::write(
            rt.event_fd,
            (&val as *const u64).cast::<libc::c_void>(),
            std::mem::size_of::<u64>(),
        )
    };
}

fn drain_event_fd(fd: RawFd) {
    let mut val: u64 = 0;
    loop {
        let n = unsafe {
            libc::read(
                fd,
                (&mut val as *mut u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            )
        };
        if n <= 0 {
            break;
        }
    }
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

struct EmacsWindowView {
    window_id: u64,
    bg_rgb: u32,
    cursor_style: CursorStyle,
    last_scale_factor: f32,
    marked_text: String,
    ime_cursor_rect: Bounds<Pixels>,
    focus_handle: FocusHandle,
    scene: WindowScene,
    _subscriptions: Vec<Subscription>,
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
    position: Point<Pixels>,
    modifiers: &Modifiers,
    pressed: bool,
) {
    let (x, y) = px_coord(position);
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

        let mut root = div()
            .id(("emacs-gpui-frame", window_id))
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(self.bg_rgb))
            .cursor(self.cursor_style)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        window.handle_input(
                            &input_focus,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                        paint_scene(&ops, window);
                    },
                )
                .size_full(),
            )
            .on_key_down(cx.listener(move |_this, event: &KeyDownEvent, _window, cx| {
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
            .on_any_mouse_down(cx.listener(move |_this, event: &MouseDownEvent, _window, _cx| {
                push_mouse_button_event(
                    window_id,
                    event.button,
                    event.position,
                    &event.modifiers,
                    true,
                );
            }))
            .on_mouse_move(cx.listener(move |_this, event: &MouseMoveEvent, _window, _cx| {
                let (x, y) = px_coord(event.position);
                push_event(GpuiEvent {
                    kind: GPUI_EVENT_MOUSE_MOVE,
                    modifiers: modifiers_to_bits(&event.modifiers),
                    window_id,
                    width: x,
                    height: y,
                    ..Default::default()
                });
            }))
            .on_mouse_exit(cx.listener(move |_this, _event, _window, _cx| {
                push_event(GpuiEvent {
                    kind: GPUI_EVENT_MOUSE_EXIT,
                    window_id,
                    ..Default::default()
                });
            }))
            .on_scroll(cx.listener(move |_this, event: &ScrollEvent, _window, _cx| {
                let (x, y) = px_coord(event.position);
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
                        window_id,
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
                        window_id,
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
                cx.listener(move |_this, event: &MouseUpEvent, _window, _cx| {
                    push_mouse_button_event(
                        window_id,
                        event.button,
                        event.position,
                        &event.modifiers,
                        false,
                    );
                }),
            );
        }
        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            root = root.on_mouse_up_out(
                button,
                cx.listener(move |_this, event: &MouseUpEvent, _window, _cx| {
                    push_mouse_button_event(
                        window_id,
                        event.button,
                        event.position,
                        &event.modifiers,
                        false,
                    );
                }),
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

async fn handle_commands(
    cmd_rx: async_channel::Receiver<GpuiCommand>,
    cx: &mut AsyncApp,
) {
    let mut windows: HashMap<u64, WindowHandle<EmacsWindowView>> = HashMap::new();

    while let Ok(cmd) = cmd_rx.recv().await {
        match cmd {
            GpuiCommand::CreateWindow {
                window_id,
                width,
                height,
                title,
                bg_rgb,
            } => {
                let w = (width.max(100)) as f32;
                let h = (height.max(80)) as f32;
                let title_str: gpui::SharedString = title.into();
                let open_task = cx.update(|cx| {
                    let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            titlebar: Some(TitlebarOptions {
                                title: Some(title_str),
                                ..Default::default()
                            }),
                            focus: true,
                            show: true,
                            ..Default::default()
                        },
                        move |window, cx| {
                            window.on_window_should_close(cx, move |_window, _cx| {
                                push_event(GpuiEvent {
                                    kind: GPUI_EVENT_CLOSE,
                                    window_id,
                                    ..Default::default()
                                });
                                false
                            });

                            let focus_handle = cx.focus_handle();
                            window.focus(&focus_handle, cx);
                            let initial_sf = window.scale_factor();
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
                                    move |_view, window, cx| {
                                        update_window_scale(window_id, window, cx);
                                        refresh_monitors(cx);
                                        let sz = window.viewport_size();
                                        let w = f32::from(sz.width).round() as i32;
                                        let h = f32::from(sz.height).round() as i32;
                                        if w > 0 && h > 0 {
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
                                    move |_view, window, _cx| {
                                        push_event(GpuiEvent {
                                            kind: GPUI_EVENT_FOCUS,
                                            window_id,
                                            focused: u8::from(window.is_window_active()),
                                            ..Default::default()
                                        });
                                    },
                                );

                                EmacsWindowView {
                                    window_id,
                                    bg_rgb,
                                    cursor_style: CursorStyle::Arrow,
                                    last_scale_factor: initial_sf,
                                    marked_text: String::new(),
                                    ime_cursor_rect: Bounds::new(
                                        point(px(0.0), px(0.0)),
                                        size(px(8.0), px(18.0)),
                                    ),
                                    focus_handle,
                                    scene: WindowScene::default(),
                                    _subscriptions: vec![bounds_sub, active_sub],
                                }
                            })
                        },
                    )
                });
                let result = open_task.await;

                if let Ok(handle) = result {
                    windows.insert(window_id, handle);
                    let _ = cx.update(|cx| cx.activate(true));
                    push_event(GpuiEvent {
                        kind: GPUI_EVENT_FOCUS,
                        window_id,
                        focused: 1,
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
                if let Some(handle) = windows.remove(&window_id) {
                    let _ = handle.update(cx, |_, window, _| {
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
                }
            }
            GpuiCommand::ResizeWindow {
                window_id,
                width,
                height,
            } => {
                if let Some(handle) = windows.get(&window_id) {
                    let w = (width.max(1)) as f32;
                    let h = (height.max(1)) as f32;
                    let _ = handle.update(cx, |_, window, _| {
                        window.resize(size(px(w), px(h)));
                    });
                }
            }
            GpuiCommand::FocusWindow { window_id } => {
                if let Some(handle) = windows.get(&window_id) {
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
                if let Some(handle) = windows.get(&window_id) {
                    let style = cursor_style_from_ffi(cursor_style);
                    let _ = handle.update(cx, |view, _, cx| {
                        if view.cursor_style != style {
                            view.cursor_style = style;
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
                if let Some(handle) = windows.get(&window_id) {
                    let _ = handle.update(cx, |view, _, cx| {
                        if clear_all {
                            view.bg_rgb = clear_bg_rgb;
                        }
                        view.scene.apply_commit(clear_all, ops);
                        cx.notify();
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
                if let Some(rt) = runtime() {
                    let cache = if primary {
                        &rt.primary_cache
                    } else {
                        &rt.clipboard_cache
                    };
                    if let Ok(mut guard) = cache.lock() {
                        *guard = text.clone();
                    }
                }
                if let Some(s) = text {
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
            }
            GpuiCommand::ClipboardRead { primary, reply } => {
                let from_gpui = cx.update(|cx| {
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
                });

                let resolved = from_gpui.or_else(|| {
                    let rt = runtime()?;
                    let cache = if primary {
                        &rt.primary_cache
                    } else {
                        &rt.clipboard_cache
                    };
                    cache.lock().ok().and_then(|guard| guard.clone())
                });

                let (lock, cvar) = &*reply;
                if let Ok(mut guard) = lock.lock() {
                    *guard = Some(resolved);
                    cvar.notify_all();
                }
            }
            GpuiCommand::Shutdown => {
                for (_, handle) in windows.drain() {
                    let _ = handle.update(cx, |_, window, _| {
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

/// Initialize the GPUI IPC channel and eventfd. Returns the non-blocking
/// eventfd descriptor on success, or -1 on error.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_init_ipc() -> c_int {
    match init_runtime() {
        Ok(rt) => rt.event_fd,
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
            refresh_monitors(cx);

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

/// Queue creation of a GPUI window and return its assigned window ID (> 0).
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_create_window(
    width: i32,
    height: i32,
    title: *const c_char,
    bg_rgb: u32,
) -> u64 {
    let Some(rt) = runtime() else {
        return 0;
    };
    let window_id = rt.next_window_id.fetch_add(1, Ordering::Relaxed);
    let title = cstr_to_string(title, "Emacs");
    let _ = rt.cmd_tx.send_blocking(GpuiCommand::CreateWindow {
        window_id,
        width,
        height,
        title,
        bg_rgb,
    });
    window_id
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
/// wakeup eventfd when the queue is empty.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_rust_poll_event(out_event: *mut GpuiEvent) -> bool {
    let Some(rt) = runtime() else {
        return false;
    };
    let next = rt.events.lock().ok().and_then(|mut q| q.pop_front());
    match next {
        Some(ev) => {
            if !out_event.is_null() {
                unsafe { *out_event = ev };
            }
            true
        }
        None => {
            drain_event_fd(rt.event_fd);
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
        let reg = rt.fonts.lock().ok();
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
                    let (font, font_size, force_width) = reg
                        .as_deref()
                        .and_then(|r| r.get_paint_font(op.font_handle))
                        .unwrap_or_else(|| (gpui::font("DejaVu Sans Mono"), 14.0, None));
                    scene_ops.push(SceneOp::TextRun {
                        x: op.x,
                        y: op.y,
                        w: op.width,
                        h: op.height,
                        baseline_y: op.baseline_y,
                        color_rgb: op.color_rgb,
                        font,
                        font_size,
                        force_width,
                        text,
                        clip,
                    });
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
        *guard = text.clone();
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
    cache.lock().ok().and_then(|g| g.clone())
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
}
