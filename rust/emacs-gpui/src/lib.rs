mod fonts;
mod scene;

use std::collections::{HashMap, VecDeque};
use std::ffi::CStr;
use std::os::fd::RawFd;
use std::os::raw::{c_char, c_int};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, AsyncApp, Bounds, Context, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, Keystroke, ParentElement, QuitMode, Render, Styled, Subscription, TextSystem,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, canvas, div, px, rgb, size,
};

use fonts::{FontRegistry, GpuiFontMetrics, GpuiGlyphExtents};
use scene::{
    ClipRect, GPUI_OP_COPY_RECT, GPUI_OP_FILL_RECT, GPUI_OP_STROKE_RECT, GPUI_OP_TEXT_RUN,
    GPUI_OP_UNDERLINE, GpuiDrawOp, SceneOp, WindowScene, paint_scene, sanitize_line_text,
};

pub const GPUI_EVENT_NONE: u32 = 0;
pub const GPUI_EVENT_KEY: u32 = 1;
pub const GPUI_EVENT_RESIZE: u32 = 2;
pub const GPUI_EVENT_CLOSE: u32 = 3;
pub const GPUI_EVENT_FOCUS: u32 = 4;

pub const GPUI_MOD_SHIFT: u32 = 1 << 0;
pub const GPUI_MOD_CTRL: u32 = 1 << 1;
pub const GPUI_MOD_META: u32 = 1 << 2;
pub const GPUI_MOD_SUPER: u32 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuiEvent {
    pub kind: u32,
    pub code: u32,
    pub modifiers: u32,
    pub is_non_ascii: u8,
    pub focused: u8,
    pub _pad: u16,
    pub window_id: u64,
    pub width: i32,
    pub height: i32,
    pub timestamp_ms: u64,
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
    CommitScene {
        window_id: u64,
        clear_all: bool,
        clear_bg_rgb: u32,
        ops: Vec<SceneOp>,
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
    screen_width: AtomicI32,
    screen_height: AtomicI32,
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
        screen_width: AtomicI32::new(1920),
        screen_height: AtomicI32::new(1080),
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

struct EmacsWindowView {
    window_id: u64,
    bg_rgb: u32,
    focus_handle: FocusHandle,
    scene: WindowScene,
    _subscriptions: Vec<Subscription>,
}

impl Render for EmacsWindowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_id = self.window_id;
        let ops = self.scene.ops.clone();
        div()
            .id(("emacs-gpui-frame", window_id))
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(self.bg_rgb))
            .child(
                canvas(
                    |_, _, _| (),
                    move |_bounds, (), window, _cx| {
                        paint_scene(&ops, window);
                    },
                )
                .size_full(),
            )
            .on_key_down(cx.listener(move |_this, event: &KeyDownEvent, _window, _cx| {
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
                }
            }))
    }
}

fn modifier_bits(keystroke: &Keystroke) -> u32 {
    let mut mods = 0;
    if keystroke.modifiers.shift {
        mods |= GPUI_MOD_SHIFT;
    }
    if keystroke.modifiers.control {
        mods |= GPUI_MOD_CTRL;
    }
    if keystroke.modifiers.alt {
        mods |= GPUI_MOD_META;
    }
    if keystroke.modifiers.platform {
        mods |= GPUI_MOD_SUPER;
    }
    mods
}

fn named_keysym(name: &str) -> Option<u32> {
    match name {
        "backspace" => Some(0xff08),
        "tab" => Some(0xff09),
        "enter" | "return" => Some(0xff0d),
        "escape" => Some(0xff1b),
        "insert" => Some(0xff63),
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

                            cx.new(|cx| {
                                let bounds_sub = cx.observe_window_bounds(
                                    window,
                                    move |_view, window, _cx| {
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

/// Minimal ABI version symbol for Phase 0-2 verification.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_abi_version() -> u32 {
    2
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
            if let Some(display) = cx.primary_display() {
                let b = display.bounds();
                let w = f32::from(b.size.width).round() as i32;
                let h = f32::from(b.size.height).round() as i32;
                if w > 0 && h > 0 {
                    rt.screen_width.store(w, Ordering::Relaxed);
                    rt.screen_height.store(h, Ordering::Relaxed);
                }
            }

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
        assert_eq!(gpui_abi_version(), 2);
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
}
