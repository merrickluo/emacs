/* C FFI boundary between GNU Emacs and the Rust GPUI crate.
   Copyright (C) 2026 Free Software Foundation, Inc.

This file is part of GNU Emacs.

GNU Emacs is free software: you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by
the Free Software Foundation, either version 3 of the License, or (at
your option) any later version.

GNU Emacs is distributed in the hope that it will be useful,
but WITHOUT ANY WARRANTY; without even the implied warranty of
MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
GNU General Public License for more details.

You should have received a copy of the GNU General Public License
along with GNU Emacs.  If not, see <https://www.gnu.org/licenses/>.  */

#ifndef _GPUI_FFI_H_
#define _GPUI_FFI_H_

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum gpui_event_kind
{
  GPUI_EVENT_NONE = 0,
  GPUI_EVENT_KEY = 1,
  GPUI_EVENT_RESIZE = 2,
  GPUI_EVENT_CLOSE = 3,
  GPUI_EVENT_FOCUS = 4,
  GPUI_EVENT_MOUSE_BUTTON = 5,
  GPUI_EVENT_MOUSE_MOVE = 6,
  GPUI_EVENT_MOUSE_EXIT = 7,
  GPUI_EVENT_SCROLL = 8,
  GPUI_EVENT_TOUCH_END = 9,
  GPUI_EVENT_SCALE_CHANGED = 10,
  GPUI_EVENT_PREEDIT = 11,
  GPUI_EVENT_TEXT_COMMIT = 12,
  GPUI_EVENT_APPEARANCE = 14,
  GPUI_EVENT_DROP_FILES = 15,
  GPUI_EVENT_SCROLL_BAR = 16,
  GPUI_EVENT_MENU_BAR = 17
};

enum gpui_scroll_bar_part_ffi
{
  GPUI_SB_ABOVE_BEFORE = 0,
  GPUI_SB_BELOW_AFTER = 1,
  GPUI_SB_HANDLE = 2,
  GPUI_SB_END_SCROLL = 3
};

struct gpui_scroll_bar_spec
{
  uint32_t bar_id;
  int32_t x;
  int32_t y;
  int32_t width;
  int32_t height;
  int32_t whole;
  int32_t portion;
  int32_t position;
  uint32_t fg_rgb;
  uint32_t bg_rgb;
  uint8_t horizontal;
  uint8_t _pad[3];
};

enum gpui_menu_item_flags
{
  GPUI_MENU_ENABLED = 1 << 0,
  GPUI_MENU_SEPARATOR = 1 << 1,
  GPUI_MENU_SUBMENU = 1 << 2,
  GPUI_MENU_TOGGLE = 1 << 3,
  GPUI_MENU_RADIO = 1 << 4,
  GPUI_MENU_SELECTED = 1 << 5,
  GPUI_MENU_TITLE = 1 << 6
};

struct gpui_menu_item
{
  int32_t id;
  int32_t parent_id;
  uint32_t flags;
  const char *label;
  const char *shortcut;
};

enum gpui_cursor_style
{
  GPUI_CURSOR_DEFAULT = 0,
  GPUI_CURSOR_TEXT = 1,
  GPUI_CURSOR_HAND = 2,
  GPUI_CURSOR_WAIT = 3,
  GPUI_CURSOR_H_RESIZE = 4,
  GPUI_CURSOR_V_RESIZE = 5,
  GPUI_CURSOR_LEFT_EDGE = 6,
  GPUI_CURSOR_RIGHT_EDGE = 7,
  GPUI_CURSOR_TOP_EDGE = 8,
  GPUI_CURSOR_BOTTOM_EDGE = 9,
  GPUI_CURSOR_TOP_LEFT = 10,
  GPUI_CURSOR_TOP_RIGHT = 11,
  GPUI_CURSOR_BOTTOM_LEFT = 12,
  GPUI_CURSOR_BOTTOM_RIGHT = 13,
  GPUI_CURSOR_HIDDEN = 14
};

enum gpui_modifier_mask
{
  GPUI_MOD_SHIFT = 1 << 0,
  GPUI_MOD_CTRL = 1 << 1,
  GPUI_MOD_META = 1 << 2,
  GPUI_MOD_SUPER = 1 << 3
};

struct gpui_event
{
  uint32_t kind;
  uint32_t code;          /* key code, or 1-based mouse button (1..5) */
  uint32_t modifiers;
  uint8_t is_non_ascii;
  uint8_t focused;        /* focus state, or 1=pressed / 0=released */
  uint8_t scroll_precise; /* 1 = pixel delta, 0 = line delta */
  uint8_t _pad;
  uint64_t window_id;
  int32_t width;          /* resize width, or mouse x (logical px) */
  int32_t height;         /* resize height, or mouse y (logical px) */
  double delta_x;         /* scroll delta X, or scale_factor on SCALE_CHANGED */
  double delta_y;         /* scroll delta Y */
  uint64_t timestamp_ms;
};

struct gpui_monitor_info
{
  int32_t x;
  int32_t y;
  int32_t width;
  int32_t height;
  int32_t work_x;
  int32_t work_y;
  int32_t work_width;
  int32_t work_height;
  double scale_factor;
  uint8_t is_primary;
  uint8_t _pad[7];
  char name[64];
};

struct gpui_font_metrics
{
  uint32_t font_handle;
  int32_t ascent;
  int32_t descent;
  int32_t height;
  int32_t space_width;
  int32_t average_width;
  int32_t min_width;
  int32_t max_width;
  int32_t underline_position;
  int32_t underline_thickness;
  uint8_t is_monospace;
  uint8_t _pad[3];
  char resolved_family[128];
};

struct gpui_glyph_extents
{
  int32_t width;
  int32_t lbearing;
  int32_t rbearing;
  int32_t ascent;
  int32_t descent;
};

struct gpui_font_face_info
{
  int32_t weight;
  int32_t slant;
  int32_t width;
  uint8_t is_monospace;
  uint8_t _pad[3];
};

enum gpui_draw_op_kind
{
  GPUI_OP_FILL_RECT = 1,
  GPUI_OP_STROKE_RECT = 2,
  GPUI_OP_TEXT_RUN = 3,
  GPUI_OP_UNDERLINE = 4,
  GPUI_OP_COPY_RECT = 5,
  GPUI_OP_FRINGE = 6,
  GPUI_OP_IMAGE = 7
};

struct gpui_draw_op
{
  uint32_t kind;
  uint32_t color_rgb;
  int32_t x;
  int32_t y;
  int32_t width;
  int32_t height;
  int32_t baseline_y;
  int32_t src_x;
  int32_t src_y;
  int32_t clip_x;
  int32_t clip_y;
  int32_t clip_w;
  int32_t clip_h;
  uint32_t font_handle;
  uint32_t text_offset;
  uint32_t text_len;
  int32_t thickness;
  uint8_t has_clip;
  uint8_t wavy;
  uint16_t _pad;
  uint64_t image_id;
};

struct gpui_window_config
{
  int32_t x;
  int32_t y;
  int32_t width;
  int32_t height;
  uint32_t bg_rgb;
  uint32_t border_rgb;
  int32_t border_width;
  uint64_t parent_window_id;
  const char *title;
  uint8_t undecorated;
  uint8_t no_accept_focus;
  uint8_t no_focus_on_map;
  uint8_t visible;
  int8_t z_group;          /* -1 = below, 0 = none, 1 = above */
  uint8_t override_redirect;
  uint8_t _pad[2];
};

extern uint32_t gpui_abi_version (void);
extern int gpui_rust_init_ipc (void);
extern void gpui_rust_run_app (void);
extern bool gpui_rust_wait_ready (uint32_t timeout_ms);
extern uint64_t gpui_rust_create_window (int32_t width, int32_t height,
                                         const char *title, uint32_t bg_rgb);
extern uint64_t gpui_rust_create_window_ex (const struct gpui_window_config *cfg);
extern void gpui_rust_destroy_window (uint64_t window_id);
extern void gpui_rust_set_window_title (uint64_t window_id, const char *title);
extern void gpui_rust_set_window_bg (uint64_t window_id, uint32_t bg_rgb);
extern void gpui_rust_resize_window (uint64_t window_id,
                                     int32_t width, int32_t height);
extern void gpui_rust_set_window_position (uint64_t window_id,
                                           int32_t x, int32_t y);
extern void gpui_rust_set_window_visible (uint64_t window_id, bool visible);
extern void gpui_rust_iconify_window (uint64_t window_id);
extern void gpui_rust_set_window_decorations (uint64_t window_id,
                                              bool undecorated);
extern void gpui_rust_raise_lower_window (uint64_t window_id, bool raise);
extern void gpui_rust_set_window_z_group (uint64_t window_id, int8_t z_group);
extern void gpui_rust_set_window_border (uint64_t window_id,
                                         int32_t border_width,
                                         uint32_t border_rgb);
extern void gpui_rust_reparent_window (uint64_t window_id,
                                       uint64_t new_parent_window_id,
                                       int32_t x, int32_t y);
extern void gpui_rust_focus_window (uint64_t window_id);
extern void gpui_rust_set_window_cursor (uint64_t window_id,
                                         uint32_t cursor_style);
extern double gpui_rust_get_window_scale_factor (uint64_t window_id);
extern bool gpui_rust_is_dark_appearance (void);
extern size_t gpui_rust_get_monitors (struct gpui_monitor_info *out_monitors,
                                      size_t max_count);
extern bool gpui_rust_poll_event (struct gpui_event *out_event);
extern void gpui_rust_get_screen_size (int32_t *out_width, int32_t *out_height);
extern void gpui_rust_shutdown (void);

extern size_t gpui_rust_font_family_count (void);
extern bool gpui_rust_font_family_name (size_t index, char *buf,
                                        size_t buf_len);
extern size_t gpui_rust_font_list_faces (const char *family,
                                         struct gpui_font_face_info *out_faces,
                                         size_t max_faces);
extern int gpui_rust_font_family_has_char (const char *family,
                                           uint32_t codepoint);
extern size_t gpui_rust_font_match_families (const char *family,
                                             const char *lang,
                                             const uint32_t *required_chars,
                                             size_t required_count,
                                             int any_char,
                                             char *out_buf,
                                             size_t out_len);
extern bool gpui_rust_font_open (const char *family, int32_t weight,
                                 int32_t slant, float pixel_size,
                                 struct gpui_font_metrics *out);
extern void gpui_rust_font_close (uint32_t font_handle);
extern bool gpui_rust_font_has_char (uint32_t font_handle, uint32_t codepoint);
extern void gpui_rust_font_text_extents (uint32_t font_handle,
                                         const uint32_t *codepoints,
                                         size_t count,
                                         struct gpui_glyph_extents *out);

extern void gpui_rust_commit_ops (uint64_t window_id,
                                  bool clear_all,
                                  uint32_t clear_bg_rgb,
                                  const struct gpui_draw_op *ops,
                                  size_t op_count,
                                  const uint8_t *text_buf,
                                  size_t text_len);
extern uint64_t gpui_rust_image_upload (uint32_t width, uint32_t height,
                                        const uint8_t *bgra_pixels,
                                        size_t byte_len);
extern void gpui_rust_image_release (uint64_t image_id);
extern bool gpui_rust_take_full_redraw_request (uint64_t window_id);

extern size_t gpui_rust_take_event_text (uint32_t text_id,
                                         uint8_t *out_buf,
                                         size_t cap);
extern void gpui_rust_drop_event_text (uint32_t text_id);
extern void gpui_rust_set_ime_cursor_rect (uint64_t window_id,
                                           int32_t x, int32_t y,
                                           int32_t width, int32_t height);
extern void gpui_rust_set_scroll_bars (uint64_t window_id,
                                       const struct gpui_scroll_bar_spec *bars,
                                       size_t count);
extern bool gpui_rust_clipboard_set (bool primary,
                                     const uint8_t *utf8_data,
                                     size_t len);
extern ptrdiff_t gpui_rust_clipboard_get (bool primary,
                                          uint8_t *out_buf,
                                          size_t cap);
struct gpui_frame_stats
{
  uint64_t frames_painted;
  uint64_t last_paint_us;
  uint64_t avg_paint_us;
  uint64_t last_op_count;
  uint64_t fill_batches_merged;
  uint64_t glyph_cache_hits;
  uint64_t glyph_cache_misses;
  uint64_t glyph_cache_entries;
};

extern int32_t gpui_rust_show_popup_menu (uint64_t window_id,
                                          int32_t x, int32_t y,
                                          const char *title,
                                          const struct gpui_menu_item *items,
                                          size_t count);
extern void gpui_rust_set_menu_bar (uint64_t window_id,
                                    const struct gpui_menu_item *items,
                                    size_t count);
extern int32_t gpui_rust_show_dialog (uint64_t window_id,
                                      const char *header,
                                      const char *message,
                                      const struct gpui_menu_item *buttons,
                                      size_t count);
extern void gpui_rust_set_text_rendering_mode (uint32_t mode);
extern bool gpui_rust_get_frame_stats (struct gpui_frame_stats *out);

#ifdef __cplusplus
}
#endif

#endif /* _GPUI_FFI_H_ */
