/* GPUI window system terminal and frame declarations.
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

#ifndef _GPUI_TERM_H_
#define _GPUI_TERM_H_

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "gpui_ffi.h"
#include "gpuigui.h"
#include "frame.h"
#include "character.h"
#include "dispextern.h"
#include "font.h"
#include "systime.h"

struct gpui_image
{
  int width;
  int height;
  bool mono_p;
  uint32_t *pixels;
  uint64_t gpu_image_id;
  struct gpui_image *cached_mask;
  int cached_rotation;
  bool cached_flip;
  bool dirty;
};

struct gpui_bitmap_record
{
  void *img;
  char *file;
  int refcount;
  int height, width, depth;
};

struct gpui_display_info
{
  struct gpui_display_info *next;
  struct terminal *terminal;

  Lisp_Object name_list_element;
  Lisp_Object color_map;

  int n_fonts;

  int smallest_char_width;
  int smallest_font_height;

  struct frame *focused_frame;
  struct frame *focus_event_frame;
  struct frame *last_mouse_glyph_frame;

  struct gpui_bitmap_record *bitmaps;
  ptrdiff_t bitmaps_size;
  ptrdiff_t bitmaps_last;

  int grabbed;
  int n_planes;
  int color_p;

  Lisp_Object rdb;
  Lisp_Object default_name;

  Emacs_Cursor vertical_scroll_bar_cursor;
  Emacs_Cursor horizontal_scroll_bar_cursor;

  Mouse_HLInfo mouse_highlight;

  struct frame *highlight_frame;
  struct frame *last_mouse_frame;
  struct frame *last_mouse_motion_frame;

  int last_mouse_motion_x;
  int last_mouse_motion_y;

  struct gpui_rect last_mouse_glyph;

  double resx, resy;

  Time last_mouse_movement_time;

  Window root_window;

  Emacs_Cursor text_cursor;
  Emacs_Cursor nontext_cursor;
  Emacs_Cursor modeline_cursor;
  Emacs_Cursor hand_cursor;
  Emacs_Cursor hourglass_cursor;
  Emacs_Cursor horizontal_drag_cursor;
  Emacs_Cursor vertical_drag_cursor;
  Emacs_Cursor left_edge_cursor;
  Emacs_Cursor top_left_corner_cursor;
  Emacs_Cursor top_edge_cursor;
  Emacs_Cursor top_right_corner_cursor;
  Emacs_Cursor right_edge_cursor;
  Emacs_Cursor bottom_right_corner_cursor;
  Emacs_Cursor bottom_edge_cursor;
  Emacs_Cursor bottom_left_corner_cursor;
  Emacs_Cursor no_cursor;
};

struct gpui_output
{
  struct gpui_display_info *display_info;

  uint64_t window_id;

  Emacs_Cursor text_cursor;
  Emacs_Cursor nontext_cursor;
  Emacs_Cursor modeline_cursor;
  Emacs_Cursor hand_cursor;
  Emacs_Cursor hourglass_cursor;
  Emacs_Cursor horizontal_drag_cursor;
  Emacs_Cursor vertical_drag_cursor;
  Emacs_Cursor left_edge_cursor;
  Emacs_Cursor top_left_corner_cursor;
  Emacs_Cursor top_edge_cursor;
  Emacs_Cursor top_right_corner_cursor;
  Emacs_Cursor right_edge_cursor;
  Emacs_Cursor bottom_right_corner_cursor;
  Emacs_Cursor bottom_edge_cursor;
  Emacs_Cursor bottom_left_corner_cursor;
  Emacs_Cursor no_cursor;
  Emacs_Cursor current_cursor;

  Emacs_Color cursor_color;
  uint32_t bg_rgb;

  Window parent_desc;

  int fontset;
  int baseline_offset;

  bool_bf hourglass_p : 1;

  double scale_factor;
  double scroll_accum_x;
  double scroll_accum_y;

  struct font *font;

  /* Per-frame scene staging buffer committed at update_end / flush.  */
  struct gpui_draw_op *pending_ops;
  size_t pending_ops_count;
  size_t pending_ops_cap;
  uint8_t *pending_text;
  size_t pending_text_len;
  size_t pending_text_cap;
  bool pending_clear;
  bool pending_dirty;
  bool scroll_bars_dirty;
  int update_depth;
};

struct x_output
{
  /* Unused, makes term.c happy.  */
};

struct scroll_bar
{
  union vectorlike_header header;
  Lisp_Object window;
  Lisp_Object next, prev;
  int top, left, width, height;
  void *scroll_bar;
  int dragging;
  int position;
  int total;
  bool horizontal;
  int page_size;
  uint32_t bar_id;
} GCALIGNED_STRUCT;

#define XSCROLL_BAR(vec) ((struct scroll_bar *) XVECTOR (vec))

#define FRAME_OUTPUT_DATA(f)	((f)->output_data.gpui)
#define FRAME_GPUI_WINDOW(f)	(FRAME_OUTPUT_DATA (f)->window_id)
#define FRAME_NATIVE_WINDOW(f)	((void *) (intptr_t) FRAME_OUTPUT_DATA (f)->window_id)
#define FRAME_DISPLAY_INFO(f)	(FRAME_OUTPUT_DATA (f)->display_info)
#define FRAME_FONT(f)		(FRAME_OUTPUT_DATA (f)->font)
#define FRAME_FONTSET(f)	(FRAME_OUTPUT_DATA (f)->fontset)
#define FRAME_BASELINE_OFFSET(f) (FRAME_OUTPUT_DATA (f)->baseline_offset)
#define FRAME_CURSOR_COLOR(f)	(FRAME_OUTPUT_DATA (f)->cursor_color)

#ifndef RGB_TO_ULONG
#define RGB_TO_ULONG(r, g, b) (((r) << 16) | ((g) << 8) | (b))
#endif
#ifndef RED_FROM_ULONG
#define RED_FROM_ULONG(color)   (((color) >> 16) & 0xff)
#endif
#ifndef GREEN_FROM_ULONG
#define GREEN_FROM_ULONG(color) (((color) >> 8) & 0xff)
#endif
#ifndef BLUE_FROM_ULONG
#define BLUE_FROM_ULONG(color)  ((color) & 0xff)
#endif

extern struct gpui_display_info *x_display_list;
extern frame_parm_handler gpui_frame_parm_handlers[];
extern struct font_driver const gpuifont_driver;

extern int gpui_main_entry (int argc, char **argv, int (*entry) (int, char **));
extern bool gpui_available_p (void);
extern void gpui_shutdown_display (void);

extern struct gpui_display_info *gpui_term_init (void);
extern void mark_gpui_display (void);

extern void *gpui_image_new (int width, int height, bool mono_p);
extern void gpui_image_free (void *img);
extern unsigned long gpui_get_pixel (void *img, int x, int y);
extern void gpui_put_pixel (void *img, int x, int y, unsigned long pixel);
extern ptrdiff_t gpui_image_size_in_bytes (void *img);

extern int gpui_get_color (const char *name, Emacs_Color *color);
extern void gpui_set_name (struct frame *f, Lisp_Object name, bool explicit);
extern void gpui_set_frame_visible_invisible (struct frame *f, bool visible);
extern void gpui_change_tool_bar_height (struct frame *f, int height);
extern void gpui_change_tab_bar_height (struct frame *f, int height);
extern void gpui_clear_under_internal_border (struct frame *f);
extern void gpui_iconify_frame (struct frame *f);
extern void gpui_visualize_frame (struct frame *f);
extern void gpui_unvisualize_frame (struct frame *f);
extern void gpui_free_frame_resources (struct frame *f);
extern double gpui_frame_scale_factor (struct frame *f);
extern void gpui_init_frame_cursors (struct frame *f);
extern void gpui_new_focus_frame (struct gpui_display_info *dpyinfo,
				  struct frame *frame);

extern void syms_of_gpuiterm (void);
extern void syms_of_gpuifns (void);
extern void syms_of_gpuifont (void);
extern void syms_of_gpuiselect (void);
#ifdef HAVE_EXT_MENU_BAR
extern void gpui_activate_menubar (struct frame *f);
#endif
extern uint32_t gpuifont_get_handle (struct font *font);
extern uint32_t gpuifont_decode_charcode (struct font *font,
					   unsigned int code);
extern int gpui_draw_glyphs_text (struct glyph_string *s, int from, int to,
				  int x, int y, bool with_background);

#endif /* _GPUI_TERM_H_ */
