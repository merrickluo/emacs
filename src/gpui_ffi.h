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

#ifdef __cplusplus
}
#endif

#endif /* _GPUI_FFI_H_ */
