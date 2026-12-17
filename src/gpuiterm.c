/* GPUI window system terminal, event loop, and redisplay bridge.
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

#include <config.h>

#include <math.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "lisp.h"
#include "blockinput.h"
#include "frame.h"
#include "keyboard.h"
#include "process.h"
#include "termhooks.h"
#include "termchar.h"
#include "dispextern.h"
#include "composite.h"
#include "font.h"
#include "fontset.h"
#include "buffer.h"
#include "window.h"
#include "menu.h"
#include "gpui_ffi.h"
#include "gpuiterm.h"

struct gpui_display_info *x_display_list;

char *
get_keysym_name (int keysym)
{
  static char value[16];
  sprintf (value, "%d", keysym);
  return value;
}

static atomic_bool gpui_main_thread_active;
static atomic_bool gpui_shutdown_requested;
static int gpui_event_fd = -1;
static bool any_help_event_p;
#ifdef HAVE_EXT_MENU_BAR
static struct frame *gpui_last_menubar_frame;
static bool gpui_in_set_menubar;
#endif

struct gpui_emacs_thread_args
{
  int argc;
  char **argv;
  int (*entry) (int, char **);
  sigset_t orig_mask;
  int status;
};

static bool
gpui_arg_matches (const char *arg, const char *flag)
{
  size_t len = strlen (flag);
  return strcmp (arg, flag) == 0
    || (strncmp (arg, flag, len) == 0 && arg[len] == '=');
}

static bool
gpui_should_start_gui (int argc, char **argv)
{
#if !defined DARWIN_OS && !defined __APPLE__
  const char *wayland = getenv ("WAYLAND_DISPLAY");
  const char *x11 = getenv ("DISPLAY");

  if ((!wayland || !*wayland) && (!x11 || !*x11))
    return false;
#endif

  for (int i = 1; i < argc && argv[i]; i++)
    {
      const char *a = argv[i];
      if (strcmp (a, "--") == 0)
	break;
      if (gpui_arg_matches (a, "-temacs")
	  || gpui_arg_matches (a, "--temacs")
	  || strcmp (a, "-batch") == 0
	  || strcmp (a, "--batch") == 0
	  || gpui_arg_matches (a, "-script")
	  || gpui_arg_matches (a, "--script")
	  || strcmp (a, "-nw") == 0
	  || strcmp (a, "--no-window-system") == 0
	  || strcmp (a, "-t") == 0
	  || gpui_arg_matches (a, "--terminal")
	  || strcmp (a, "-version") == 0
	  || strcmp (a, "--version") == 0
	  || strcmp (a, "-help") == 0
	  || strcmp (a, "--help") == 0
	  || strcmp (a, "-fingerprint") == 0
	  || strcmp (a, "--fingerprint") == 0
	  || gpui_arg_matches (a, "-daemon")
	  || gpui_arg_matches (a, "--daemon")
	  || gpui_arg_matches (a, "--bg-daemon")
	  || gpui_arg_matches (a, "--fg-daemon"))
	return false;
    }

  return true;
}

static void *
gpui_emacs_thread_main (void *arg)
{
  struct gpui_emacs_thread_args *ctx = arg;

  pthread_sigmask (SIG_SETMASK, &ctx->orig_mask, NULL);
  ctx->status = ctx->entry (ctx->argc, ctx->argv);
  gpui_shutdown_display ();
  return NULL;
}

int
gpui_main_entry (int argc, char **argv, int (*entry) (int, char **))
{
  if (!gpui_should_start_gui (argc, argv))
    return entry (argc, argv);

  int fd = gpui_rust_init_ipc ();
  if (fd < 0)
    return entry (argc, argv);
  gpui_event_fd = fd;

  /* Match PGTK/Cairo linear grayscale antialiasing by default instead
     of GPUI's high-contrast gamma-1.8 text shader; respect explicit
     user environment overrides.  */
  setenv ("GPUI_FONTS_GAMMA", "1.0", 0);
  setenv ("GPUI_FONTS_GRAYSCALE_ENHANCED_CONTRAST", "0.0", 0);

  sigset_t block_set, orig_set;
  sigemptyset (&block_set);
  static const int masked_sigs[] = {
    SIGINT, SIGCHLD, SIGIO, SIGALRM, SIGUSR1, SIGUSR2,
    SIGPIPE, SIGWINCH, SIGPROF, SIGVTALRM, SIGHUP, SIGTERM
  };
  for (size_t i = 0; i < countof (masked_sigs); i++)
    sigaddset (&block_set, masked_sigs[i]);

  if (pthread_sigmask (SIG_BLOCK, &block_set, &orig_set) != 0)
    return entry (argc, argv);

  struct gpui_emacs_thread_args ctx = {
    .argc = argc,
    .argv = argv,
    .entry = entry,
    .orig_mask = orig_set,
    .status = 0,
  };

  pthread_attr_t attr;
  pthread_attr_init (&attr);
  if (pthread_attr_setstacksize (&attr, 32 * 1024 * 1024) != 0)
    pthread_attr_setstacksize (&attr, 16 * 1024 * 1024);

  atomic_store_explicit (&gpui_main_thread_active, true, memory_order_release);

  pthread_t emacs_thread;
  int rc = pthread_create (&emacs_thread, &attr, gpui_emacs_thread_main, &ctx);
  pthread_attr_destroy (&attr);
  if (rc != 0)
    {
      atomic_store_explicit (&gpui_main_thread_active, false, memory_order_release);
      pthread_sigmask (SIG_SETMASK, &orig_set, NULL);
      return entry (argc, argv);
    }

  gpui_rust_run_app ();
  atomic_store_explicit (&gpui_main_thread_active, false, memory_order_release);

  pthread_join (emacs_thread, NULL);
  return ctx.status;
}

bool
gpui_available_p (void)
{
  return atomic_load_explicit (&gpui_main_thread_active, memory_order_acquire);
}

void
gpui_shutdown_display (void)
{
  if (atomic_load_explicit (&gpui_main_thread_active, memory_order_acquire)
      && !atomic_exchange_explicit (&gpui_shutdown_requested, true,
				   memory_order_acq_rel))
    gpui_rust_shutdown ();
}

static struct frame *
gpui_window_to_frame (uint64_t window_id)
{
  Lisp_Object tail, frame;

  if (window_id == 0)
    return NULL;

  FOR_EACH_FRAME (tail, frame)
    {
      struct frame *f = XFRAME (frame);
      if (FRAME_GPUI_P (f) && FRAME_LIVE_P (f)
	  && FRAME_GPUI_WINDOW (f) == window_id)
	return f;
    }

  return NULL;
}

static unsigned int
gpui_modifiers_to_emacs (uint32_t mods)
{
  unsigned int res = 0;

  if (mods & GPUI_MOD_SHIFT)
    res |= shift_modifier;
  if (mods & GPUI_MOD_CTRL)
    res |= ctrl_modifier;
  if (mods & GPUI_MOD_META)
    res |= meta_modifier;
  if (mods & GPUI_MOD_SUPER)
    res |= super_modifier;

  return res;
}

static void
gpui_flush (struct frame *f);
static void
gpui_toggle_invisible_pointer (struct frame *f, bool invisible);

static bool
gpui_frame_is_ancestor (struct frame *ancestor, struct frame *f)
{
  struct frame *cur = f;
  while (cur)
    {
      if (cur == ancestor)
	return true;
      cur = FRAME_PARENT_FRAME (cur);
    }
  return false;
}

static void
gpui_update_highlight_frame (struct gpui_display_info *dpyinfo)
{
  struct frame *old_hl = dpyinfo->highlight_frame;
  struct frame *frame = dpyinfo->focused_frame;

  if (frame && FRAME_LIVE_P (frame))
    {
      dpyinfo->highlight_frame
	= (FRAMEP (FRAME_FOCUS_FRAME (frame))
	   ? XFRAME (FRAME_FOCUS_FRAME (frame))
	   : frame);
      if (!FRAME_LIVE_P (dpyinfo->highlight_frame))
	{
	  fset_focus_frame (frame, Qnil);
	  dpyinfo->highlight_frame = frame;
	}
    }
  else
    dpyinfo->highlight_frame = NULL;

  if (old_hl && FRAME_LIVE_P (old_hl) && old_hl != dpyinfo->highlight_frame)
    {
      gui_update_cursor (old_hl, true);
      gpui_flush (old_hl);
    }
  if (dpyinfo->highlight_frame)
    {
      gui_update_cursor (dpyinfo->highlight_frame, true);
      gpui_flush (dpyinfo->highlight_frame);
    }
}

void
gpui_new_focus_frame (struct gpui_display_info *dpyinfo, struct frame *frame)
{
  if (frame == dpyinfo->focused_frame)
    return;

  dpyinfo->focused_frame = frame;
  gpui_update_highlight_frame (dpyinfo);
#ifdef HAVE_EXT_MENU_BAR
  if (frame && !FRAME_EXTERNAL_MENU_BAR (frame) && gpui_last_menubar_frame)
    free_frame_menubar (gpui_last_menubar_frame);
#endif
}

static bool
gpui_note_mouse_movement (struct frame *f, int x, int y, Time timestamp)
{
  struct gpui_display_info *dpyinfo = FRAME_DISPLAY_INFO (f);
  Mouse_HLInfo *hlinfo = MOUSE_HL_INFO (f);
  struct gpui_rect *r = &dpyinfo->last_mouse_glyph;
  bool sent_help = false;

  if (f->pointer_invisible)
    gpui_toggle_invisible_pointer (f, false);

  dpyinfo->last_mouse_movement_time = timestamp;
  dpyinfo->last_mouse_motion_frame = f;
  dpyinfo->last_mouse_motion_x = x;
  dpyinfo->last_mouse_motion_y = y;

  if (hlinfo->mouse_face_hidden)
    {
      hlinfo->mouse_face_hidden = false;
      clear_mouse_face (hlinfo);
    }

  if (f != dpyinfo->last_mouse_glyph_frame
      || y < FRAME_TOP_MARGIN_HEIGHT (f)
      || x < r->x || x >= r->x + r->width
      || y < r->y || y >= r->y + r->height)
    {
      Lisp_Object frame;

      f->mouse_moved = true;
      previous_help_echo_string = help_echo_string;
      help_echo_string = Qnil;

      note_mouse_highlight (f, x, y);
      remember_mouse_glyph (f, x, y, r);
      dpyinfo->last_mouse_glyph_frame = f;
      gpui_flush (f);

      if (!NILP (help_echo_string) || !NILP (previous_help_echo_string))
	{
	  XSETFRAME (frame, f);
	  any_help_event_p = true;
	  gen_help_event (help_echo_string, frame, help_echo_window,
			  help_echo_object, help_echo_pos);
	  sent_help = true;
	}
    }

  return sent_help;
}

static void
gpui_emit_scroll_event (struct frame *f, struct gpui_event *ev,
			bool horizontal, double delta,
			struct input_event *hold_quit, int *count)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  int unit = max (horizontal ? FRAME_COLUMN_WIDTH (f) : FRAME_LINE_HEIGHT (f),
		  1);
  struct input_event inev;
  double *accum = horizontal ? &out->scroll_accum_x : &out->scroll_accum_y;
  bool emit = false;
  Lisp_Object nlines_obj = Qnil;
  double report_delta = delta;

  if (ev->scroll_precise)
    {
      if (mwheel_coalesce_scroll_events)
	{
	  *accum += delta;
	  if (fabs (*accum) >= unit)
	    {
	      EMACS_INT steps = (EMACS_INT) (fabs (*accum) / unit);
	      nlines_obj = make_fixnum (steps);
	      report_delta = *accum;
	      *accum -= (*accum >= 0 ? (double) steps * unit
				     : -(double) steps * unit);
	      emit = true;
	    }
	}
      else
	emit = true;
    }
  else
    {
      if (!mwheel_coalesce_scroll_events)
	report_delta = delta * unit;
      emit = true;
    }

  if (!emit)
    return;

  EVENT_INIT (inev);
  inev.kind = horizontal ? HORIZ_WHEEL_EVENT : WHEEL_EVENT;
  inev.modifiers = (gpui_modifiers_to_emacs (ev->modifiers)
		    | (report_delta >= 0.0 ? up_modifier : down_modifier));
  XSETINT (inev.x, ev->width);
  XSETINT (inev.y, ev->height);
  XSETFRAME (inev.frame_or_window, f);
  inev.timestamp = ev->timestamp_ms;
  if (ev->scroll_precise || !mwheel_coalesce_scroll_events)
    inev.arg = list3 (nlines_obj,
		      make_float (horizontal ? report_delta : 0.0),
		      make_float (horizontal ? 0.0 : report_delta));
  else
    inev.arg = Qnil;

  kbd_buffer_store_event_hold (&inev, hold_quit);
  (*count)++;
}

static void
gpui_discard_event_text (uint32_t text_id)
{
  if (text_id != 0)
    gpui_rust_drop_event_text (text_id);
}

static Lisp_Object
gpui_take_event_text_lisp (uint32_t text_id)
{
  if (text_id == 0)
    return Qnil;
  size_t len = gpui_rust_take_event_text (text_id, NULL, 0);
  if (len == 0)
    return empty_unibyte_string;

  uint8_t *buf = xmalloc (len);
  size_t copied = gpui_rust_take_event_text (text_id, buf, len);
  Lisp_Object str = copied > 0
    ? make_string ((const char *) buf, (ptrdiff_t) copied)
    : empty_unibyte_string;
  xfree (buf);
  return str;
}

static Lisp_Object
gpui_take_event_paths_lisp (uint32_t text_id)
{
  if (text_id == 0)
    return Qnil;
  size_t len = gpui_rust_take_event_text (text_id, NULL, 0);
  if (len == 0)
    return Qnil;

  char *buf = xmalloc (len + 1);
  size_t copied = gpui_rust_take_event_text (text_id, (uint8_t *) buf, len);
  Lisp_Object list = Qnil;
  size_t pos = 0;

  buf[copied] = '\0';
  while (pos < copied)
    {
      size_t seg_len = strnlen (buf + pos, copied - pos);
      if (seg_len > 0)
	list = Fcons (make_string (buf + pos, (ptrdiff_t) seg_len), list);
      pos += seg_len + 1;
    }

  xfree (buf);
  return Fnreverse (list);
}

static struct frame *
gpui_route_key_target (struct gpui_display_info *dpyinfo, struct frame *f)
{
  if (dpyinfo->focused_frame && FRAME_LIVE_P (dpyinfo->focused_frame)
      && dpyinfo->focused_frame != f
      && !FRAME_NO_ACCEPT_FOCUS (dpyinfo->focused_frame)
      && gpui_frame_is_ancestor (f, dpyinfo->focused_frame))
    return dpyinfo->focused_frame;
  return f;
}

static int
gpui_read_socket (struct terminal *terminal, struct input_event *hold_quit)
{
  struct gpui_display_info *dpyinfo = terminal->display_info.gpui;
  struct gpui_event ev;
  int count = 0;

  if (!dpyinfo)
    return 0;

  block_input ();
  while (gpui_rust_poll_event (&ev))
    {
      struct frame *f = gpui_window_to_frame (ev.window_id);
      struct input_event inev;

      EVENT_INIT (inev);
      inev.kind = NO_EVENT;

      switch (ev.kind)
	{
	case GPUI_EVENT_KEY:
	  if (!f)
	    break;
	  f = gpui_route_key_target (dpyinfo, f);
	  {
	    Mouse_HLInfo *hlinfo = MOUSE_HL_INFO (f);
	    if (!hlinfo->mouse_face_hidden && INTEGERP (Vmouse_highlight))
	      {
		clear_mouse_face (hlinfo);
		hlinfo->mouse_face_hidden = true;
	      }
	  }
	  inev.code = ev.code;
	  if (ev.is_non_ascii)
	    inev.kind = NON_ASCII_KEYSTROKE_EVENT;
	  else
	    inev.kind = (ev.code > 127
			 ? MULTIBYTE_CHAR_KEYSTROKE_EVENT
			 : ASCII_KEYSTROKE_EVENT);
	  inev.timestamp = ev.timestamp_ms;
	  inev.modifiers
	    = (gpui_modifiers_to_emacs (ev.modifiers)
	       | (extra_keyboard_modifiers
		  & (meta_modifier | hyper_modifier
		     | ctrl_modifier | alt_modifier | shift_modifier)));
	  XSETFRAME (inev.frame_or_window, f);
	  break;

	case GPUI_EVENT_RESIZE:
	  if (!f || ev.width <= 0 || ev.height <= 0)
	    break;
	  if (ev.width != FRAME_PIXEL_WIDTH (f)
	      || ev.height != FRAME_PIXEL_HEIGHT (f)
	      || (f->new_size_p
		  && ((f->new_width >= 0 && ev.width != f->new_width)
		      || (f->new_height >= 0 && ev.height != f->new_height))))
	    {
	      change_frame_size (f, ev.width, ev.height, false, true, false);
	      SET_FRAME_GARBAGED (f);
	    }
	  break;

	case GPUI_EVENT_CLOSE:
	  if (!f && ev.window_id == 0)
	    {
	      f = dpyinfo->focus_event_frame;
	      if (!f || !FRAME_LIVE_P (f) || !FRAME_GPUI_P (f))
		f = SELECTED_FRAME ();
	    }
	  if (!f || !FRAME_LIVE_P (f) || !FRAME_GPUI_P (f))
	    break;
	  inev.kind = DELETE_WINDOW_EVENT;
	  inev.timestamp = ev.timestamp_ms;
	  XSETFRAME (inev.frame_or_window, f);
	  break;

	case GPUI_EVENT_FOCUS:
	  if (!f)
	    break;
	  if ((dpyinfo->focus_event_frame != f && ev.focused)
	      || (dpyinfo->focus_event_frame == f && !ev.focused))
	    {
	      gpui_new_focus_frame (dpyinfo, ev.focused ? f : NULL);
	      dpyinfo->focus_event_frame = ev.focused ? f : NULL;
	      inev.kind = ev.focused ? FOCUS_IN_EVENT : FOCUS_OUT_EVENT;
	      inev.timestamp = ev.timestamp_ms;
	      XSETFRAME (inev.frame_or_window, f);
	    }
	  break;

	case GPUI_EVENT_MOUSE_BUTTON:
	  if (!f || ev.code == 0)
	    break;
	  if (f->pointer_invisible)
	    gpui_toggle_invisible_pointer (f, false);
	  {
	    int btn = (int) ev.code;
	    bool pressed = ev.focused != 0;
	    int mods = gpui_modifiers_to_emacs (ev.modifiers);

	    if (pressed && !FRAME_NO_ACCEPT_FOCUS (f)
		&& dpyinfo->focused_frame != f
		&& (FRAME_PARENT_FRAME (f) != NULL
		    || (dpyinfo->focused_frame
			&& FRAME_PARENT_FRAME (dpyinfo->focused_frame) != NULL)))
	      {
		struct input_event focus_ev;
		gpui_new_focus_frame (dpyinfo, f);
		dpyinfo->focus_event_frame = f;
		EVENT_INIT (focus_ev);
		focus_ev.kind = FOCUS_IN_EVENT;
		focus_ev.timestamp = ev.timestamp_ms;
		XSETFRAME (focus_ev.frame_or_window, f);
		kbd_buffer_store_event_hold (&focus_ev, hold_quit);
		count++;
	      }

	    dpyinfo->last_mouse_motion_frame = f;
	    dpyinfo->last_mouse_motion_x = ev.width;
	    dpyinfo->last_mouse_motion_y = ev.height;
	    dpyinfo->last_mouse_movement_time = ev.timestamp_ms;
	    dpyinfo->last_mouse_frame = f;

	    bool tab_bar_p = false;
	    bool tool_bar_p = false;
	    Lisp_Object tab_bar_arg = Qnil;

	    if (WINDOWP (f->tab_bar_window)
		&& WINDOW_TOTAL_LINES (XWINDOW (f->tab_bar_window)))
	      {
		Lisp_Object win
		  = window_from_coordinates (f, ev.width, ev.height,
					     0, true, true, true);
		tab_bar_p = EQ (win, f->tab_bar_window);
		if (tab_bar_p && btn < 4)
		  {
		    tab_bar_arg = handle_tab_bar_click (f, ev.width, ev.height,
							pressed, mods);
		    gpui_flush (f);
		  }
	      }

	    if (WINDOWP (f->tool_bar_window)
		&& WINDOW_TOTAL_LINES (XWINDOW (f->tool_bar_window)))
	      {
		Lisp_Object win
		  = window_from_coordinates (f, ev.width, ev.height,
					     0, true, true, true);
		tool_bar_p = (EQ (win, f->tool_bar_window)
			      && (pressed || f->last_tool_bar_item != -1));
		if (tool_bar_p && btn < 4)
		  {
		    /* Always sync mouse_face highlight on press (before grab)
		       or on release if redisplay cleared mouse_face_window.  */
		    if (pressed
			|| !EQ (MOUSE_HL_INFO (f)->mouse_face_window,
				f->tool_bar_window))
		      note_mouse_highlight (f, ev.width, ev.height);
		    handle_tool_bar_click (f, ev.width, ev.height,
					   pressed, mods);
		    gpui_flush (f);
		    if (!pressed)
		      count++;
		  }
	      }

	    if (pressed)
	      {
		dpyinfo->grabbed |= (1 << btn);
		if (!tab_bar_p)
		  f->last_tab_bar_item = -1;
		if (!tool_bar_p)
		  f->last_tool_bar_item = -1;
	      }
	    else
	      {
		dpyinfo->grabbed &= ~(1 << btn);
		f->last_tab_bar_item = -1;
		f->last_tool_bar_item = -1;
	      }

	    f->mouse_moved = false;
	    dpyinfo->last_mouse_glyph_frame = NULL;

	    if (!(tab_bar_p && NILP (tab_bar_arg)) && !tool_bar_p)
	      {
		inev.kind = MOUSE_CLICK_EVENT;
		inev.code = btn - 1;
		inev.modifiers = (mods | (pressed ? down_modifier : up_modifier));
		XSETINT (inev.x, ev.width);
		XSETINT (inev.y, ev.height);
		XSETFRAME (inev.frame_or_window, f);
		inev.timestamp = ev.timestamp_ms;
		inev.arg = tab_bar_p ? tab_bar_arg : Qnil;
	      }
	  }
	  break;

	case GPUI_EVENT_MOUSE_MOVE:
	  if (!f)
	    break;
	  if (gpui_note_mouse_movement (f, ev.width, ev.height,
					ev.timestamp_ms))
	    count++;
	  break;

	case GPUI_EVENT_MOUSE_EXIT:
	  if (!f)
	    break;
	  note_mouse_highlight (f, -1, -1);
	  gpui_flush (f);
	  dpyinfo->last_mouse_glyph_frame = NULL;
	  if (any_help_event_p)
	    {
	      Lisp_Object frame;
	      XSETFRAME (frame, f);
	      help_echo_string = Qnil;
	      any_help_event_p = false;
	      gen_help_event (Qnil, frame, Qnil, Qnil, 0);
	      count++;
	    }
	  break;

	case GPUI_EVENT_SCROLL:
	  if (!f)
	    break;
	  if (ev.delta_y != 0.0)
	    gpui_emit_scroll_event (f, &ev, false, ev.delta_y,
				    hold_quit, &count);
	  if (ev.delta_x != 0.0)
	    gpui_emit_scroll_event (f, &ev, true, ev.delta_x,
				    hold_quit, &count);
	  break;

	case GPUI_EVENT_TOUCH_END:
	  if (!f)
	    break;
	  FRAME_OUTPUT_DATA (f)->scroll_accum_x = 0.0;
	  FRAME_OUTPUT_DATA (f)->scroll_accum_y = 0.0;
	  inev.kind = TOUCH_END_EVENT;
	  XSETINT (inev.x, ev.width);
	  XSETINT (inev.y, ev.height);
	  XSETFRAME (inev.frame_or_window, f);
	  inev.timestamp = ev.timestamp_ms;
	  break;

	case GPUI_EVENT_SCALE_CHANGED:
	  if (!f || ev.delta_x <= 0.0)
	    break;
	  FRAME_OUTPUT_DATA (f)->scale_factor = ev.delta_x;
	  /* Keep display DPI at logical 96 DPI (matching PGTK on Wayland):
	     GPUI coordinates and font pixel sizes are logical pixels scaled by
	     GPUI on the GPU, so scaling dpyinfo->res{x,y} here would
	     double-scale fonts opened after SCALE_CHANGED.  */
	  SET_FRAME_GARBAGED (f);
	  break;

	case GPUI_EVENT_PREEDIT:
	  if (!f)
	    {
	      gpui_discard_event_text (ev.code);
	      break;
	    }
	  f = gpui_route_key_target (dpyinfo, f);
	  inev.kind = PREEDIT_TEXT_EVENT;
	  inev.code = 0;
	  inev.timestamp = ev.timestamp_ms;
	  XSETFRAME (inev.frame_or_window, f);
	  if (ev.code == 0)
	    inev.arg = Qnil;
	  else
	    {
	      Lisp_Object str = gpui_take_event_text_lisp (ev.code);
	      inev.arg = list1 (Fcons (str, list1 (Fcons (Qul, Qt))));
	    }
	  break;

	case GPUI_EVENT_TEXT_COMMIT:
	  if (!f)
	    {
	      gpui_discard_event_text (ev.code);
	      break;
	    }
	  if (ev.code == 0)
	    break;
	  f = gpui_route_key_target (dpyinfo, f);
	  {
	    Lisp_Object str = gpui_take_event_text_lisp (ev.code);
	    ptrdiff_t nchars = SCHARS (str);
	    for (ptrdiff_t i = 0, i_byte = 0; i < nchars; )
	      {
		int ch = fetch_string_char_advance (str, &i, &i_byte);
		struct input_event ce;
		EVENT_INIT (ce);
		ce.kind = (ch < 128
			   ? ASCII_KEYSTROKE_EVENT
			   : MULTIBYTE_CHAR_KEYSTROKE_EVENT);
		ce.code = (unsigned int) ch;
		ce.modifiers = 0;
		ce.timestamp = ev.timestamp_ms;
		XSETFRAME (ce.frame_or_window, f);
		kbd_buffer_store_event_hold (&ce, hold_quit);
		count++;
	      }
	  }
	  break;

	case GPUI_EVENT_APPEARANCE:
	  inev.kind = TOOLKIT_THEME_CHANGED_EVENT;
	  inev.arg = ev.focused ? Qdark : Qlight;
	  break;

	case GPUI_EVENT_DROP_FILES:
	  if (!f)
	    {
	      gpui_discard_event_text (ev.code);
	      break;
	    }
	  if (ev.code == 0)
	    break;
	  {
	    Lisp_Object files = gpui_take_event_paths_lisp (ev.code);
	    if (!NILP (files))
	      {
		inev.kind = DRAG_N_DROP_EVENT;
		XSETFRAME (inev.frame_or_window, f);
		XSETINT (inev.x, ev.width);
		XSETINT (inev.y, ev.height);
		inev.modifiers = gpui_modifiers_to_emacs (ev.modifiers);
		inev.timestamp = ev.timestamp_ms;
		inev.arg = files;
	      }
	  }
	  break;

	case GPUI_EVENT_SCROLL_BAR:
	  if (!f)
	    break;
	  {
	    struct scroll_bar *bar = NULL;
	    for (Lisp_Object b = FRAME_SCROLL_BARS (f);
		 !NILP (b); b = XSCROLL_BAR (b)->next)
	      {
		if (XSCROLL_BAR (b)->bar_id == ev.code)
		  {
		    bar = XSCROLL_BAR (b);
		    break;
		  }
	      }
	    if (!bar)
	      break;

	    bool horiz = bar->horizontal;
	    inev.kind = horiz
	      ? HORIZONTAL_SCROLL_BAR_CLICK_EVENT
	      : SCROLL_BAR_CLICK_EVENT;
	    inev.code = 0;
	    inev.modifiers = 0;
	    inev.timestamp = ev.timestamp_ms;
	    inev.frame_or_window = bar->window;
	    XSETINT (inev.x, ev.width);
	    XSETINT (inev.y, ev.height);
	    switch (ev.modifiers)
	      {
	      case GPUI_SB_ABOVE_BEFORE:
		inev.part = horiz
		  ? scroll_bar_before_handle
		  : scroll_bar_above_handle;
		break;
	      case GPUI_SB_BELOW_AFTER:
		inev.part = horiz
		  ? scroll_bar_after_handle
		  : scroll_bar_below_handle;
		break;
	      case GPUI_SB_HANDLE:
		inev.part = horiz
		  ? scroll_bar_horizontal_handle
		  : scroll_bar_handle;
		break;
	      default:
		inev.part = scroll_bar_end_scroll;
		break;
	      }
	  }
	  break;

#ifdef HAVE_EXT_MENU_BAR
	case GPUI_EVENT_MENU_BAR:
	  if (!f && ev.window_id == 0)
	    f = SELECTED_FRAME ();
	  if (!f || !FRAME_LIVE_P (f) || !FRAME_GPUI_P (f)
	      || !FRAME_EXTERNAL_MENU_BAR (f))
	    break;
	  {
	    int32_t item_id = (int32_t) ev.code;
	    if (item_id >= 0 && item_id < f->menu_bar_items_used
		&& VECTORP (f->menu_bar_vector))
	      {
		find_and_call_menu_selection (f, f->menu_bar_items_used,
					      f->menu_bar_vector,
					      (void *) (intptr_t) item_id);
		count++;
	      }
	  }
	  break;
#endif

	default:
	  break;
	}

      if (inev.kind != NO_EVENT)
	{
	  kbd_buffer_store_event_hold (&inev, hold_quit);
	  count++;
	}
    }
  unblock_input ();

  return count;
}

static const char *
gpui_cstr_utf8 (Lisp_Object str, char ***pool, size_t *pool_len, size_t *pool_cap)
{
  if (!STRINGP (str))
    return NULL;
  if (STRING_MULTIBYTE (str))
    str = ENCODE_UTF_8 (str);
  char *copy = xstrdup (SSDATA (str));
  if (*pool_len >= *pool_cap)
    {
      *pool_cap = *pool_cap ? *pool_cap * 2 : 32;
      *pool = xrealloc (*pool, *pool_cap * sizeof **pool);
    }
  (*pool)[(*pool_len)++] = copy;
  return copy;
}

static int gpui_popup_activated_flag;

int
popup_activated (void)
{
  return gpui_popup_activated_flag;
}

DEFUN ("menu-or-popup-active-p", Fmenu_or_popup_active_p,
       Smenu_or_popup_active_p, 0, 0, 0,
       doc: /* SKIP: real doc in xmenu.c.  */)
  (void)
{
  return gpui_popup_activated_flag ? Qt : Qnil;
}

static uint32_t
gpui_menu_item_flags (Lisp_Object name, Lisp_Object enable, Lisp_Object def,
		      Lisp_Object type, Lisp_Object selected, bool has_sub)
{
  uint32_t flags = 0;

  if (NILP (def) && STRINGP (name)
      && menu_separator_name_p (SSDATA (name)))
    flags |= GPUI_MENU_SEPARATOR;
  else
    {
      if (!NILP (enable))
	flags |= GPUI_MENU_ENABLED;
      if (has_sub)
	flags |= GPUI_MENU_SUBMENU;
      if (EQ (type, QCtoggle))
	flags |= GPUI_MENU_TOGGLE;
      else if (EQ (type, QCradio))
	flags |= GPUI_MENU_RADIO;
      if (!NILP (selected))
	flags |= GPUI_MENU_SELECTED;
    }

  return flags;
}

static Lisp_Object
gpui_menu_show (struct frame *f, int x, int y, int menuflags,
		Lisp_Object title, const char **error_name)
{
  *error_name = NULL;

  if (menu_items_used <= MENU_ITEMS_PANE_LENGTH)
    {
      *error_name = "Empty menu";
      return Qnil;
    }

  USE_SAFE_ALLOCA;
  struct gpui_menu_item *items;
  int32_t *parent_id_stack;
  Lisp_Object *subprefix_stack;
  SAFE_NALLOCA (items, 1, menu_items_used);
  SAFE_NALLOCA (parent_id_stack, 1, menu_items_used);
  SAFE_NALLOCA (subprefix_stack, 1, menu_items_used);

  char **str_pool = NULL;
  size_t str_pool_len = 0, str_pool_cap = 0;
  size_t count = 0;
  int submenu_depth = 0;
  int32_t cur_parent_id = -1;
  int32_t last_item_id = -1;
  Lisp_Object prefix = Qnil, entry = Qnil;

  for (ptrdiff_t i = 0; i < menu_items_used; )
    {
      if (NILP (AREF (menu_items, i)))
	{
	  parent_id_stack[submenu_depth] = cur_parent_id;
	  cur_parent_id = last_item_id;
	  subprefix_stack[submenu_depth] = prefix;
	  prefix = entry;
	  submenu_depth++;
	  i++;
	}
      else if (EQ (AREF (menu_items, i), Qlambda))
	{
	  if (submenu_depth > 0)
	    {
	      submenu_depth--;
	      cur_parent_id = parent_id_stack[submenu_depth];
	      prefix = subprefix_stack[submenu_depth];
	    }
	  i++;
	}
      else if (EQ (AREF (menu_items, i), Qt))
	{
	  Lisp_Object pane_name = AREF (menu_items, i + MENU_ITEMS_PANE_NAME);
	  prefix = AREF (menu_items, i + MENU_ITEMS_PANE_PREFIX);
	  if (menu_items_n_panes > 1 && STRINGP (pane_name)
	      && SBYTES (pane_name) > 0)
	    {
	      if (count > 0)
		items[count++] = (struct gpui_menu_item) {
		  .id = -1, .parent_id = -1, .flags = GPUI_MENU_SEPARATOR,
		};
	      items[count++] = (struct gpui_menu_item) {
		.id = -1,
		.parent_id = -1,
		.flags = GPUI_MENU_TITLE,
		.label = gpui_cstr_utf8 (pane_name, &str_pool,
					 &str_pool_len, &str_pool_cap),
	      };
	    }
	  i += MENU_ITEMS_PANE_LENGTH;
	}
      else if (EQ (AREF (menu_items, i), Qquote))
	{
	  i += 1;
	}
      else
	{
	  Lisp_Object name = AREF (menu_items, i + MENU_ITEMS_ITEM_NAME);
	  Lisp_Object enable = AREF (menu_items, i + MENU_ITEMS_ITEM_ENABLE);
	  Lisp_Object value = AREF (menu_items, i + MENU_ITEMS_ITEM_VALUE);
	  Lisp_Object descrip = AREF (menu_items, i + MENU_ITEMS_ITEM_EQUIV_KEY);
	  Lisp_Object def = AREF (menu_items, i + MENU_ITEMS_ITEM_DEFINITION);
	  Lisp_Object type = AREF (menu_items, i + MENU_ITEMS_ITEM_TYPE);
	  Lisp_Object selected = AREF (menu_items, i + MENU_ITEMS_ITEM_SELECTED);
	  bool has_sub = (i + MENU_ITEMS_ITEM_LENGTH < menu_items_used
			  && NILP (AREF (menu_items, i + MENU_ITEMS_ITEM_LENGTH)));
	  uint32_t flags = gpui_menu_item_flags (name, enable, def,
						 type, selected, has_sub);

	  entry = value;
	  last_item_id = (int32_t) i;

	  items[count++] = (struct gpui_menu_item) {
	    .id = (int32_t) i,
	    .parent_id = cur_parent_id,
	    .flags = flags,
	    .label = gpui_cstr_utf8 (name, &str_pool,
				     &str_pool_len, &str_pool_cap),
	    .shortcut = gpui_cstr_utf8 (descrip, &str_pool,
					&str_pool_len, &str_pool_cap),
	  };
	  i += MENU_ITEMS_ITEM_LENGTH;
	}
    }

  const char *title_cstr = gpui_cstr_utf8 (title, &str_pool,
					   &str_pool_len, &str_pool_cap);

  unrequest_sigio ();
  gpui_popup_activated_flag++;
  int32_t chosen = gpui_rust_show_popup_menu (FRAME_GPUI_WINDOW (f),
					      x, y, title_cstr,
					      items, count);
  gpui_popup_activated_flag--;
  request_sigio ();

  FRAME_DISPLAY_INFO (f)->grabbed = 0;

  for (size_t s = 0; s < str_pool_len; s++)
    xfree (str_pool[s]);
  xfree (str_pool);

  if (chosen < 0 || chosen >= menu_items_used)
    {
      SAFE_FREE ();
      if (!(menuflags & MENU_FOR_CLICK))
	quit ();
      return Qnil;
    }

  prefix = entry = Qnil;
  submenu_depth = 0;
  for (ptrdiff_t i = 0; i < menu_items_used; )
    {
      if (NILP (AREF (menu_items, i)))
	{
	  subprefix_stack[submenu_depth++] = prefix;
	  prefix = entry;
	  i++;
	}
      else if (EQ (AREF (menu_items, i), Qlambda))
	{
	  prefix = subprefix_stack[--submenu_depth];
	  i++;
	}
      else if (EQ (AREF (menu_items, i), Qt))
	{
	  prefix = AREF (menu_items, i + MENU_ITEMS_PANE_PREFIX);
	  i += MENU_ITEMS_PANE_LENGTH;
	}
      else if (EQ (AREF (menu_items, i), Qquote))
	i += 1;
      else
	{
	  entry = AREF (menu_items, i + MENU_ITEMS_ITEM_VALUE);
	  if (i == (ptrdiff_t) chosen)
	    {
	      if (menuflags & MENU_KEYMAPS)
		{
		  entry = list1 (entry);
		  if (!NILP (prefix))
		    entry = Fcons (prefix, entry);
		  for (int j = submenu_depth - 1; j >= 0; j--)
		    if (!NILP (subprefix_stack[j]))
		      entry = Fcons (subprefix_stack[j], entry);
		}
	      SAFE_FREE ();
	      return entry;
	    }
	  i += MENU_ITEMS_ITEM_LENGTH;
	}
    }

  SAFE_FREE ();
  return Qnil;
}

#ifdef HAVE_EXT_MENU_BAR
static void
gpui_reset_in_set_menubar (void)
{
  gpui_in_set_menubar = false;
}

static void
gpui_push_ffi_item (struct gpui_menu_item **items, size_t *count, size_t *cap,
		    struct gpui_menu_item item)
{
  if (*count >= *cap)
    {
      *cap = *cap ? *cap * 2 : 64;
      *items = xrealloc (*items, *cap * sizeof **items);
    }
  (*items)[(*count)++] = item;
}

void
free_frame_menubar (struct frame *f)
{
  if (!f)
    return;

  f->menu_bar_items_used = 0;
  if (f != gpui_last_menubar_frame)
    return;

  gpui_last_menubar_frame = NULL;
  block_input ();
  gpui_rust_set_menu_bar (0, NULL, 0);
  unblock_input ();
}

void
set_frame_menubar (struct frame *f, bool deep_p)
{
  if (gpui_in_set_menubar || !f || !FRAME_LIVE_P (f) || !FRAME_GPUI_P (f)
      || f != SELECTED_FRAME () || !FRAME_EXTERNAL_MENU_BAR (f)
      || !FRAME_GPUI_WINDOW (f))
    return;

  gpui_in_set_menubar = true;
  specpdl_ref specpdl_count = SPECPDL_INDEX ();
  record_unwind_protect_void (gpui_reset_in_set_menubar);
  record_unwind_current_buffer ();
  specbind (Qinhibit_quit, Qt);
  specbind (Qdebug_on_next_call, Qnil);
  record_unwind_save_match_data ();
  if (NILP (Voverriding_local_map_menu_flag))
    {
      specbind (Qoverriding_terminal_local_map, Qnil);
      specbind (Qoverriding_local_map, Qnil);
    }

  set_buffer_internal_1 (XBUFFER (XWINDOW (FRAME_SELECTED_WINDOW (f))->contents));

  bool owfi = waiting_for_input;
  waiting_for_input = 0;

  XSETFRAME (Vmenu_updating_frame, f);

  if (deep_p)
    {
      safe_run_hooks (Qactivate_menubar_hook);
      safe_run_hooks (Qmenu_bar_update_hook);
      fset_menu_bar_items (f, menu_bar_items (FRAME_MENU_BAR_ITEMS (f)));
    }

  Lisp_Object items = FRAME_MENU_BAR_ITEMS (f);
  if (!VECTORP (items))
    {
      waiting_for_input = owfi;
      unbind_to (specpdl_count, Qnil);
      return;
    }

  USE_SAFE_ALLOCA;
  int previous_menu_items_used = f->menu_bar_items_used;
  Lisp_Object *previous_items;
  SAFE_NALLOCA (previous_items, 1, previous_menu_items_used);
  if (previous_menu_items_used > 0 && VECTORP (f->menu_bar_vector)
      && previous_menu_items_used <= ASIZE (f->menu_bar_vector))
    memcpy (previous_items, xvector_contents (f->menu_bar_vector),
	    previous_menu_items_used * word_size);

  ptrdiff_t subitems = ASIZE (items) / 4;
  int *submenu_start;
  int *submenu_end;
  int *submenu_n_panes;
  SAFE_NALLOCA (submenu_start, 1, subitems + 1);
  SAFE_NALLOCA (submenu_end, 1, subitems);
  SAFE_NALLOCA (submenu_n_panes, 1, subitems);

  save_menu_items ();
  menu_items = f->menu_bar_vector;
  menu_items_allocated = VECTORP (menu_items) ? ASIZE (menu_items) : 0;
  init_menu_items ();

  ptrdiff_t n_submenus = 0;
  for (ptrdiff_t k = 0; k < subitems; k++)
    {
      Lisp_Object key = AREF (items, 4 * k);
      Lisp_Object string = AREF (items, 4 * k + 1);
      Lisp_Object maps = AREF (items, 4 * k + 2);
      if (NILP (string))
	break;

      submenu_start[k] = menu_items_used;
      menu_items_n_panes = 0;
      parse_single_submenu (key, string, maps);
      submenu_n_panes[k] = menu_items_n_panes;
      submenu_end[k] = menu_items_used;
      n_submenus++;
    }

  submenu_start[n_submenus] = -1;
  finish_menu_items ();
  unuse_menu_items ();
  waiting_for_input = owfi;

  ptrdiff_t cmp;
  for (cmp = 0; cmp < previous_menu_items_used; cmp++)
    if (menu_items_used == cmp
	|| !EQ (previous_items[cmp], AREF (menu_items, cmp)))
      break;
  if (cmp == menu_items_used && cmp == previous_menu_items_used
      && cmp > 0 && f == gpui_last_menubar_frame)
    {
      discard_menu_items ();
      SAFE_FREE_UNBIND_TO (specpdl_count, Qnil);
      return;
    }

  fset_menu_bar_vector (f, menu_items);
  f->menu_bar_items_used = menu_items_used;
  gpui_last_menubar_frame = f;

  struct gpui_menu_item *ffi_items = NULL;
  size_t ffi_count = 0, ffi_cap = 0;
  char **str_pool = NULL;
  size_t str_pool_len = 0, str_pool_cap = 0;
  int32_t *parent_id_stack;
  SAFE_NALLOCA (parent_id_stack, 1, menu_items_used + 1);

  for (ptrdiff_t k = 0; k < n_submenus; k++)
    {
      int32_t top_id = -(int32_t) (k + 2);
      Lisp_Object top_label = AREF (items, 4 * k + 1);
      gpui_push_ffi_item (&ffi_items, &ffi_count, &ffi_cap,
			  (struct gpui_menu_item) {
			    .id = top_id,
			    .parent_id = -1,
			    .flags = GPUI_MENU_SUBMENU | GPUI_MENU_ENABLED,
			    .label = gpui_cstr_utf8 (top_label, &str_pool,
						     &str_pool_len,
						     &str_pool_cap),
			    .shortcut = NULL,
			  });

      int submenu_depth = 0;
      int32_t cur_parent_id = top_id;
      int32_t last_item_id = top_id;
      bool seen_top_item = false;

      for (ptrdiff_t i = submenu_start[k]; i < submenu_end[k]; )
	{
	  if (NILP (AREF (menu_items, i)))
	    {
	      parent_id_stack[submenu_depth++] = cur_parent_id;
	      cur_parent_id = last_item_id;
	      i++;
	    }
	  else if (EQ (AREF (menu_items, i), Qlambda))
	    {
	      if (submenu_depth > 0)
		cur_parent_id = parent_id_stack[--submenu_depth];
	      i++;
	    }
	  else if (EQ (AREF (menu_items, i), Qt))
	    {
	      if (submenu_depth == 0 && submenu_n_panes[k] > 1 && seen_top_item)
		gpui_push_ffi_item (&ffi_items, &ffi_count, &ffi_cap,
				    (struct gpui_menu_item) {
				      .id = -1,
				      .parent_id = top_id,
				      .flags = GPUI_MENU_SEPARATOR,
				    });
	      i += MENU_ITEMS_PANE_LENGTH;
	    }
	  else if (EQ (AREF (menu_items, i), Qquote))
	    i += 1;
	  else
	    {
	      Lisp_Object name = AREF (menu_items, i + MENU_ITEMS_ITEM_NAME);
	      Lisp_Object enable = AREF (menu_items, i + MENU_ITEMS_ITEM_ENABLE);
	      Lisp_Object descrip = AREF (menu_items, i + MENU_ITEMS_ITEM_EQUIV_KEY);
	      Lisp_Object def = AREF (menu_items, i + MENU_ITEMS_ITEM_DEFINITION);
	      Lisp_Object type = AREF (menu_items, i + MENU_ITEMS_ITEM_TYPE);
	      Lisp_Object selected = AREF (menu_items, i + MENU_ITEMS_ITEM_SELECTED);
	      bool has_sub = (i + MENU_ITEMS_ITEM_LENGTH < submenu_end[k]
			      && NILP (AREF (menu_items,
					     i + MENU_ITEMS_ITEM_LENGTH)));
	      uint32_t flags = gpui_menu_item_flags (name, enable, def,
						     type, selected, has_sub);
	      last_item_id = (int32_t) i;
	      if (submenu_depth == 0)
		seen_top_item = true;
	      gpui_push_ffi_item (&ffi_items, &ffi_count, &ffi_cap,
				  (struct gpui_menu_item) {
				    .id = (int32_t) i,
				    .parent_id = cur_parent_id,
				    .flags = flags,
				    .label = gpui_cstr_utf8 (name, &str_pool,
							     &str_pool_len,
							     &str_pool_cap),
				    .shortcut = gpui_cstr_utf8 (descrip,
								&str_pool,
								&str_pool_len,
								&str_pool_cap),
				  });
	      i += MENU_ITEMS_ITEM_LENGTH;
	    }
	}
    }

  block_input ();
  gpui_rust_set_menu_bar (FRAME_GPUI_WINDOW (f), ffi_items, ffi_count);
  unblock_input ();

  for (size_t s = 0; s < str_pool_len; s++)
    xfree (str_pool[s]);
  xfree (str_pool);
  xfree (ffi_items);
  SAFE_FREE_UNBIND_TO (specpdl_count, Qnil);
}

void
gpui_activate_menubar (struct frame *f)
{
  if (FRAME_EXTERNAL_MENU_BAR (f))
    set_frame_menubar (f, true);
}
#endif /* HAVE_EXT_MENU_BAR */

static Lisp_Object
gpui_popup_dialog (struct frame *f, Lisp_Object header, Lisp_Object contents)
{
  Lisp_Object title = Fcar (contents);
  CHECK_STRING (title);

  specpdl_ref specpdl_count = SPECPDL_INDEX ();
  record_unwind_protect_void (unuse_menu_items);

  if (NILP (Fcar (Fcdr (contents))))
    contents = list2 (title, Fcons (build_string ("Ok"), Qt));

  list_of_panes (list1 (contents));

  if (menu_items_used <= MENU_ITEMS_PANE_LENGTH)
    {
      unbind_to (specpdl_count, Qnil);
      discard_menu_items ();
      error ("Empty dialog");
    }

  USE_SAFE_ALLOCA;
  struct gpui_menu_item *buttons;
  Lisp_Object *vals;
  SAFE_NALLOCA (buttons, 1, menu_items_used);
  SAFE_NALLOCA (vals, 1, menu_items_used);

  char **str_pool = NULL;
  size_t str_pool_len = 0, str_pool_cap = 0;
  size_t nb_buttons = 0;
  Lisp_Object msg_obj = AREF (menu_items, MENU_ITEMS_PANE_NAME);

  for (ptrdiff_t i = MENU_ITEMS_PANE_LENGTH; i < menu_items_used; )
    {
      Lisp_Object item_name = AREF (menu_items, i + MENU_ITEMS_ITEM_NAME);
      if (NILP (item_name))
	{
	  for (size_t s = 0; s < str_pool_len; s++)
	    xfree (str_pool[s]);
	  xfree (str_pool);
	  SAFE_FREE ();
	  unbind_to (specpdl_count, Qnil);
	  discard_menu_items ();
	  error ("Submenu in dialog items");
	}
      if (EQ (item_name, Qquote))
	{
	  i += 1;
	  continue;
	}
      Lisp_Object enable = AREF (menu_items, i + MENU_ITEMS_ITEM_ENABLE);
      Lisp_Object value = AREF (menu_items, i + MENU_ITEMS_ITEM_VALUE);

      buttons[nb_buttons] = (struct gpui_menu_item) {
	.id = (int32_t) nb_buttons,
	.parent_id = -1,
	.flags = !NILP (enable) ? GPUI_MENU_ENABLED : 0,
	.label = gpui_cstr_utf8 (item_name, &str_pool,
				 &str_pool_len, &str_pool_cap),
      };
      vals[nb_buttons] = value;
      nb_buttons++;
      i += MENU_ITEMS_ITEM_LENGTH;
    }

  const char *hdr = NILP (header) ? "Question" : "Information";
  const char *msg = gpui_cstr_utf8 (msg_obj, &str_pool,
				    &str_pool_len, &str_pool_cap);

  unrequest_sigio ();
  gpui_popup_activated_flag++;
  int32_t chosen = gpui_rust_show_dialog (FRAME_GPUI_WINDOW (f),
					  hdr, msg ? msg : "",
					  buttons, nb_buttons);
  gpui_popup_activated_flag--;
  request_sigio ();

  Lisp_Object result = (chosen >= 0 && (size_t) chosen < nb_buttons)
    ? vals[chosen] : Qnil;

  for (size_t s = 0; s < str_pool_len; s++)
    xfree (str_pool[s]);
  xfree (str_pool);
  SAFE_FREE ();
  unbind_to (specpdl_count, Qnil);
  discard_menu_items ();

  if (chosen < 0 || (size_t) chosen >= nb_buttons)
    quit ();

  return result;
}

static const char *
gpui_get_string_resource (void *rdb, const char *name, const char *class)
{
  ((void) rdb);
  ((void) name);
  ((void) class);
  return NULL;
}

static uint32_t
gpui_pixel_to_rgb (unsigned long pixel)
{
  return (uint32_t) (pixel & 0x00ffffffu);
}

static void
gpui_push_op (struct frame *f, const struct gpui_draw_op *op)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out || !FRAME_GPUI_WINDOW (f))
    return;

  if (out->pending_ops_count == out->pending_ops_cap)
    {
      size_t new_cap = out->pending_ops_cap ? out->pending_ops_cap * 2 : 256;
      out->pending_ops = xrealloc (out->pending_ops,
				   new_cap * sizeof *out->pending_ops);
      out->pending_ops_cap = new_cap;
    }

  out->pending_ops[out->pending_ops_count++] = *op;
  out->pending_dirty = true;
}

static uint32_t
gpui_push_text (struct frame *f, const uint8_t *bytes, size_t len)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out || len == 0)
    return 0;

  if (out->pending_text_len + len > out->pending_text_cap)
    {
      size_t new_cap = out->pending_text_cap ? out->pending_text_cap : 4096;
      while (new_cap < out->pending_text_len + len)
	new_cap *= 2;
      out->pending_text = xrealloc (out->pending_text, new_cap);
      out->pending_text_cap = new_cap;
    }

  uint32_t offset = (uint32_t) out->pending_text_len;
  memcpy (out->pending_text + out->pending_text_len, bytes, len);
  out->pending_text_len += len;
  return offset;
}

static void
gpui_set_op_clip (struct gpui_draw_op *op, const NativeRectangle *clip)
{
  if (clip && clip->width > 0 && clip->height > 0)
    {
      op->has_clip = 1;
      op->clip_x = clip->x;
      op->clip_y = clip->y;
      op->clip_w = clip->width;
      op->clip_h = clip->height;
    }
  else
    op->has_clip = 0;
}

static void
gpui_emit_fill_rect (struct frame *f, int x, int y, int w, int h,
		     unsigned long color, const NativeRectangle *clip)
{
  if (w <= 0 || h <= 0)
    return;
  struct gpui_draw_op op;
  memset (&op, 0, sizeof op);
  op.kind = GPUI_OP_FILL_RECT;
  op.color_rgb = gpui_pixel_to_rgb (color);
  op.x = x;
  op.y = y;
  op.width = w;
  op.height = h;
  gpui_set_op_clip (&op, clip);
  gpui_push_op (f, &op);
}

static void
gpui_emit_stroke_rect (struct frame *f, int x, int y, int w, int h,
		       int thickness, unsigned long color,
		       const NativeRectangle *clip)
{
  if (w <= 0 || h <= 0)
    return;
  struct gpui_draw_op op;
  memset (&op, 0, sizeof op);
  op.kind = GPUI_OP_STROKE_RECT;
  op.color_rgb = gpui_pixel_to_rgb (color);
  op.x = x;
  op.y = y;
  op.width = w;
  op.height = h;
  op.thickness = max (thickness, 1);
  gpui_set_op_clip (&op, clip);
  gpui_push_op (f, &op);
}

static void
gpui_emit_underline (struct frame *f, int x, int y, int w, int thickness,
		     unsigned long color, bool wavy,
		     const NativeRectangle *clip)
{
  if (w <= 0)
    return;
  struct gpui_draw_op op;
  memset (&op, 0, sizeof op);
  op.kind = GPUI_OP_UNDERLINE;
  op.color_rgb = gpui_pixel_to_rgb (color);
  op.x = x;
  op.y = y;
  op.width = w;
  op.height = max (thickness, 1);
  op.thickness = max (thickness, 1);
  op.wavy = wavy ? 1 : 0;
  gpui_set_op_clip (&op, clip);
  gpui_push_op (f, &op);
}

static void
gpui_emit_copy_rect (struct frame *f, int src_x, int src_y,
		     int dst_x, int dst_y, int w, int h)
{
  if (w <= 0 || h <= 0 || (src_x == dst_x && src_y == dst_y))
    return;
  struct gpui_draw_op op;
  memset (&op, 0, sizeof op);
  op.kind = GPUI_OP_COPY_RECT;
  op.color_rgb = gpui_pixel_to_rgb (FRAME_BACKGROUND_PIXEL (f));
  op.src_x = src_x;
  op.src_y = src_y;
  op.x = dst_x;
  op.y = dst_y;
  op.width = w;
  op.height = h;
  gpui_push_op (f, &op);
}

static void
gpui_scroll_run (struct window *w, struct run *run)
{
  struct frame *f = XFRAME (w->frame);
  int x, y, width, height, from_y, to_y, bottom_y;

  window_box (w, ANY_AREA, &x, &y, &width, &height);

  from_y = WINDOW_TO_FRAME_PIXEL_Y (w, run->current_y);
  to_y = WINDOW_TO_FRAME_PIXEL_Y (w, run->desired_y);
  bottom_y = y + height;

  if (to_y < from_y)
    {
      if (from_y + run->height > bottom_y)
	height = bottom_y - from_y;
      else
	height = run->height;

      if (to_y < y)
	{
	  int d = y - to_y;
	  height -= d;
	  to_y += d;
	  from_y += d;
	}
    }
  else
    {
      if (to_y + run->height > bottom_y)
	height = bottom_y - to_y;
      else
	height = run->height;
    }

  block_input ();
  gui_clear_cursor (w);
  if (width > 0 && height > 0 && from_y != to_y)
    gpui_emit_copy_rect (f, x, from_y, x, to_y, width, height);
  unblock_input ();
}

static void
gpui_sync_scroll_bars_now (struct frame *f);

static void
gpui_commit_frame (struct frame *f, bool from_redisplay)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out || !FRAME_GPUI_WINDOW (f))
    return;
  if (out->scroll_bars_dirty)
    gpui_sync_scroll_bars_now (f);
  if (!out->pending_dirty && !out->pending_clear && out->pending_ops_count == 0)
    return;

  bool scene_reset = out->pending_scene_reset;
  bool want_reset = false;
  if (!out->pending_scene_reset
      && gpui_rust_take_full_redraw_request (FRAME_GPUI_WINDOW (f)))
    {
      out->pending_scene_reset = true;
      want_reset = true;
    }
  else if (out->pending_scene_reset)
    (void) gpui_rust_take_full_redraw_request (FRAME_GPUI_WINDOW (f));

  bool do_clear = out->pending_clear || (scene_reset && from_redisplay);
  gpui_rust_commit_ops (FRAME_GPUI_WINDOW (f),
			do_clear,
			out->bg_rgb,
			out->pending_ops,
			out->pending_ops_count,
			out->pending_text,
			out->pending_text_len);
  out->pending_ops_count = 0;
  out->pending_text_len = 0;
  out->pending_clear = false;
  out->pending_dirty = false;
  if (do_clear)
    out->pending_scene_reset = false;

  if (want_reset)
    SET_FRAME_GARBAGED (f);
}

static void
gpui_flush (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out || out->update_depth > 0)
    return;
  gpui_commit_frame (f, false);
}

static void
gpui_update_begin (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (out)
    out->update_depth++;
}

static void
gpui_update_end (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out)
    return;
  if (out->update_depth > 0)
    out->update_depth--;
  if (out->update_depth == 0)
    gpui_commit_frame (f, true);
}

static void
gpui_frame_up_to_date (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (out && out->update_depth == 0)
    gpui_commit_frame (f, true);
}

static void
gpui_clear_frame (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (out)
    {
      out->pending_ops_count = 0;
      out->pending_text_len = 0;
      out->pending_clear = true;
      out->pending_dirty = true;
      out->bg_rgb = gpui_pixel_to_rgb (FRAME_BACKGROUND_PIXEL (f));
    }
  mark_window_cursors_off (XWINDOW (FRAME_ROOT_WINDOW (f)));
  gpui_flush (f);
}

static void
gpui_clear_frame_area (struct frame *f, int x, int y, int width, int height)
{
  gpui_emit_fill_rect (f, x, y, width, height,
		       FRAME_BACKGROUND_PIXEL (f), NULL);
  gpui_flush (f);
}

static void
gpui_after_update_window_line (struct window *w,
			       struct glyph_row *desired_row)
{
  struct frame *f;
  int width, height;

  eassert (w);

  if (!desired_row->mode_line_p && !w->pseudo_window_p)
    desired_row->redraw_fringe_bitmaps_p = true;

  if (windows_or_buffers_changed
      && desired_row->full_width_p
      && (f = XFRAME (w->frame),
	  width = FRAME_INTERNAL_BORDER_WIDTH (f),
	  width != 0)
      && (height = desired_row->visible_height, height > 0))
    {
      int y = WINDOW_TO_FRAME_PIXEL_Y (w, max (0, desired_row->y));
      gpui_clear_frame_area (f, 0, y, width, height);
      gpui_clear_frame_area (f, FRAME_PIXEL_WIDTH (f) - width, y,
			     width, height);
    }
}

void
gpui_clear_under_internal_border (struct frame *f)
{
  if (FRAME_INTERNAL_BORDER_WIDTH (f) <= 0 || !FRAME_FACE_CACHE (f))
    return;

  int border = FRAME_INTERNAL_BORDER_WIDTH (f);
  int width = FRAME_PIXEL_WIDTH (f);
  int height = FRAME_PIXEL_HEIGHT (f);
  int margin = FRAME_TOP_MARGIN_HEIGHT (f);
  int bottom_margin = FRAME_BOTTOM_MARGIN_HEIGHT (f);
  int face_id = (FRAME_PARENT_FRAME (f)
		 ? (!NILP (Vface_remapping_alist)
		    ? lookup_basic_face (NULL, f, CHILD_FRAME_BORDER_FACE_ID)
		    : CHILD_FRAME_BORDER_FACE_ID)
		 : (!NILP (Vface_remapping_alist)
		    ? lookup_basic_face (NULL, f, INTERNAL_BORDER_FACE_ID)
		    : INTERNAL_BORDER_FACE_ID));
  struct face *face = FACE_FROM_ID_OR_NULL (f, face_id);
  unsigned long color = face ? face->background : FRAME_BACKGROUND_PIXEL (f);

  gpui_emit_fill_rect (f, 0, margin, width, border, color, NULL);
  gpui_emit_fill_rect (f, 0, 0, border, height, color, NULL);
  gpui_emit_fill_rect (f, width - border, 0, border, height, color, NULL);
  gpui_emit_fill_rect (f, 0, height - bottom_margin - border,
		       width, border, color, NULL);
}

static void
gpui_merge_cursor_colors (struct glyph_string *s,
			  unsigned long *fg_out,
			  unsigned long *bg_out)
{
  unsigned long bg = FRAME_CURSOR_COLOR (s->f).pixel;
  unsigned long fg = (s->face->background_defaulted_p
		      ? FRAME_BACKGROUND_PIXEL (s->f)
		      : s->face->background);

  if (bg == fg)
    fg = FRAME_BACKGROUND_PIXEL (s->f);
  if (bg == fg)
    fg = s->face->foreground;

  if (bg == s->face->background && fg == s->face->foreground)
    {
      bg = s->face->foreground;
      fg = s->face->background;
    }

  if (fg_out)
    *fg_out = fg;
  if (bg_out)
    *bg_out = bg;
}

static void
gpui_effective_colors (struct glyph_string *s,
		       unsigned long *fg_out,
		       unsigned long *bg_out)
{
  if (s->hl == DRAW_CURSOR)
    gpui_merge_cursor_colors (s, fg_out, bg_out);
  else
    {
      if (fg_out)
	*fg_out = s->face->foreground;
      if (bg_out)
	*bg_out = (s->face->background_defaulted_p
		   ? FRAME_BACKGROUND_PIXEL (s->f)
		   : s->face->background);
    }
}

int
gpui_draw_glyphs_text (struct glyph_string *s, int from, int to,
		       int x, int y, bool with_background)
{
  int n = to - from;
  if (n <= 0 || !s || !s->f)
    return 0;

  NativeRectangle clip;
  get_glyph_string_clip_rect (s, &clip);

  unsigned long fg, bg;
  gpui_effective_colors (s, &fg, &bg);

  if (with_background && !s->background_filled_p)
    {
      gpui_emit_fill_rect (s->f, s->x, s->y, s->background_width, s->height,
			   bg, &clip);
      s->background_filled_p = 1;
    }

  int len_bytes = 0;
  int max_bytes = n * MAX_MULTIBYTE_LENGTH;
  uint8_t stack_buf[512];
  uint8_t *buf = stack_buf;
  if (max_bytes > (int) sizeof stack_buf)
    buf = xmalloc ((size_t) max_bytes);

  for (int i = from; i < to; i++)
    {
      unsigned int code = s->char2b[i];
      if (code == 0 || code == '\n' || code == '\r')
	buf[len_bytes++] = ' ';
      else
	len_bytes += CHAR_STRING ((int) code, buf + len_bytes);
    }

  if (len_bytes > 0)
    {
      uint32_t text_offset = gpui_push_text (s->f, buf, (size_t) len_bytes);
      struct gpui_draw_op op;
      memset (&op, 0, sizeof op);
      op.kind = GPUI_OP_TEXT_RUN;
      op.color_rgb = gpui_pixel_to_rgb (fg);
      op.x = x;
      op.y = s->y;
      op.width = max (s->width, 1);
      op.height = max (s->height, 1);
      op.baseline_y = y;
      op.font_handle = gpuifont_get_handle (s->font);
      op.text_offset = text_offset;
      op.text_len = (uint32_t) len_bytes;
      gpui_set_op_clip (&op, &clip);
      gpui_push_op (s->f, &op);
    }

  if (buf != stack_buf)
    xfree (buf);

  return n;
}

static void
gpui_draw_background_fill (struct glyph_string *s,
			   const NativeRectangle *clip)
{
  if (s->background_filled_p)
    return;

  unsigned long bg;
  gpui_effective_colors (s, NULL, &bg);
  gpui_emit_fill_rect (s->f, s->x, s->y, s->background_width, s->height,
		       bg, clip);
  s->background_filled_p = 1;
}

static void
gpui_draw_glyph_string_foreground (struct glyph_string *s,
				   const NativeRectangle *clip)
{
  struct face *face = s->face;
  int x = s->x;
  if (face->box != FACE_NO_BOX && s->first_glyph->left_box_line_p)
    x += max (face->box_vertical_line_width, 0);

  if (s->font_not_found_p || !s->font)
    {
      unsigned long fg;
      gpui_effective_colors (s, &fg, NULL);
      for (int i = 0; i < s->nchars; i++)
	{
	  struct glyph *g = s->first_glyph + i;
	  gpui_emit_stroke_rect (s->f, x, s->y, g->pixel_width, s->height,
				 1, fg, clip);
	  x += g->pixel_width;
	}
      return;
    }

  struct font *ft = s->font;
  int off = ft->baseline_offset;
  if (ft->vertical_centering)
    off = VCENTER_BASELINE_OFFSET (ft, s->f) - off;
  int y = s->ybase - off;

  bool with_bg = !(s->for_overlaps
		   || (s->background_filled_p && s->hl != DRAW_CURSOR));
  ft->driver->draw (s, 0, s->nchars, x, y, with_bg);

  if (face->overstrike)
    ft->driver->draw (s, 0, s->nchars, x + 1, y, false);
}

static void
gpui_draw_composite_glyph_string_foreground (struct glyph_string *s,
					     const NativeRectangle *clip)
{
  struct face *face = s->face;
  struct font *font = s->font;
  if (!font)
    {
      gpui_draw_glyph_string_foreground (s, clip);
      return;
    }

  int x = s->x;
  if (face->box != FACE_NO_BOX && s->first_glyph->left_box_line_p)
    x += max (face->box_vertical_line_width, 0);

  if (s->cmp_from > 0 && !s->first_glyph->u.cmp.automatic)
    {
      /* Overlap glyphs already handled when drawing the base component.  */
    }
  else if (!s->first_glyph->u.cmp.automatic && s->cmp)
    {
      int y = s->ybase;
      for (int i = 0, j = s->cmp_from; i < s->nchars; i++, j++)
	if (COMPOSITION_GLYPH (s->cmp, j) != '\t')
	  {
	    int xx = x + s->cmp->offsets[j * 2];
	    int yy = y - s->cmp->offsets[j * 2 + 1];
	    font->driver->draw (s, j, j + 1, xx, yy, false);
	    if (face->overstrike)
	      font->driver->draw (s, j, j + 1, xx + 1, yy, false);
	  }
    }
  else if (s->first_glyph->u.cmp.automatic)
    {
      Lisp_Object gstring = composition_gstring_from_id (s->cmp_id);
      int y = s->ybase;
      int width = 0;
      ptrdiff_t i, j;

      for (i = j = s->cmp_from; i < s->cmp_to; i++)
	{
	  Lisp_Object glyph = LGSTRING_GLYPH (gstring, i);
	  if (NILP (LGLYPH_ADJUSTMENT (glyph)))
	    width += LGLYPH_WIDTH (glyph);
	  else
	    {
	      if (j < i)
		{
		  font->driver->draw (s, (int) j, (int) i, x, y, false);
		  if (face->overstrike)
		    font->driver->draw (s, (int) j, (int) i, x + 1, y, false);
		  x += width;
		}
	      int xoff = LGLYPH_XOFF (glyph);
	      int yoff = LGLYPH_YOFF (glyph);
	      int wadjust = LGLYPH_WADJUST (glyph);
	      font->driver->draw (s, (int) i, (int) i + 1,
				  x + xoff, y + yoff, false);
	      if (face->overstrike)
		font->driver->draw (s, (int) i, (int) i + 1,
				    x + xoff + 1, y + yoff, false);
	      x += wadjust;
	      j = i + 1;
	      width = 0;
	    }
	}
      if (j < i)
	{
	  font->driver->draw (s, (int) j, (int) i, x, y, false);
	  if (face->overstrike)
	    font->driver->draw (s, (int) j, (int) i, x + 1, y, false);
	}
    }
}

static void
gpui_draw_glyphless_glyph_string_foreground (struct glyph_string *s,
					     const NativeRectangle *clip)
{
  struct glyph *glyph = s->first_glyph;
  unsigned int char2b[8];
  int x = s->x;
  struct face *face = s->face;
  unsigned long fg;

  if (face && face->box != FACE_NO_BOX && s->first_glyph->left_box_line_p)
    x += max (face->box_vertical_line_width, 0);

  gpui_effective_colors (s, &fg, NULL);
  unsigned int *saved_char2b = s->char2b;
  s->char2b = char2b;

  for (int i = 0; i < s->nchars; i++, glyph++)
    {
      char buf[8];
      const char *str = NULL;
      int len = glyph->u.glyphless.len;

      if (glyph->u.glyphless.method == GLYPHLESS_DISPLAY_ACRONYM)
	{
	  if (len > 0
	      && CHAR_TABLE_P (Vglyphless_char_display)
	      && (CHAR_TABLE_EXTRA_SLOTS (XCHAR_TABLE (Vglyphless_char_display))
		  >= 1))
	    {
	      Lisp_Object acronym
		= (!glyph->u.glyphless.for_no_font
		   ? CHAR_TABLE_REF (Vglyphless_char_display,
				     glyph->u.glyphless.ch)
		   : XCHAR_TABLE (Vglyphless_char_display)->extras[0]);
	      if (CONSP (acronym))
		acronym = XCAR (acronym);
	      if (STRINGP (acronym))
		str = SSDATA (acronym);
	    }
	}
      else if (glyph->u.glyphless.method == GLYPHLESS_DISPLAY_HEX_CODE)
	{
	  unsigned int ch = glyph->u.glyphless.ch;
	  eassume (ch <= MAX_CHAR);
	  snprintf (buf, sizeof buf, "%0*X", ch < 0x10000 ? 4 : 6, ch);
	  str = buf;
	}

      if (str && s->font)
	{
	  int actual_len = min (len, (int) (sizeof char2b / sizeof char2b[0]));
	  int upper_len = (actual_len + 1) / 2;
	  for (int j = 0; j < actual_len; j++)
	    char2b[j] = s->font->driver->encode_char (s->font, str[j]);

	  s->font->driver->draw (s, 0, upper_len,
				 x + glyph->slice.glyphless.upper_xoff,
				 s->ybase + glyph->slice.glyphless.upper_yoff,
				 false);
	  s->font->driver->draw (s, upper_len, actual_len,
				 x + glyph->slice.glyphless.lower_xoff,
				 s->ybase + glyph->slice.glyphless.lower_yoff,
				 false);
	}

      if (glyph->u.glyphless.method != GLYPHLESS_DISPLAY_THIN_SPACE)
	gpui_emit_stroke_rect (s->f, x, s->ybase - glyph->ascent,
			       glyph->pixel_width,
			       glyph->ascent + glyph->descent,
			       1, fg, clip);

      x += glyph->pixel_width;
    }

  s->char2b = saved_char2b;
}

static void
gpui_draw_stretch_glyph_string (struct glyph_string *s,
				const NativeRectangle *clip)
{
  unsigned long bg;
  gpui_effective_colors (s, NULL, &bg);

  if (s->hl == DRAW_CURSOR && !x_stretch_cursor_p)
    {
      int background_width = s->background_width;
      int x = s->x;

      if (!s->row->reversed_p)
	{
	  int left_x = window_box_left_offset (s->w, TEXT_AREA);
	  if (x < left_x)
	    {
	      background_width -= left_x - x;
	      x = left_x;
	    }
	}
      else
	{
	  int right_x = window_box_right (s->w, TEXT_AREA);
	  if (x + background_width > right_x)
	    background_width -= x - right_x;
	  x += background_width;
	}

      int width = min (FRAME_COLUMN_WIDTH (s->f), background_width);
      if (s->row->reversed_p)
	x -= width;

      gpui_emit_fill_rect (s->f, x, s->y, width, s->height, bg, clip);

      if (width < background_width)
	{
	  int rest_x = s->row->reversed_p ? s->x : x + width;
	  int rest_w = background_width - width;
	  unsigned long rest_bg = (s->face->background_defaulted_p
				   ? FRAME_BACKGROUND_PIXEL (s->f)
				   : s->face->background);
	  gpui_emit_fill_rect (s->f, rest_x, s->y, rest_w, s->height,
			       rest_bg, clip);
	}
    }
  else if (!s->background_filled_p)
    {
      int background_width = s->background_width;
      int x = s->x;
      int text_left_x = window_box_left (s->w, TEXT_AREA);

      if (s->area == TEXT_AREA && x < text_left_x && !s->row->mode_line_p)
	{
	  background_width -= text_left_x - x;
	  x = text_left_x;
	}

      if (background_width > 0)
	{
	  unsigned long plain_bg = (s->face->background_defaulted_p
				    ? FRAME_BACKGROUND_PIXEL (s->f)
				    : s->face->background);
	  gpui_emit_fill_rect (s->f, x, s->y, background_width, s->height,
			       plain_bg, clip);
	}
    }

  s->background_filled_p = 1;
}

static void
gpui_draw_string_box (struct glyph_string *s, const NativeRectangle *clip)
{
  struct face *face = s->face;
  int hwidth = max (eabs (face->box_horizontal_line_width), 1);
  int vwidth = max (eabs (face->box_vertical_line_width), 1);
  int last_x = ((s->row->full_width_p && !s->w->pseudo_window_p)
		? WINDOW_RIGHT_EDGE_X (s->w)
		: window_box_right (s->w, s->area));

  struct glyph *last_glyph;
  if (s->cmp || s->img)
    last_glyph = s->first_glyph;
  else
    last_glyph = s->first_glyph + s->nchars - 1;

  int left_x = s->x;
  int right_x = ((s->row->full_width_p && s->extends_to_end_of_line_p)
		 ? last_x
		 : min (last_x, s->x + s->background_width));
  int box_w = right_x - left_x;
  if (box_w <= 0)
    return;

  bool left_p = (s->first_glyph->left_box_line_p
		 || (s->hl == DRAW_MOUSE_FACE
		     && (s->prev == NULL || s->prev->hl != s->hl)));
  bool right_p = (last_glyph->right_box_line_p
		  || (s->hl == DRAW_MOUSE_FACE
		      && (s->next == NULL || s->next->hl != s->hl)));
  unsigned long box_color = face->box_color;

  gpui_emit_fill_rect (s->f, left_x, s->y, box_w, hwidth, box_color, clip);
  gpui_emit_fill_rect (s->f, left_x, s->y + s->height - hwidth,
		       box_w, hwidth, box_color, clip);
  if (left_p)
    gpui_emit_fill_rect (s->f, left_x, s->y, vwidth, s->height,
			 box_color, clip);
  if (right_p)
    gpui_emit_fill_rect (s->f, right_x - vwidth, s->y, vwidth, s->height,
			 box_color, clip);
}

static void
gpui_draw_text_decoration (struct glyph_string *s, int width, int x,
			   const NativeRectangle *clip)
{
  struct face *face = s->face;
  if (s->for_overlaps || width <= 0)
    return;

  unsigned long fg;
  gpui_effective_colors (s, &fg, NULL);

  if (face->underline)
    {
      unsigned long ul_color = fg;
      if (s->hl != DRAW_CURSOR && !face->underline_defaulted_p)
	ul_color = face->underline_color;

      struct font *font = font_for_underline_metrics (s);
      int thickness = (font && font->underline_thickness > 0
		       ? font->underline_thickness : 1);
      int position;
      Lisp_Object val = WINDOW_BUFFER_LOCAL_VALUE (Qunderline_minimum_offset,
						   s->w);
      int minimum_offset = FIXNUMP (val) ? (int) max (0, XFIXNUM (val)) : 1;

      val = WINDOW_BUFFER_LOCAL_VALUE (Qx_underline_at_descent_line, s->w);
      bool at_descent = (!(NILP (val) || BASE_EQ (val, Qunbound))
			 || face->underline_at_descent_line_p);

      val = WINDOW_BUFFER_LOCAL_VALUE (Qx_use_underline_position_properties,
				       s->w);
      bool use_pos = !(NILP (val) || BASE_EQ (val, Qunbound));

      if (at_descent)
	position = ((s->height - thickness)
		    - (s->ybase - s->y)
		    - face->underline_pixels_above_descent_line);
      else if (use_pos && font && font->underline_position >= 0)
	position = font->underline_position;
      else if (font)
	position = (font->descent + 1) / 2;
      else
	position = minimum_offset;

      position = max (position, minimum_offset);
      if (s->y + s->height <= s->ybase + position)
	position = (s->height - 1) - (s->ybase - s->y);
      if (s->y + s->height < s->ybase + position + thickness)
	thickness = (s->y + s->height) - (s->ybase + position);

      int ul_y = s->ybase + position;
      bool wavy = (face->underline == FACE_UNDERLINE_WAVE);
      gpui_emit_underline (s->f, x, ul_y, width, max (thickness, 1),
			   ul_color, wavy, clip);

      if (face->underline == FACE_UNDERLINE_DOUBLE_LINE)
	gpui_emit_underline (s->f, x, ul_y - max (thickness, 1) - 1,
			     width, max (thickness, 1), ul_color, false, clip);
    }

  if (face->overline_p)
    {
      unsigned long ol_color
	= (s->hl != DRAW_CURSOR && !face->overline_color_defaulted_p)
	? face->overline_color : fg;
      gpui_emit_fill_rect (s->f, x, s->y, width, 1, ol_color, clip);
    }

  if (face->strike_through_p)
    {
      unsigned long st_color
	= (s->hl != DRAW_CURSOR && !face->strike_through_color_defaulted_p)
	? face->strike_through_color : fg;
      int sy = s->y + s->height / 2;
      gpui_emit_fill_rect (s->f, x, sy, width, 1, st_color, clip);
    }
}

static void
gpui_emit_image (struct frame *f, uint64_t image_id,
		 int x, int y, int w, int h,
		 const NativeRectangle *clip)
{
  if (image_id == 0 || w <= 0 || h <= 0)
    return;
  struct gpui_draw_op op;
  memset (&op, 0, sizeof op);
  op.kind = GPUI_OP_IMAGE;
  op.image_id = image_id;
  op.x = x;
  op.y = y;
  op.width = w;
  op.height = h;
  gpui_set_op_clip (&op, clip);
  gpui_push_op (f, &op);
}

static uint64_t
gpui_ensure_image_uploaded (struct image *img)
{
  struct gpui_image *pix = img ? img->pixmap : NULL;
  struct gpui_image *mask = img ? img->mask : NULL;

  if (!pix || !pix->pixels || pix->width <= 0 || pix->height <= 0)
    return 0;

  if (pix->gpu_image_id != 0
      && !pix->dirty
      && pix->cached_mask == mask
      && pix->cached_rotation == img->rotation
      && pix->cached_flip == img->flip
      && (!mask || !mask->dirty))
    return pix->gpu_image_id;

  if (pix->gpu_image_id != 0)
    {
      gpui_rust_image_release (pix->gpu_image_id);
      pix->gpu_image_id = 0;
    }

  int sw = pix->width;
  int sh = pix->height;
  int rot = img->rotation;
  bool swap = (rot == 90 || rot == 270);
  int dw = swap ? sh : sw;
  int dh = swap ? sw : sh;
  size_t byte_len = (size_t) dw * (size_t) dh * 4;
  uint8_t *bgra = xmalloc (byte_len);

  for (int sy = 0; sy < sh; sy++)
    for (int sx = 0; sx < sw; sx++)
      {
	int dx, dy;
	switch (rot)
	  {
	  case 90:
	    dx = sh - 1 - sy;
	    dy = sx;
	    break;
	  case 180:
	    dx = sw - 1 - sx;
	    dy = sh - 1 - sy;
	    break;
	  case 270:
	    dx = sy;
	    dy = sw - 1 - sx;
	    break;
	  default:
	    dx = sx;
	    dy = sy;
	    break;
	  }
	if (img->flip)
	  dx = dw - 1 - dx;

	uint32_t px = pix->pixels[(size_t) sy * (size_t) sw + (size_t) sx];
	uint8_t alpha = 0xff;
	if (mask && mask->pixels && sx < mask->width && sy < mask->height)
	  alpha = mask->pixels[(size_t) sy * (size_t) mask->width + (size_t) sx]
	    ? 0xff : 0x00;

	size_t off = ((size_t) dy * (size_t) dw + (size_t) dx) * 4;
	bgra[off + 0] = (uint8_t) (px & 0xffu);
	bgra[off + 1] = (uint8_t) ((px >> 8) & 0xffu);
	bgra[off + 2] = (uint8_t) ((px >> 16) & 0xffu);
	bgra[off + 3] = alpha;
      }

  uint64_t uploaded = gpui_rust_image_upload ((uint32_t) dw, (uint32_t) dh,
					      bgra, byte_len);
  xfree (bgra);

  pix->gpu_image_id = uploaded;
  pix->cached_mask = mask;
  pix->cached_rotation = img->rotation;
  pix->cached_flip = img->flip;
  pix->dirty = false;
  if (mask)
    mask->dirty = false;

  return uploaded;
}

static void
gpui_draw_image_glyph_string (struct glyph_string *s,
			      const NativeRectangle *clip)
{
  gpui_draw_background_fill (s, clip);

  if (!s->img || !s->img->pixmap)
    return;

  struct face *face = s->face;
  int x = s->x;
  int y = s->ybase - image_ascent (s->img, face, &s->slice);

  if (s->slice.x == 0)
    x += s->img->hmargin;
  if (s->slice.y == 0)
    y += s->img->vmargin;
  if (face->box != FACE_NO_BOX
      && s->first_glyph->left_box_line_p
      && s->slice.x == 0)
    x += max (face->box_vertical_line_width, 0);

  Emacs_Rectangle cr, ir, r;
  CONVERT_TO_EMACS_RECT (cr, *clip);
  STORE_NATIVE_RECT (ir, x, y, s->slice.width, s->slice.height);

  if (gui_intersect_rectangles (&cr, &ir, &r)
      && r.width > 0 && r.height > 0)
    {
      uint64_t image_id = gpui_ensure_image_uploaded (s->img);
      if (image_id != 0)
	{
	  NativeRectangle img_clip;
	  CONVERT_FROM_EMACS_RECT (r, img_clip);
	  gpui_emit_image (s->f, image_id,
			   x - s->slice.x, y - s->slice.y,
			   s->img->width, s->img->height,
			   &img_clip);
	}
    }

  if (!s->img->mask && s->hl == DRAW_CURSOR)
    {
      int relief = eabs (s->img->relief);
      gpui_emit_stroke_rect (s->f, x - relief, y - relief,
			     s->slice.width + relief * 2,
			     s->slice.height + relief * 2,
			     1, FRAME_CURSOR_COLOR (s->f).pixel, clip);
    }

  if (s->img->relief
      || s->hl == DRAW_IMAGE_RAISED
      || s->hl == DRAW_IMAGE_SUNKEN)
    {
      int relief = s->img->relief ? eabs (s->img->relief) : 2;
      unsigned long color = (face->background_defaulted_p
			     ? FRAME_BACKGROUND_PIXEL (s->f)
			     : face->background);
      gpui_emit_stroke_rect (s->f, x - relief, y - relief,
			     s->slice.width + relief * 2,
			     s->slice.height + relief * 2,
			     1, color ^ 0x404040u, clip);
    }
}

static void
gpui_draw_glyph_string (struct glyph_string *s)
{
  if (!s || !s->f || !FRAME_GPUI_WINDOW (s->f))
    return;

  prepare_face_for_display (s->f, s->face);
  s->stippled_p = false;

  NativeRectangle clip;
  get_glyph_string_clip_rect (s, &clip);

  if (s->for_overlaps)
    s->background_filled_p = 1;

  switch (s->first_glyph->type)
    {
    case CHAR_GLYPH:
      gpui_draw_background_fill (s, &clip);
      gpui_draw_glyph_string_foreground (s, &clip);
      break;

    case STRETCH_GLYPH:
      gpui_draw_stretch_glyph_string (s, &clip);
      break;

    case COMPOSITE_GLYPH:
      if (s->cmp_from > 0 && !s->first_glyph->u.cmp.automatic)
	s->background_filled_p = 1;
      else
	gpui_draw_background_fill (s, &clip);
      gpui_draw_composite_glyph_string_foreground (s, &clip);
      break;

    case GLYPHLESS_GLYPH:
      gpui_draw_background_fill (s, &clip);
      gpui_draw_glyphless_glyph_string_foreground (s, &clip);
      break;

    case IMAGE_GLYPH:
      gpui_draw_image_glyph_string (s, &clip);
      break;

    default:
      emacs_abort ();
    }

  if (!s->for_overlaps)
    {
      if (s->face->box != FACE_NO_BOX)
	gpui_draw_string_box (s, &clip);
      gpui_draw_text_decoration (s, s->width, s->x, &clip);
    }
}

static void
gpui_compute_glyph_string_overhangs (struct glyph_string *s)
{
  if (s->cmp == NULL
      && (s->first_glyph->type == CHAR_GLYPH
	  || s->first_glyph->type == COMPOSITE_GLYPH))
    {
      struct font_metrics metrics;
      struct font *font = s->font;
      if (font && font->driver && font->driver->text_extents)
	{
	  font->driver->text_extents (font, s->char2b, s->nchars, &metrics);
	  s->right_overhang = (metrics.rbearing > metrics.width
			       ? metrics.rbearing - metrics.width : 0);
	  s->left_overhang = metrics.lbearing < 0 ? -metrics.lbearing : 0;
	}
    }
  else if (s->cmp)
    {
      s->right_overhang = s->cmp->rbearing - s->cmp->pixel_width;
      s->left_overhang = -s->cmp->lbearing;
    }
}

static NativeRectangle
gpui_row_clip_rect (struct window *w, struct glyph_row *row)
{
  NativeRectangle clip;
  int wx, wy, ww;
  window_box (w, TEXT_AREA, &wx, &wy, &ww, 0);
  int y = WINDOW_TO_FRAME_PIXEL_Y (w, max (0, row->y));
  y = max (y, wy);
  clip.x = wx;
  clip.y = y;
  clip.width = ww;
  clip.height = row->visible_height;
  return clip;
}

static void
gpui_draw_window_cursor (struct window *w, struct glyph_row *glyph_row,
			 int x, int y, enum text_cursor_kinds cursor_type,
			 int cursor_width, bool on_p, bool active_p)
{
  ((void) x);
  ((void) y);
  ((void) active_p);

  if (!on_p)
    return;

  struct frame *f = XFRAME (WINDOW_FRAME (w));
  if (!FRAME_GPUI_WINDOW (f))
    return;

  w->phys_cursor_type = cursor_type;
  w->phys_cursor_on_p = true;

  if (glyph_row->exact_window_width_line_p
      && (glyph_row->reversed_p
	  ? (w->phys_cursor.hpos < 0)
	  : (w->phys_cursor.hpos >= glyph_row->used[TEXT_AREA])))
    {
      glyph_row->cursor_in_fringe_p = true;
      draw_fringe_bitmap (w, glyph_row, glyph_row->reversed_p);
      return;
    }

  struct glyph *cursor_glyph = get_phys_cursor_glyph (w);
  switch (cursor_type)
    {
    case HOLLOW_BOX_CURSOR:
      if (cursor_glyph)
	{
	  int cx, cy, ch;
	  get_phys_cursor_geometry (w, glyph_row, cursor_glyph, &cx, &cy, &ch);
	  int wd = w->phys_cursor_width;
	  if ((cursor_glyph->resolved_level & 1) != 0
	      && cursor_glyph->pixel_width > wd)
	    cx += cursor_glyph->pixel_width - wd;
	  NativeRectangle clip = gpui_row_clip_rect (w, glyph_row);
	  gpui_emit_stroke_rect (f, cx, cy, wd, ch, 1,
				 FRAME_CURSOR_COLOR (f).pixel, &clip);
	}
      break;

    case FILLED_BOX_CURSOR:
      draw_phys_cursor_glyph (w, glyph_row, DRAW_CURSOR);
      break;

    case BAR_CURSOR:
    case HBAR_CURSOR:
      if (cursor_glyph)
	{
	  struct face *face = FACE_FROM_ID (f, cursor_glyph->face_id);
	  unsigned long fg = (face->background == FRAME_CURSOR_COLOR (f).pixel
			      ? face->foreground
			      : FRAME_CURSOR_COLOR (f).pixel);
	  NativeRectangle clip = gpui_row_clip_rect (w, glyph_row);
	  if (cursor_type == BAR_CURSOR)
	    {
	      int cx = WINDOW_TEXT_TO_FRAME_PIXEL_X (w, w->phys_cursor.x);
	      int cy = WINDOW_TO_FRAME_PIXEL_Y (w, w->phys_cursor.y);
	      int wd = cursor_width < 0 ? FRAME_CURSOR_WIDTH (f) : cursor_width;
	      wd = min (cursor_glyph->pixel_width, max (wd, 1));
	      w->phys_cursor_width = wd;
	      if ((cursor_glyph->resolved_level & 1) != 0)
		cx += cursor_glyph->pixel_width - wd;
	      gpui_emit_fill_rect (f, cx, cy, wd, glyph_row->height, fg, &clip);
	    }
	  else
	    {
	      int dummy_x, dummy_y, dummy_h;
	      get_phys_cursor_geometry (w, glyph_row, cursor_glyph,
					&dummy_x, &dummy_y, &dummy_h);
	      int ht = cursor_width < 0 ? 2 : max (cursor_width, 1);
	      ht = min (glyph_row->height, ht);
	      int cx = WINDOW_TEXT_TO_FRAME_PIXEL_X (w, w->phys_cursor.x);
	      int cy = WINDOW_TO_FRAME_PIXEL_Y (w, w->phys_cursor.y
						+ glyph_row->height - ht);
	      int wd = max (w->phys_cursor_width, 1);
	      if ((cursor_glyph->resolved_level & 1) != 0
		  && cursor_glyph->pixel_width > wd)
		cx += cursor_glyph->pixel_width - wd;
	      gpui_emit_fill_rect (f, cx, cy, wd, ht, fg, &clip);
	    }
	}
      break;

    case NO_CURSOR:
      w->phys_cursor_width = 0;
      break;

    default:
      emacs_abort ();
    }

  if (w == XWINDOW (f->selected_window))
    {
      int ime_x = WINDOW_TEXT_TO_FRAME_PIXEL_X (w, w->phys_cursor.x);
      int ime_y = WINDOW_TO_FRAME_PIXEL_Y (w, w->phys_cursor.y);
      int ime_w = max (w->phys_cursor_width, 1);
      int ime_h = max (glyph_row->height, FRAME_LINE_HEIGHT (f));
      gpui_rust_set_ime_cursor_rect (FRAME_GPUI_WINDOW (f),
				     ime_x, ime_y, ime_w, ime_h);
    }
}

static void
gpui_draw_vertical_window_border (struct window *w, int x, int y_0, int y_1)
{
  struct frame *f = XFRAME (WINDOW_FRAME (w));
  struct face *face = FACE_FROM_ID_OR_NULL (f, VERTICAL_BORDER_FACE_ID);
  unsigned long color = face ? face->foreground : FRAME_FOREGROUND_PIXEL (f);
  if (y_1 > y_0)
    gpui_emit_fill_rect (f, x, y_0, 1, y_1 - y_0, color, NULL);
}

static void
gpui_draw_window_divider (struct window *w, int x_0, int x_1,
			  int y_0, int y_1)
{
  struct frame *f = XFRAME (WINDOW_FRAME (w));
  struct face *face = FACE_FROM_ID_OR_NULL (f, WINDOW_DIVIDER_FACE_ID);
  struct face *face_first
    = FACE_FROM_ID_OR_NULL (f, WINDOW_DIVIDER_FIRST_PIXEL_FACE_ID);
  struct face *face_last
    = FACE_FROM_ID_OR_NULL (f, WINDOW_DIVIDER_LAST_PIXEL_FACE_ID);
  unsigned long color = face ? face->foreground : FRAME_FOREGROUND_PIXEL (f);
  unsigned long color_first
    = face_first ? face_first->foreground : FRAME_FOREGROUND_PIXEL (f);
  unsigned long color_last
    = face_last ? face_last->foreground : FRAME_FOREGROUND_PIXEL (f);
  int dx = x_1 - x_0;
  int dy = y_1 - y_0;
  if (dx <= 0 || dy <= 0)
    return;

  if (dy > dx && dx >= 3)
    {
      gpui_emit_fill_rect (f, x_0, y_0, 1, dy, color_first, NULL);
      gpui_emit_fill_rect (f, x_0 + 1, y_0, dx - 2, dy, color, NULL);
      gpui_emit_fill_rect (f, x_1 - 1, y_0, 1, dy, color_last, NULL);
    }
  else if (dx > dy && dy >= 3)
    {
      gpui_emit_fill_rect (f, x_0, y_0, dx, 1, color_first, NULL);
      gpui_emit_fill_rect (f, x_0, y_0 + 1, dx, dy - 2, color, NULL);
      gpui_emit_fill_rect (f, x_0, y_1 - 1, dx, 1, color_last, NULL);
    }
  else
    gpui_emit_fill_rect (f, x_0, y_0, dx, dy, color, NULL);
}

static void
gpui_draw_fringe_bitmap (struct window *w, struct glyph_row *row,
			 struct draw_fringe_bitmap_params *p)
{
  struct frame *f = XFRAME (WINDOW_FRAME (w));
  if (!FRAME_GPUI_WINDOW (f) || !p)
    return;

  NativeRectangle clip;
  int wx, wy, ww;
  window_box (w, ANY_AREA, &wx, &wy, &ww, 0);
  int ry = WINDOW_TO_FRAME_PIXEL_Y (w, max (0, row->y));
  clip.x = wx;
  clip.y = max (wy, ry);
  clip.width = ww;
  clip.height = row->visible_height;

  if (clip.width <= 0 || clip.height <= 0)
    return;

  if (p->bx >= 0 && !p->overlay_p)
    gpui_emit_fill_rect (f, p->bx, p->by, p->nx, p->ny,
			 p->face->background, &clip);

  if (p->which && p->bits && p->wd > 0 && p->h > 0)
    {
      unsigned long fg = (p->cursor_p
			  ? (p->overlay_p
			     ? p->face->background
			     : FRAME_CURSOR_COLOR (f).pixel)
			  : p->face->foreground);

      if (!p->overlay_p)
	gpui_emit_fill_rect (f, p->x, p->y, p->wd, p->h,
			     p->face->background, &clip);

      size_t n_rows = (size_t) p->h;
      uint8_t *row_bytes = alloca (n_rows * 2);
      const unsigned short *src = p->bits + p->dh;
      for (size_t i = 0; i < n_rows; i++)
	{
	  uint16_t v = src[i];
	  row_bytes[i * 2 + 0] = (uint8_t) (v & 0xffu);
	  row_bytes[i * 2 + 1] = (uint8_t) ((v >> 8) & 0xffu);
	}

      struct gpui_draw_op op;
      memset (&op, 0, sizeof op);
      op.kind = GPUI_OP_FRINGE;
      op.color_rgb = gpui_pixel_to_rgb (fg);
      op.x = p->x;
      op.y = p->y;
      op.width = p->wd;
      op.height = p->h;
      op.text_offset = gpui_push_text (f, row_bytes, n_rows * 2);
      op.text_len = (uint32_t) (n_rows * 2);
      gpui_set_op_clip (&op, &clip);
      gpui_push_op (f, &op);
    }
}

static void
gpui_define_fringe_bitmap (int which, unsigned short *bits, int h, int wd)
{
  ((void) which);
  ((void) bits);
  ((void) h);
  ((void) wd);
}

static void
gpui_destroy_fringe_bitmap (int which)
{
  ((void) which);
}

#define GPUI_CURSOR_HANDLE(code) ((Emacs_Cursor) (intptr_t) ((code) + 1))

static uint32_t
gpui_cursor_handle_to_style (Emacs_Cursor cursor)
{
  uintptr_t raw = (uintptr_t) cursor;
  return raw > 0 ? (uint32_t) (raw - 1) : GPUI_CURSOR_DEFAULT;
}

void
gpui_init_frame_cursors (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  struct gpui_display_info *dpyinfo = FRAME_DISPLAY_INFO (f);

  out->text_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_TEXT);
  out->nontext_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_DEFAULT);
  out->modeline_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_DEFAULT);
  out->hand_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_HAND);
  out->hourglass_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_WAIT);
  out->horizontal_drag_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_H_RESIZE);
  out->vertical_drag_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_V_RESIZE);
  out->left_edge_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_LEFT_EDGE);
  out->right_edge_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_RIGHT_EDGE);
  out->top_edge_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_TOP_EDGE);
  out->bottom_edge_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_BOTTOM_EDGE);
  out->top_left_corner_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_TOP_LEFT);
  out->top_right_corner_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_TOP_RIGHT);
  out->bottom_left_corner_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_BOTTOM_LEFT);
  out->bottom_right_corner_cursor
    = GPUI_CURSOR_HANDLE (GPUI_CURSOR_BOTTOM_RIGHT);
  out->no_cursor = GPUI_CURSOR_HANDLE (GPUI_CURSOR_HIDDEN);
  out->current_cursor = out->nontext_cursor;

  if (dpyinfo && !dpyinfo->text_cursor)
    {
      dpyinfo->text_cursor = out->text_cursor;
      dpyinfo->nontext_cursor = out->nontext_cursor;
      dpyinfo->modeline_cursor = out->modeline_cursor;
      dpyinfo->hand_cursor = out->hand_cursor;
      dpyinfo->hourglass_cursor = out->hourglass_cursor;
      dpyinfo->horizontal_drag_cursor = out->horizontal_drag_cursor;
      dpyinfo->vertical_drag_cursor = out->vertical_drag_cursor;
      dpyinfo->left_edge_cursor = out->left_edge_cursor;
      dpyinfo->right_edge_cursor = out->right_edge_cursor;
      dpyinfo->top_edge_cursor = out->top_edge_cursor;
      dpyinfo->bottom_edge_cursor = out->bottom_edge_cursor;
      dpyinfo->top_left_corner_cursor = out->top_left_corner_cursor;
      dpyinfo->top_right_corner_cursor = out->top_right_corner_cursor;
      dpyinfo->bottom_left_corner_cursor = out->bottom_left_corner_cursor;
      dpyinfo->bottom_right_corner_cursor = out->bottom_right_corner_cursor;
      dpyinfo->no_cursor = out->no_cursor;
    }
}

double
gpui_frame_scale_factor (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (out && out->scale_factor > 0.0)
    return out->scale_factor;
  return 1.0;
}

static void
gpui_define_frame_cursor (struct frame *f, Emacs_Cursor cursor)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out)
    return;

  if (!f->pointer_invisible && !out->hourglass_p
      && out->current_cursor != cursor && FRAME_GPUI_WINDOW (f))
    gpui_rust_set_window_cursor (FRAME_GPUI_WINDOW (f),
				 gpui_cursor_handle_to_style (cursor));

  out->current_cursor = cursor;
}

static void
gpui_toggle_invisible_pointer (struct frame *f, bool invisible)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out)
    return;

  f->pointer_invisible = invisible;
  if (FRAME_GPUI_WINDOW (f) && !out->hourglass_p)
    {
      Emacs_Cursor cursor = invisible ? out->no_cursor : out->current_cursor;
      gpui_rust_set_window_cursor (FRAME_GPUI_WINDOW (f),
				   gpui_cursor_handle_to_style (cursor));
    }
}

static void
gpui_ring_bell (struct frame *f)
{
  ((void) f);
}

static void
gpui_show_hourglass (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out || out->hourglass_p)
    return;
  out->hourglass_p = true;
  if (FRAME_GPUI_WINDOW (f))
    gpui_rust_set_window_cursor (FRAME_GPUI_WINDOW (f), GPUI_CURSOR_WAIT);
}

static void
gpui_hide_hourglass (struct frame *f)
{
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (!out || !out->hourglass_p)
    return;
  out->hourglass_p = false;
  if (FRAME_GPUI_WINDOW (f) && !f->pointer_invisible)
    gpui_rust_set_window_cursor (FRAME_GPUI_WINDOW (f),
				 gpui_cursor_handle_to_style (out->current_cursor));
}

static void
gpui_free_pixmap (struct frame *f, Emacs_Pixmap pixmap)
{
  ((void) f);
  gpui_image_free (pixmap);
}

static Lisp_Object
gpui_new_font (struct frame *f, Lisp_Object font_object, int fontset)
{
  struct font *font = XFONT_OBJECT (font_object);
  int ascent, descent;

  if (fontset < 0)
    fontset = fontset_from_font (font_object);
  FRAME_FONTSET (f) = fontset;

  if (FRAME_FONT (f) == font)
    return font_object;

  FRAME_FONT (f) = font;
  FRAME_BASELINE_OFFSET (f) = font->baseline_offset;
  FRAME_COLUMN_WIDTH (f) = font->average_width;
  get_font_ascent_descent (font, &ascent, &descent);
  FRAME_LINE_HEIGHT (f) = ascent + descent;

  if (FRAME_GPUI_WINDOW (f) && !FRAME_TOOLTIP_P (f))
    adjust_frame_size (f, FRAME_COLS (f) * FRAME_COLUMN_WIDTH (f),
		       FRAME_LINES (f) * FRAME_LINE_HEIGHT (f),
		       3, false, Qfont);

  return font_object;
}

static void
gpui_default_font_parameter (struct frame *f, Lisp_Object parms)
{
  struct gpui_display_info *dpyinfo = FRAME_DISPLAY_INFO (f);
  Lisp_Object font_param = gui_display_get_arg (dpyinfo, parms, Qfont,
						NULL, NULL, RES_TYPE_STRING);
  Lisp_Object font = Qnil;

  if (BASE_EQ (font_param, Qunbound))
    font_param = Qnil;

  font = (!NILP (font_param)
	  ? font_param
	  : gui_display_get_arg (dpyinfo, parms, Qfont,
				 "font", "Font", RES_TYPE_STRING));

  if (!FONTP (font) && !STRINGP (font))
    {
      font = font_open_by_name (f, build_unibyte_string ("monospace-14"));
      if (NILP (font))
	error ("No suitable font was found");
    }

  gui_default_parameter (f, parms, Qfont, font, "font", "Font",
			 RES_TYPE_STRING);
}

int
gpui_get_color (const char *name, Emacs_Color *color)
{
  unsigned short r16, g16, b16;

  if (!name)
    return 1;

  if (parse_color_spec (name, &r16, &g16, &b16))
    {
      color->pixel = RGB_TO_ULONG (r16 / 256, g16 / 256, b16 / 256);
      color->red = r16;
      color->green = g16;
      color->blue = b16;
      return 0;
    }

  if (x_display_list && !NILP (x_display_list->color_map))
    {
      for (Lisp_Object tem = x_display_list->color_map;
	   CONSP (tem); tem = XCDR (tem))
	{
	  Lisp_Object col = XCAR (tem);
	  if (CONSP (col) && !xstrcasecmp (SSDATA (XCAR (col)), name))
	    {
	      unsigned long clr = (unsigned long) XFIXNUM (XCDR (col));
	      color->pixel = clr;
	      color->red = RED_FROM_ULONG (clr) * 257;
	      color->green = GREEN_FROM_ULONG (clr) * 257;
	      color->blue = BLUE_FROM_ULONG (clr) * 257;
	      return 0;
	    }
	}
    }

  static const struct
  {
    const char *name;
    unsigned char r, g, b;
  } fallback_colors[] = {
    { "black", 0, 0, 0 },
    { "white", 255, 255, 255 },
    { "grey", 190, 190, 190 },
    { "gray", 190, 190, 190 },
    { "grey75", 191, 191, 191 },
    { "red", 255, 0, 0 },
    { "green", 0, 255, 0 },
    { "blue", 0, 0, 255 },
  };

  for (size_t i = 0; i < countof (fallback_colors); i++)
    if (!xstrcasecmp (fallback_colors[i].name, name))
      {
	color->pixel = RGB_TO_ULONG (fallback_colors[i].r,
				     fallback_colors[i].g,
				     fallback_colors[i].b);
	color->red = fallback_colors[i].r * 257;
	color->green = fallback_colors[i].g * 257;
	color->blue = fallback_colors[i].b * 257;
	return 0;
      }

  return 1;
}

static bool
gpui_defined_color (struct frame *f, const char *color_name,
		    Emacs_Color *color_def, bool alloc, bool makeIndex)
{
  ((void) f);
  ((void) alloc);
  ((void) makeIndex);

  if (gpui_get_color (color_name, color_def) == 0)
    return true;

  return false;
}

static void
gpui_query_frame_background_color (struct frame *f, Emacs_Color *bgcolor)
{
  unsigned long pixel = FRAME_BACKGROUND_PIXEL (f);
  bgcolor->pixel = pixel;
  bgcolor->red = RED_FROM_ULONG (pixel) * 257;
  bgcolor->green = GREEN_FROM_ULONG (pixel) * 257;
  bgcolor->blue = BLUE_FROM_ULONG (pixel) * 257;
}

static void
gpui_set_window_size (struct frame *f, bool change_gravity,
		      int width, int height)
{
  ((void) change_gravity);

  block_input ();

  change_frame_size (f, width, height, false, false, false);

  if (FRAME_GPUI_WINDOW (f))
    gpui_rust_resize_window (FRAME_GPUI_WINDOW (f), width, height);

  unblock_input ();
}

static void
gpui_set_frame_offset (struct frame *f, int x, int y, int change_gravity)
{
  if (change_gravity > 0)
    {
      f->left_pos = x;
      f->top_pos = y;
      f->size_hint_flags &= ~(XNegative | YNegative);
      if (x < 0)
	f->size_hint_flags |= XNegative;
      if (y < 0)
	f->size_hint_flags |= YNegative;
      f->win_gravity = NorthWestGravity;
    }

  if (change_gravity != 0 && FRAME_GPUI_WINDOW (f))
    gpui_rust_set_window_position (FRAME_GPUI_WINDOW (f),
				   f->left_pos, f->top_pos);
}

void
gpui_set_frame_visible_invisible (struct frame *f, bool visible)
{
  if (visible)
    gpui_visualize_frame (f);
  else
    gpui_unvisualize_frame (f);
}

void
gpui_iconify_frame (struct frame *f)
{
  if (FRAME_ICONIFIED_P (f))
    return;
  SET_FRAME_VISIBLE (f, false);
  SET_FRAME_ICONIFIED (f, true);
  if (FRAME_GPUI_WINDOW (f))
    gpui_rust_iconify_window (FRAME_GPUI_WINDOW (f));
}

void
gpui_visualize_frame (struct frame *f)
{
  if (!FRAME_VISIBLE_P (f))
    {
      SET_FRAME_VISIBLE (f, true);
      SET_FRAME_ICONIFIED (f, false);
      SET_FRAME_GARBAGED (f);
    }
  if (FRAME_GPUI_WINDOW (f))
    gpui_rust_set_window_visible (FRAME_GPUI_WINDOW (f), true);
}

void
gpui_unvisualize_frame (struct frame *f)
{
  if (FRAME_VISIBLE_P (f))
    SET_FRAME_VISIBLE (f, false);
  if (FRAME_GPUI_WINDOW (f))
    gpui_rust_set_window_visible (FRAME_GPUI_WINDOW (f), false);
}

static void
gpui_focus_frame (struct frame *f, bool noactivate)
{
  if (!f || FRAME_NO_ACCEPT_FOCUS (f))
    return;

  struct gpui_display_info *dpyinfo = FRAME_DISPLAY_INFO (f);
  gpui_new_focus_frame (dpyinfo, f);

  if (!noactivate && FRAME_GPUI_WINDOW (f))
    {
      gpui_rust_focus_window (FRAME_GPUI_WINDOW (f));
      if (FRAME_PARENT_FRAME (f))
	gpui_rust_raise_lower_window (FRAME_GPUI_WINDOW (f), true);
    }
}

static void
gpui_frame_rehighlight (struct frame *f)
{
  if (!f || !FRAME_LIVE_P (f))
    return;
  gpui_update_highlight_frame (FRAME_DISPLAY_INFO (f));
}

static void
gpui_frame_raise_lower (struct frame *f, bool raise_flag)
{
  if (FRAME_GPUI_WINDOW (f))
    gpui_rust_raise_lower_window (FRAME_GPUI_WINDOW (f), raise_flag);
}

static Lisp_Object
gpui_get_focus_frame (struct frame *f)
{
  struct frame *focus = FRAME_DISPLAY_INFO (f)->focused_frame;
  Lisp_Object lisp_focus;

  if (!focus)
    return Qnil;
  XSETFRAME (lisp_focus, focus);
  return lisp_focus;
}

static void
gpui_mouse_position (struct frame **fp, int insist, Lisp_Object *bar_window,
		     enum scroll_bar_part *part, Lisp_Object *x,
		     Lisp_Object *y, Time *timestamp)
{
  struct gpui_display_info *dpyinfo = FRAME_DISPLAY_INFO (*fp);
  struct frame *f1 = NULL;
  Lisp_Object tail, frame;

  block_input ();

  FOR_EACH_FRAME (tail, frame)
    {
      struct frame *f = XFRAME (frame);
      if (FRAME_GPUI_P (f) && FRAME_DISPLAY_INFO (f) == dpyinfo)
	f->mouse_moved = false;
    }

  if (gui_mouse_grabbed (dpyinfo)
      && !EQ (track_mouse, Qdropping)
      && !EQ (track_mouse, Qdrag_source)
      && dpyinfo->last_mouse_frame
      && FRAME_LIVE_P (dpyinfo->last_mouse_frame))
    f1 = dpyinfo->last_mouse_frame;
  else if (dpyinfo->last_mouse_motion_frame
	   && FRAME_LIVE_P (dpyinfo->last_mouse_motion_frame))
    f1 = dpyinfo->last_mouse_motion_frame;
  else if (insist > 0 && FRAME_GPUI_P (SELECTED_FRAME ()))
    f1 = SELECTED_FRAME ();

  if (!f1 || !FRAME_GPUI_P (f1))
    {
      *fp = NULL;
      unblock_input ();
      return;
    }

  remember_mouse_glyph (f1, dpyinfo->last_mouse_motion_x,
			dpyinfo->last_mouse_motion_y,
			&dpyinfo->last_mouse_glyph);
  dpyinfo->last_mouse_glyph_frame = f1;

  *bar_window = Qnil;
  *part = scroll_bar_nowhere;
  *fp = f1;
  XSETINT (*x, dpyinfo->last_mouse_motion_x);
  XSETINT (*y, dpyinfo->last_mouse_motion_y);
  *timestamp = dpyinfo->last_mouse_movement_time;

  unblock_input ();
}

void
frame_set_mouse_pixel_position (struct frame *f, int pix_x, int pix_y)
{
  ((void) f);
  ((void) pix_x);
  ((void) pix_y);
}

void
gpui_set_name (struct frame *f, Lisp_Object name, bool explicit)
{
  ((void) explicit);
  if (STRINGP (name) && FRAME_GPUI_WINDOW (f))
    gpui_rust_set_window_title (FRAME_GPUI_WINDOW (f),
				SSDATA (ENCODE_UTF_8 (name)));
}

static void
gpui_implicitly_set_name (struct frame *f, Lisp_Object arg, Lisp_Object oldval)
{
  ((void) oldval);
  if (EQ (f->name, arg))
    return;
  fset_name (f, arg);
  if (NILP (f->title))
    gpui_set_name (f, arg, false);
}

static uint32_t gpui_next_scroll_bar_id = 1;

static void
gpui_sync_scroll_bars_now (struct frame *f)
{
  if (!f || !FRAME_GPUI_WINDOW (f))
    return;

  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (out)
    out->scroll_bars_dirty = false;

  size_t count = 0;
  for (Lisp_Object b = FRAME_SCROLL_BARS (f);
       !NILP (b); b = XSCROLL_BAR (b)->next)
    count++;

  uint32_t fg = (uint32_t) (FRAME_FOREGROUND_PIXEL (f) & 0x00ffffffu);
  uint32_t bg = FRAME_OUTPUT_DATA (f)->bg_rgb & 0x00ffffffu;

  if (count == 0)
    {
      gpui_rust_set_scroll_bars (FRAME_GPUI_WINDOW (f), NULL, 0);
      return;
    }

  struct gpui_scroll_bar_spec *specs = xnmalloc (count, sizeof *specs);
  size_t i = 0;
  for (Lisp_Object b = FRAME_SCROLL_BARS (f);
       !NILP (b) && i < count; b = XSCROLL_BAR (b)->next, i++)
    {
      struct scroll_bar *bar = XSCROLL_BAR (b);
      specs[i] = (struct gpui_scroll_bar_spec) {
	.bar_id = bar->bar_id,
	.x = bar->left,
	.y = bar->top,
	.width = bar->width,
	.height = bar->height,
	.whole = bar->total,
	.portion = bar->page_size,
	.position = bar->position,
	.fg_rgb = fg,
	.bg_rgb = bg,
	.horizontal = bar->horizontal ? 1 : 0,
      };
    }

  gpui_rust_set_scroll_bars (FRAME_GPUI_WINDOW (f), specs, count);
  xfree (specs);
}

static void
gpui_sync_scroll_bars (struct frame *f)
{
  if (!f || !FRAME_GPUI_WINDOW (f))
    return;
  struct gpui_output *out = FRAME_OUTPUT_DATA (f);
  if (out && out->update_depth > 0)
    {
      out->scroll_bars_dirty = true;
      return;
    }
  gpui_sync_scroll_bars_now (f);
}

static void
gpui_unlink_condemned_scroll_bar (struct frame *f, Lisp_Object barobj)
{
  struct scroll_bar *bar = XSCROLL_BAR (barobj);

  if (NILP (bar->prev))
    {
      if (EQ (FRAME_SCROLL_BARS (f), barobj))
	return;
      else if (EQ (FRAME_CONDEMNED_SCROLL_BARS (f), barobj))
	fset_condemned_scroll_bars (f, bar->next);
      else
	emacs_abort ();
    }
  else
    XSCROLL_BAR (bar->prev)->next = bar->next;

  if (!NILP (bar->next))
    XSCROLL_BAR (bar->next)->prev = bar->prev;

  bar->next = FRAME_SCROLL_BARS (f);
  bar->prev = Qnil;
  fset_scroll_bars (f, barobj);
  if (!NILP (bar->next))
    XSETVECTOR (XSCROLL_BAR (bar->next)->prev, bar);
}

static struct scroll_bar *
gpui_create_scroll_bar (struct window *w, int left, int top,
			int width, int height, bool horizontal_p)
{
  struct frame *f = XFRAME (WINDOW_FRAME (w));
  struct scroll_bar *bar
    = ALLOCATE_PSEUDOVECTOR (struct scroll_bar, prev, PVEC_OTHER);
  Lisp_Object barobj;

  XSETWINDOW (bar->window, w);
  bar->left = left;
  bar->top = top;
  bar->width = width;
  bar->height = height;
  bar->horizontal = horizontal_p;
  bar->bar_id = gpui_next_scroll_bar_id++;
  if (gpui_next_scroll_bar_id == 0)
    gpui_next_scroll_bar_id++;

  bar->next = FRAME_SCROLL_BARS (f);
  bar->prev = Qnil;
  XSETVECTOR (barobj, bar);
  fset_scroll_bars (f, barobj);
  if (!NILP (bar->next))
    XSETVECTOR (XSCROLL_BAR (bar->next)->prev, bar);

  return bar;
}

static void
gpui_condemn_scroll_bars (struct frame *f)
{
  if (!NILP (FRAME_SCROLL_BARS (f)))
    {
      if (!NILP (FRAME_CONDEMNED_SCROLL_BARS (f)))
	{
	  Lisp_Object last = FRAME_SCROLL_BARS (f);
	  while (!NILP (XSCROLL_BAR (last)->next))
	    last = XSCROLL_BAR (last)->next;
	  XSCROLL_BAR (last)->next = FRAME_CONDEMNED_SCROLL_BARS (f);
	  XSCROLL_BAR (FRAME_CONDEMNED_SCROLL_BARS (f))->prev = last;
	}
      fset_condemned_scroll_bars (f, FRAME_SCROLL_BARS (f));
      fset_scroll_bars (f, Qnil);
    }
}

static void
gpui_redeem_scroll_bar (struct window *w)
{
  struct frame *f = XFRAME (WINDOW_FRAME (w));

  if (!NILP (w->vertical_scroll_bar) && WINDOW_HAS_VERTICAL_SCROLL_BAR (w))
    gpui_unlink_condemned_scroll_bar (f, w->vertical_scroll_bar);
  if (!NILP (w->horizontal_scroll_bar) && WINDOW_HAS_HORIZONTAL_SCROLL_BAR (w))
    gpui_unlink_condemned_scroll_bar (f, w->horizontal_scroll_bar);
}

static void
gpui_judge_scroll_bars (struct frame *f)
{
  Lisp_Object bar = FRAME_CONDEMNED_SCROLL_BARS (f);
  bool removed = !NILP (bar);

  fset_condemned_scroll_bars (f, Qnil);
  for (Lisp_Object next; !NILP (bar); bar = next)
    {
      struct scroll_bar *b = XSCROLL_BAR (bar);
      if (WINDOWP (b->window))
	{
	  struct window *w = XWINDOW (b->window);
	  if (b->horizontal)
	    wset_horizontal_scroll_bar (w, Qnil);
	  else
	    wset_vertical_scroll_bar (w, Qnil);
	}
      next = b->next;
      b->next = Qnil;
      b->prev = Qnil;
    }

  if (removed)
    gpui_sync_scroll_bars (f);
}

static void
gpui_set_vertical_scroll_bar (struct window *w, int portion,
			      int whole, int position)
{
  struct frame *f = XFRAME (WINDOW_FRAME (w));
  int top, height;
  window_box (w, ANY_AREA, NULL, &top, NULL, &height);
  int left = WINDOW_SCROLL_BAR_AREA_X (w);
  int width = WINDOW_SCROLL_BAR_AREA_WIDTH (w);

  if (MINI_WINDOW_P (w)
      && (whole <= 0 || portion >= whole
	  || height < max (FRAME_LINE_HEIGHT (f) * 2, 24)))
    return;

  block_input ();
  bool changed = false;
  struct scroll_bar *bar;
  if (NILP (w->vertical_scroll_bar))
    {
      bar = gpui_create_scroll_bar (w, left, top, width, height, false);
      Lisp_Object barobj;
      XSETVECTOR (barobj, bar);
      wset_vertical_scroll_bar (w, barobj);
      changed = true;
    }
  else
    {
      bar = XSCROLL_BAR (w->vertical_scroll_bar);
      gpui_unlink_condemned_scroll_bar (f, w->vertical_scroll_bar);
      if (bar->left != left || bar->top != top
	  || bar->width != width || bar->height != height)
	{
	  bar->left = left;
	  bar->top = top;
	  bar->width = width;
	  bar->height = height;
	  changed = true;
	}
    }

  if (bar->total != whole || bar->page_size != portion
      || bar->position != position)
    {
      bar->total = whole;
      bar->page_size = portion;
      bar->position = position;
      changed = true;
    }

  if (changed)
    gpui_sync_scroll_bars (f);
  unblock_input ();
}

static void
gpui_set_horizontal_scroll_bar (struct window *w, int portion,
				int whole, int position)
{
  struct frame *f = XFRAME (WINDOW_FRAME (w));
  int left, width;
  window_box (w, ANY_AREA, &left, NULL, &width, NULL);
  int top = WINDOW_SCROLL_BAR_AREA_Y (w);
  int height = WINDOW_SCROLL_BAR_AREA_HEIGHT (w);

  if (MINI_WINDOW_P (w) && (whole <= 0 || portion >= whole))
    return;

  block_input ();
  bool changed = false;
  struct scroll_bar *bar;
  if (NILP (w->horizontal_scroll_bar))
    {
      bar = gpui_create_scroll_bar (w, left, top, width, height, true);
      Lisp_Object barobj;
      XSETVECTOR (barobj, bar);
      wset_horizontal_scroll_bar (w, barobj);
      changed = true;
    }
  else
    {
      bar = XSCROLL_BAR (w->horizontal_scroll_bar);
      gpui_unlink_condemned_scroll_bar (f, w->horizontal_scroll_bar);
      if (bar->left != left || bar->top != top
	  || bar->width != width || bar->height != height)
	{
	  bar->left = left;
	  bar->top = top;
	  bar->width = width;
	  bar->height = height;
	  changed = true;
	}
    }

  if (bar->total != whole || bar->page_size != portion
      || bar->position != position)
    {
      bar->total = whole;
      bar->page_size = portion;
      bar->position = position;
      changed = true;
    }

  if (changed)
    gpui_sync_scroll_bars (f);
  unblock_input ();
}

static void
gpui_set_scroll_bar_default_width (struct frame *f)
{
  int wid = FRAME_COLUMN_WIDTH (f);
  FRAME_CONFIG_SCROLL_BAR_WIDTH (f) = max (wid * 2, 16);
  FRAME_CONFIG_SCROLL_BAR_COLS (f)
    = (FRAME_CONFIG_SCROLL_BAR_WIDTH (f) + wid - 1) / wid;
}

static void
gpui_set_scroll_bar_default_height (struct frame *f)
{
  int ht = FRAME_LINE_HEIGHT (f);
  FRAME_CONFIG_SCROLL_BAR_HEIGHT (f) = max (ht, 16);
  FRAME_CONFIG_SCROLL_BAR_LINES (f) = 1;
}

void
gpui_free_frame_resources (struct frame *f)
{
  struct gpui_display_info *dpyinfo = FRAME_DISPLAY_INFO (f);
  Mouse_HLInfo *hlinfo = MOUSE_HL_INFO (f);

  check_window_system (f);
#ifdef HAVE_EXT_MENU_BAR
  free_frame_menubar (f);
#endif
  block_input ();

  free_frame_faces (f);

  if (dpyinfo)
    {
      struct frame *parent = FRAME_PARENT_FRAME (f);
      if ((f == dpyinfo->focused_frame || f == dpyinfo->highlight_frame)
	  && parent && FRAME_LIVE_P (parent) && FRAME_GPUI_P (parent))
	{
	  dpyinfo->focus_event_frame = parent;
	  gpui_new_focus_frame (dpyinfo, parent);
	}
      if (f == dpyinfo->highlight_frame)
	dpyinfo->highlight_frame = NULL;
      if (f == dpyinfo->focused_frame)
	dpyinfo->focused_frame = NULL;
      if (f == dpyinfo->last_mouse_motion_frame)
	dpyinfo->last_mouse_motion_frame = NULL;
      if (f == dpyinfo->last_mouse_frame)
	dpyinfo->last_mouse_frame = NULL;
      if (f == dpyinfo->focus_event_frame)
	dpyinfo->focus_event_frame = NULL;
    }

  if (f == hlinfo->mouse_face_mouse_frame)
    reset_mouse_highlight (hlinfo);

  if (FRAME_GPUI_WINDOW (f))
    gpui_rust_destroy_window (FRAME_GPUI_WINDOW (f));

  xfree (FRAME_OUTPUT_DATA (f)->pending_ops);
  xfree (FRAME_OUTPUT_DATA (f)->pending_text);
  xfree (FRAME_OUTPUT_DATA (f));
  FRAME_OUTPUT_DATA (f) = NULL;

  unblock_input ();
}

static void
gpui_delete_window (struct frame *f)
{
  gpui_free_frame_resources (f);
}

static void
gpui_delete_terminal (struct terminal *terminal)
{
  struct gpui_display_info *dpyinfo = terminal->display_info.gpui;

  if (gpui_event_fd >= 0)
    delete_keyboard_wait_descriptor (gpui_event_fd);

  if (dpyinfo)
    {
      if (x_display_list == dpyinfo)
	x_display_list = dpyinfo->next;
      else
	{
	  for (struct gpui_display_info *p = x_display_list; p; p = p->next)
	    if (p->next == dpyinfo)
	      {
		p->next = dpyinfo->next;
		break;
	      }
	}
      xfree (dpyinfo->bitmaps);
      xfree (dpyinfo);
    }

  terminal->display_info.gpui = NULL;
  delete_terminal_internal (terminal);
}

void
mark_gpui_display (void)
{
  for (struct gpui_display_info *dpyinfo = x_display_list;
       dpyinfo; dpyinfo = dpyinfo->next)
    {
      mark_object (dpyinfo->name_list_element);
      mark_object (dpyinfo->color_map);
      mark_object (dpyinfo->rdb);
      mark_object (dpyinfo->default_name);
      mark_object (dpyinfo->mouse_highlight.mouse_face_window);
      mark_object (dpyinfo->mouse_highlight.mouse_face_overlay);
    }
}

void *
gpui_image_new (int width, int height, bool mono_p)
{
  if (width <= 0 || height <= 0)
    return NULL;

  struct gpui_image *img = xzalloc (sizeof *img);
  img->width = width;
  img->height = height;
  img->mono_p = mono_p;
  img->pixels = xcalloc ((size_t) width * (size_t) height, sizeof *img->pixels);
  img->dirty = true;
  return img;
}

void
gpui_image_free (void *ptr)
{
  struct gpui_image *img = ptr;
  if (!img)
    return;
  if (img->gpu_image_id != 0)
    gpui_rust_image_release (img->gpu_image_id);
  xfree (img->pixels);
  xfree (img);
}

unsigned long
gpui_get_pixel (void *ptr, int x, int y)
{
  struct gpui_image *img = ptr;
  if (!img || x < 0 || y < 0 || x >= img->width || y >= img->height)
    return 0;
  return img->pixels[(size_t) y * (size_t) img->width + (size_t) x];
}

void
gpui_put_pixel (void *ptr, int x, int y, unsigned long pixel)
{
  struct gpui_image *img = ptr;
  if (!img || x < 0 || y < 0 || x >= img->width || y >= img->height)
    return;
  img->pixels[(size_t) y * (size_t) img->width + (size_t) x]
    = (uint32_t) pixel;
  img->dirty = true;
}

ptrdiff_t
gpui_image_size_in_bytes (void *ptr)
{
  struct gpui_image *img = ptr;
  if (!img)
    return 0;
  return (ptrdiff_t) img->width * (ptrdiff_t) img->height
    * (ptrdiff_t) sizeof *img->pixels;
}

static struct redisplay_interface gpui_redisplay_interface =
  {
    gpui_frame_parm_handlers,
    gui_produce_glyphs,
    gui_write_glyphs,
    gui_insert_glyphs,
    gui_clear_end_of_line,
    gpui_scroll_run,
    gpui_after_update_window_line,
    NULL, /* update_window_begin_hook */
    NULL, /* update_window_end_hook */
    gpui_flush,
    gui_clear_window_mouse_face,
    gui_get_glyph_overhangs,
    gui_fix_overlapping_area,
    gpui_draw_fringe_bitmap,
    gpui_define_fringe_bitmap,
    gpui_destroy_fringe_bitmap,
    gpui_compute_glyph_string_overhangs,
    gpui_draw_glyph_string,
    gpui_define_frame_cursor,
    gpui_clear_frame_area,
    gpui_clear_under_internal_border,
    gpui_draw_window_cursor,
    gpui_draw_vertical_window_border,
    gpui_draw_window_divider,
    NULL, /* shift_glyphs_for_insert */
    gpui_show_hourglass,
    gpui_hide_hourglass,
    gpui_default_font_parameter,
  };

struct gpui_display_info *
gpui_term_init (void)
{
  if (!gpui_rust_wait_ready (5000))
    fatal ("Timed out waiting for GPUI application thread");

  block_input ();

  any_help_event_p = false;
  Fset_input_interrupt_mode (Qt);
  baud_rate = 19200;

  struct gpui_display_info *dpyinfo = xzalloc (sizeof *dpyinfo);

  Lisp_Object color_file = Fexpand_file_name (build_string ("rgb.txt"),
					      Vdata_directory);
  if (!NILP (Ffile_exists_p (color_file)))
    dpyinfo->color_map = Fx_load_color_file (color_file);
  else
    dpyinfo->color_map = Qnil;

  dpyinfo->next = x_display_list;
  x_display_list = dpyinfo;

  dpyinfo->n_planes = 24;
  dpyinfo->color_p = 1;
  dpyinfo->resx = 96.0;
  dpyinfo->resy = 96.0;
  dpyinfo->smallest_font_height = 1;
  dpyinfo->smallest_char_width = 1;
  dpyinfo->name_list_element = Fcons (build_string ("gpui"), Qnil);
  dpyinfo->default_name = build_string ("gpui");
  dpyinfo->rdb = Qnil;

  struct terminal *terminal
    = create_terminal (output_gpui, &gpui_redisplay_interface);

  terminal->display_info.gpui = dpyinfo;
  dpyinfo->terminal = terminal;
  terminal->kboard = allocate_kboard (Qgpui);

  terminal->iconify_frame_hook = gpui_iconify_frame;
  terminal->focus_frame_hook = gpui_focus_frame;
  terminal->ring_bell_hook = gpui_ring_bell;
  terminal->frame_visible_invisible_hook = gpui_set_frame_visible_invisible;
  terminal->set_frame_offset_hook = gpui_set_frame_offset;
  terminal->delete_terminal_hook = gpui_delete_terminal;
  terminal->get_string_resource_hook = gpui_get_string_resource;
  terminal->menu_show_hook = gpui_menu_show;
#ifdef HAVE_EXT_MENU_BAR
  terminal->activate_menubar_hook = gpui_activate_menubar;
#endif
  terminal->popup_dialog_hook = gpui_popup_dialog;
  terminal->change_tab_bar_height_hook = gpui_change_tab_bar_height;
  terminal->change_tool_bar_height_hook = gpui_change_tool_bar_height;
  terminal->set_new_font_hook = gpui_new_font;
  terminal->defined_color_hook = gpui_defined_color;
  terminal->set_window_size_hook = gpui_set_window_size;
  terminal->read_socket_hook = gpui_read_socket;
  terminal->implicit_set_name_hook = gpui_implicitly_set_name;
  terminal->mouse_position_hook = gpui_mouse_position;
  terminal->delete_frame_hook = gpui_delete_window;
  terminal->frame_up_to_date_hook = gpui_frame_up_to_date;
  terminal->clear_frame_hook = gpui_clear_frame;
  terminal->set_vertical_scroll_bar_hook = gpui_set_vertical_scroll_bar;
  terminal->set_horizontal_scroll_bar_hook = gpui_set_horizontal_scroll_bar;
  terminal->set_scroll_bar_default_height_hook
    = gpui_set_scroll_bar_default_height;
  terminal->set_scroll_bar_default_width_hook
    = gpui_set_scroll_bar_default_width;
  terminal->judge_scroll_bars_hook = gpui_judge_scroll_bars;
  terminal->condemn_scroll_bars_hook = gpui_condemn_scroll_bars;
  terminal->redeem_scroll_bar_hook = gpui_redeem_scroll_bar;
  terminal->update_begin_hook = gpui_update_begin;
  terminal->update_end_hook = gpui_update_end;
  terminal->frame_rehighlight_hook = gpui_frame_rehighlight;
  terminal->query_frame_background_color = gpui_query_frame_background_color;
  terminal->free_pixmap = gpui_free_pixmap;
  terminal->frame_raise_lower_hook = gpui_frame_raise_lower;
  terminal->get_focus_frame = gpui_get_focus_frame;
  terminal->toggle_invisible_pointer_hook = gpui_toggle_invisible_pointer;

  if (current_kboard == initial_kboard)
    current_kboard = terminal->kboard;

  terminal->kboard->reference_count++;
  terminal->reference_count++;
  terminal->name = xstrdup ("gpui");

  if (gpui_event_fd >= 0)
    add_keyboard_wait_descriptor (gpui_event_fd);

  Vtoolkit_theme = gpui_rust_is_dark_appearance () ? Qdark : Qlight;

  gui_init_fringe (terminal->rif);

  unblock_input ();

  return dpyinfo;
}

void
syms_of_gpuiterm (void)
{
  DEFSYM (Qx_use_underline_position_properties,
	  "x-use-underline-position-properties");
  DEFSYM (Qx_underline_at_descent_line,
	  "x-underline-at-descent-line");
  DEFSYM (Qul, "ul");
  DEFSYM (Qdebug_on_next_call, "debug-on-next-call");

  DEFVAR_BOOL ("x-use-underline-position-properties",
	       x_use_underline_position_properties,
     doc: /* SKIP: real doc in xterm.c.  */);
  x_use_underline_position_properties = true;

  DEFVAR_BOOL ("x-underline-at-descent-line",
	       x_underline_at_descent_line,
     doc: /* SKIP: real doc in xterm.c.  */);
  x_underline_at_descent_line = false;

  DEFVAR_LISP ("x-toolkit-scroll-bars", Vx_toolkit_scroll_bars,
     doc: /* SKIP: real doc in xterm.c.  */);
  Vx_toolkit_scroll_bars = Qt;

  defsubr (&Smenu_or_popup_active_p);

  Fprovide (Qgpui, Qnil);
}
