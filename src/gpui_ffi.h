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
  GPUI_EVENT_FOCUS = 4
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
  uint32_t code;
  uint32_t modifiers;
  uint8_t is_non_ascii;
  uint8_t focused;
  uint16_t _pad;
  uint64_t window_id;
  int32_t width;
  int32_t height;
  uint64_t timestamp_ms;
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

enum gpui_draw_op_kind
{
  GPUI_OP_FILL_RECT = 1,
  GPUI_OP_STROKE_RECT = 2,
  GPUI_OP_TEXT_RUN = 3,
  GPUI_OP_UNDERLINE = 4,
  GPUI_OP_COPY_RECT = 5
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
};

extern uint32_t gpui_abi_version (void);
extern int gpui_rust_init_ipc (void);
extern void gpui_rust_run_app (void);
extern bool gpui_rust_wait_ready (uint32_t timeout_ms);
extern uint64_t gpui_rust_create_window (int32_t width, int32_t height,
                                         const char *title, uint32_t bg_rgb);
extern void gpui_rust_destroy_window (uint64_t window_id);
extern void gpui_rust_set_window_title (uint64_t window_id, const char *title);
extern void gpui_rust_set_window_bg (uint64_t window_id, uint32_t bg_rgb);
extern void gpui_rust_resize_window (uint64_t window_id,
                                     int32_t width, int32_t height);
extern void gpui_rust_focus_window (uint64_t window_id);
extern bool gpui_rust_poll_event (struct gpui_event *out_event);
extern void gpui_rust_get_screen_size (int32_t *out_width, int32_t *out_height);
extern void gpui_rust_shutdown (void);

extern size_t gpui_rust_font_family_count (void);
extern bool gpui_rust_font_family_name (size_t index, char *buf,
                                        size_t buf_len);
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

#ifdef __cplusplus
}
#endif

#endif /* _GPUI_FFI_H_ */
