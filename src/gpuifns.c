/* GPUI window system Lisp functions and frame creation.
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

#include <stdlib.h>

#include "lisp.h"
#include "blockinput.h"
#include "buffer.h"
#include "frame.h"
#include "window.h"
#include "keyboard.h"
#include "dispextern.h"
#include "font.h"
#include "fontset.h"
#include "gpui_ffi.h"
#include "gpuiterm.h"

static Lisp_Object tip_frame;
static Lisp_Object tip_timer;
static Lisp_Object tip_last_frame;
static Lisp_Object tip_last_string;
static Lisp_Object tip_last_parms;

static struct gpui_display_info *
check_gpui_display_info (Lisp_Object object)
{
  struct gpui_display_info *dpyinfo = NULL;

  if (NILP (object))
    {
      struct frame *sf = XFRAME (selected_frame);

      if (FRAME_GPUI_P (sf) && FRAME_LIVE_P (sf))
	dpyinfo = FRAME_DISPLAY_INFO (sf);
      else if (x_display_list)
	dpyinfo = x_display_list;
      else
	error ("GPUI windowing not present");
    }
  else if (TERMINALP (object))
    {
      struct terminal *t = decode_live_terminal (object);

      if (t->type != output_gpui)
	error ("Terminal %d is not a GPUI display", t->id);

      dpyinfo = t->display_info.gpui;
    }
  else if (STRINGP (object))
    {
      if (x_display_list)
	dpyinfo = x_display_list;
      else
	dpyinfo = gpui_term_init ();
    }
  else
    {
      struct frame *f = decode_window_system_frame (object);
      dpyinfo = FRAME_DISPLAY_INFO (f);
    }

  return dpyinfo;
}

struct gpui_display_info *
check_x_display_info (Lisp_Object object)
{
  return check_gpui_display_info (object);
}

static void
gpui_set_foreground_color (struct frame *f, Lisp_Object arg, Lisp_Object oldval)
{
  Emacs_Color color;
  unsigned long fg, old_fg;

  ((void) oldval);
  CHECK_STRING (arg);

  if (gpui_get_color (SSDATA (arg), &color) != 0)
    signal_error ("Undefined color", arg);

  fg = color.pixel;
  old_fg = FRAME_FOREGROUND_PIXEL (f);
  FRAME_FOREGROUND_PIXEL (f) = fg;

  if (FRAME_GPUI_WINDOW (f))
    {
      update_face_from_frame_parameter (f, Qforeground_color, arg);
      if (FRAME_VISIBLE_P (f) && fg != old_fg)
	redraw_frame (f);
    }
}

static void
gpui_set_background_color (struct frame *f, Lisp_Object arg, Lisp_Object oldval)
{
  Emacs_Color color;
  unsigned long bg;

  ((void) oldval);
  CHECK_STRING (arg);

  if (gpui_get_color (SSDATA (arg), &color) != 0)
    signal_error ("Undefined color", arg);

  bg = color.pixel;
  FRAME_BACKGROUND_PIXEL (f) = bg;
  FRAME_OUTPUT_DATA (f)->bg_rgb = (uint32_t) (bg & 0x00ffffff);

  if (FRAME_GPUI_WINDOW (f))
    {
      gpui_rust_set_window_bg (FRAME_GPUI_WINDOW (f),
			       FRAME_OUTPUT_DATA (f)->bg_rgb);
      update_face_from_frame_parameter (f, Qbackground_color, arg);
      if (FRAME_VISIBLE_P (f))
	redraw_frame (f);
    }
}

static void
gpui_set_cursor_color (struct frame *f, Lisp_Object arg, Lisp_Object oldval)
{
  Emacs_Color color;

  ((void) oldval);
  CHECK_STRING (arg);

  if (gpui_get_color (SSDATA (arg), &color) != 0)
    signal_error ("Undefined color", arg);

  FRAME_CURSOR_COLOR (f) = color;

  if (FRAME_GPUI_WINDOW (f) && FRAME_VISIBLE_P (f))
    gui_update_cursor (f, true);
}

static void
gpui_set_cursor_type (struct frame *f, Lisp_Object arg, Lisp_Object oldval)
{
  set_frame_cursor_types (f, arg);
  ((void) oldval);
}

static void
gpui_set_mouse_color (struct frame *f, Lisp_Object arg, Lisp_Object oldval)
{
  ((void) f);
  ((void) arg);
  ((void) oldval);
}

static void
gpui_set_title (struct frame *f, Lisp_Object name, Lisp_Object old_name)
{
  ((void) old_name);

  if (EQ (name, f->title))
    return;

  update_mode_lines = 26;
  fset_title (f, name);
  if (NILP (name))
    name = f->name;

  gpui_set_name (f, name, true);
}

static void
gpui_explicitly_set_name (struct frame *f, Lisp_Object arg, Lisp_Object oldval)
{
  ((void) oldval);
  if (NILP (arg))
    {
      fset_name (f, Vinvocation_name);
      f->explicit_name = false;
    }
  else
    {
      CHECK_STRING (arg);
      fset_name (f, arg);
      f->explicit_name = true;
    }
  if (NILP (f->title))
    gpui_set_name (f, f->name, f->explicit_name);
}

static void
gpui_set_internal_border_width (struct frame *f, Lisp_Object arg,
				Lisp_Object oldval)
{
  int border = check_int_nonnegative (arg);

  ((void) oldval);
  if (border != FRAME_INTERNAL_BORDER_WIDTH (f))
    {
      f->internal_border_width = border;
      if (FRAME_GPUI_WINDOW (f))
	adjust_frame_size (f, -1, -1, 3, 0, Qinternal_border_width);
      SET_FRAME_GARBAGED (f);
    }
}

static int8_t
gpui_z_group_to_ffi (enum z_group group)
{
  switch (group)
    {
    case z_group_above:
      return 1;
    case z_group_below:
      return -1;
    default:
      return 0;
    }
}

static void
gpui_set_undecorated (struct frame *f, Lisp_Object new_value,
		      Lisp_Object old_value)
{
  ((void) old_value);
  bool undec = !NILP (new_value);

  if (undec == FRAME_UNDECORATED (f))
    return;

  FRAME_UNDECORATED (f) = undec;
  if (FRAME_GPUI_WINDOW (f) && !FRAME_PARENT_FRAME (f))
    gpui_rust_set_window_decorations (FRAME_GPUI_WINDOW (f), undec);
}

static void
gpui_set_parent_frame (struct frame *f, Lisp_Object new_value,
		       Lisp_Object old_value)
{
  struct frame *p = NULL;
  uint64_t new_parent_id = 0;

  if (!NILP (new_value))
    {
      if (!FRAMEP (new_value)
	  || !FRAME_LIVE_P (p = XFRAME (new_value))
	  || !FRAME_GPUI_P (p)
	  || p == f)
	{
	  store_frame_param (f, Qparent_frame, old_value);
	  error ("Invalid specification of `parent-frame'");
	}
      new_parent_id = FRAME_GPUI_WINDOW (p);
    }

  if (EQ (new_value, f->parent_frame))
    return;

  fset_parent_frame (f, new_value);
  FRAME_OUTPUT_DATA (f)->parent_desc
    = p ? FRAME_NATIVE_WINDOW (p) : NULL;

  if (FRAME_GPUI_WINDOW (f) && new_parent_id != 0)
    gpui_rust_reparent_window (FRAME_GPUI_WINDOW (f), new_parent_id,
			       f->left_pos, f->top_pos);
}

static void
gpui_set_skip_taskbar (struct frame *f, Lisp_Object new_value,
		       Lisp_Object old_value)
{
  ((void) old_value);
  FRAME_SKIP_TASKBAR (f) = !NILP (new_value);
}

static void
gpui_set_no_focus_on_map (struct frame *f, Lisp_Object new_value,
			  Lisp_Object old_value)
{
  ((void) old_value);
  FRAME_NO_FOCUS_ON_MAP (f) = !NILP (new_value);
}

static void
gpui_set_no_accept_focus (struct frame *f, Lisp_Object new_value,
			  Lisp_Object old_value)
{
  ((void) old_value);
  FRAME_NO_ACCEPT_FOCUS (f) = !NILP (new_value);
}

static void
gpui_set_z_group (struct frame *f, Lisp_Object new_value, Lisp_Object old_value)
{
  enum z_group group;

  ((void) old_value);
  if (NILP (new_value))
    group = z_group_none;
  else if (EQ (new_value, Qabove))
    group = z_group_above;
  else if (EQ (new_value, Qabove_suspended))
    group = z_group_above_suspended;
  else if (EQ (new_value, Qbelow))
    group = z_group_below;
  else
    error ("Invalid z-group specification");

  if (group == FRAME_Z_GROUP (f))
    return;

  FRAME_Z_GROUP (f) = group;
  if (FRAME_GPUI_WINDOW (f))
    gpui_rust_set_window_z_group (FRAME_GPUI_WINDOW (f),
				  gpui_z_group_to_ffi (group));
}

static void
gpui_set_override_redirect (struct frame *f, Lisp_Object new_value,
			    Lisp_Object old_value)
{
  ((void) old_value);
  FRAME_OVERRIDE_REDIRECT (f) = !NILP (new_value);
}

static void
gpui_set_child_frame_border_width (struct frame *f, Lisp_Object arg,
				   Lisp_Object oldval)
{
  int border;

  ((void) oldval);
  if (NILP (arg))
    border = -1;
  else if (RANGED_FIXNUMP (0, arg, INT_MAX))
    border = XFIXNAT (arg);
  else
    signal_error ("Invalid child frame border width", arg);

  if (border != FRAME_CHILD_FRAME_BORDER_WIDTH (f))
    {
      f->child_frame_border_width = border;
      if (FRAME_GPUI_WINDOW (f))
	{
	  gpui_rust_set_window_border (FRAME_GPUI_WINDOW (f),
				       max (border, 0),
				       (uint32_t) (FRAME_FOREGROUND_PIXEL (f)
						   & 0x00ffffffu));
	  adjust_frame_size (f, -1, -1, 3, 0, Qchild_frame_border_width);
	}
      SET_FRAME_GARBAGED (f);
    }
}

static void
gpui_set_menu_bar_lines (struct frame *f, Lisp_Object value, Lisp_Object oldval)
{
  int nlines;

  ((void) oldval);
  if (FRAME_TOOLTIP_P (f) || FRAME_MINIBUF_ONLY_P (f) || FRAME_PARENT_FRAME (f))
    return;

  if (RANGED_FIXNUMP (0, value, INT_MAX))
    nlines = XFIXNAT (value);
  else
    nlines = 0;

#ifdef HAVE_EXT_MENU_BAR
  bool was_external = FRAME_EXTERNAL_MENU_BAR (f);

  FRAME_MENU_BAR_LINES (f) = 0;
  FRAME_MENU_BAR_HEIGHT (f) = 0;

  if (nlines > 0)
    {
      FRAME_EXTERNAL_MENU_BAR (f) = 1;
      if (!was_external && FRAME_GPUI_WINDOW (f) && f == SELECTED_FRAME ())
	set_frame_menubar (f, true);
    }
  else
    {
      if (was_external)
	free_frame_menubar (f);
      FRAME_EXTERNAL_MENU_BAR (f) = 0;
    }
#else /* !HAVE_EXT_MENU_BAR */
  int olines = FRAME_MENU_BAR_LINES (f);
  int old_height = FRAME_MENU_BAR_HEIGHT (f);

  fset_redisplay (f);
  FRAME_MENU_BAR_LINES (f) = nlines;
  FRAME_MENU_BAR_HEIGHT (f) = nlines * FRAME_LINE_HEIGHT (f);

  if (nlines != olines || FRAME_MENU_BAR_HEIGHT (f) != old_height)
    {
      if (FRAME_GPUI_WINDOW (f) && nlines == 0)
	{
	  clear_frame (f);
	  clear_current_matrices (f);
	}

      if (nlines == 0 && WINDOWP (f->menu_bar_window))
	clear_glyph_matrix (XWINDOW (f->menu_bar_window)->current_matrix);

      adjust_frame_size (f, -1, -1, 3, true, Qmenu_bar_lines);
      adjust_frame_glyphs (f);
      SET_FRAME_GARBAGED (f);

      if (FRAME_GPUI_WINDOW (f))
	gpui_clear_under_internal_border (f);
    }
  else
    adjust_frame_glyphs (f);
#endif /* HAVE_EXT_MENU_BAR */
}

void
gpui_change_tool_bar_height (struct frame *f, int height)
{
  int unit = max (FRAME_LINE_HEIGHT (f), 1);
  int old_height = FRAME_TOOL_BAR_HEIGHT (f);
  int lines = (height + unit - 1) / unit;
  Lisp_Object fullscreen = get_frame_param (f, Qfullscreen);

  fset_redisplay (f);
  FRAME_TOOL_BAR_HEIGHT (f) = height;
  FRAME_TOOL_BAR_LINES (f) = lines;
  store_frame_param (f, Qtool_bar_lines, make_fixnum (lines));

  if (FRAME_GPUI_WINDOW (f) && FRAME_TOOL_BAR_HEIGHT (f) == 0)
    {
      clear_frame (f);
      clear_current_matrices (f);
    }

  if (height < old_height && WINDOWP (f->tool_bar_window))
    clear_glyph_matrix (XWINDOW (f->tool_bar_window)->current_matrix);

  if (!f->tool_bar_resized)
    {
      if (NILP (fullscreen) || EQ (fullscreen, Qfullwidth))
	adjust_frame_size (f, FRAME_TEXT_WIDTH (f), FRAME_TEXT_HEIGHT (f),
			   1, false, Qtool_bar_lines);
      else
	adjust_frame_size (f, -1, -1, 4, false, Qtool_bar_lines);
      f->tool_bar_resized = f->tool_bar_redisplayed;
    }
  else
    adjust_frame_size (f, -1, -1, 3, false, Qtool_bar_lines);

  adjust_frame_glyphs (f);
  SET_FRAME_GARBAGED (f);

  if (FRAME_GPUI_WINDOW (f))
    gpui_clear_under_internal_border (f);
}

void
gpui_change_tab_bar_height (struct frame *f, int height)
{
  int unit = max (FRAME_LINE_HEIGHT (f), 1);
  int old_height = FRAME_TAB_BAR_HEIGHT (f);
  int lines = height / unit;

  if (lines == 0 && height != 0)
    lines = 1;

  fset_redisplay (f);
  FRAME_TAB_BAR_HEIGHT (f) = height;
  FRAME_TAB_BAR_LINES (f) = lines;
  store_frame_param (f, Qtab_bar_lines, make_fixnum (lines));

  if (FRAME_GPUI_WINDOW (f) && FRAME_TAB_BAR_HEIGHT (f) == 0)
    {
      clear_frame (f);
      clear_current_matrices (f);
    }

  if (height < old_height && WINDOWP (f->tab_bar_window))
    clear_glyph_matrix (XWINDOW (f->tab_bar_window)->current_matrix);

  if (!f->tab_bar_resized)
    {
      Lisp_Object fullscreen = get_frame_param (f, Qfullscreen);
      if (NILP (fullscreen) || EQ (fullscreen, Qfullwidth))
	adjust_frame_size (f, FRAME_TEXT_WIDTH (f), FRAME_TEXT_HEIGHT (f),
			   1, false, Qtab_bar_lines);
      else
	adjust_frame_size (f, -1, -1, 4, false, Qtab_bar_lines);
      f->tab_bar_resized = f->tab_bar_redisplayed;
    }
  else
    adjust_frame_size (f, -1, -1, 3, false, Qtab_bar_lines);

  adjust_frame_glyphs (f);
  SET_FRAME_GARBAGED (f);

  if (FRAME_GPUI_WINDOW (f))
    gpui_clear_under_internal_border (f);
}

static void
gpui_set_tab_bar_lines (struct frame *f, Lisp_Object value, Lisp_Object oldval)
{
  int nlines;

  ((void) oldval);
  if (FRAME_TOOLTIP_P (f) || FRAME_MINIBUF_ONLY_P (f))
    return;

  if (RANGED_FIXNUMP (0, value, INT_MAX))
    nlines = XFIXNAT (value);
  else
    nlines = 0;

  if (nlines != FRAME_TAB_BAR_LINES (f))
    {
      FRAME_TAB_BAR_LINES (f) = nlines;
      if (FRAME_GPUI_WINDOW (f))
	gpui_change_tab_bar_height (f, nlines * FRAME_LINE_HEIGHT (f));
    }
}

static void
gpui_set_tool_bar_lines (struct frame *f, Lisp_Object value, Lisp_Object oldval)
{
  int nlines;

  ((void) oldval);
  if (FRAME_TOOLTIP_P (f) || FRAME_MINIBUF_ONLY_P (f))
    return;

  if (RANGED_FIXNUMP (0, value, INT_MAX))
    nlines = XFIXNAT (value);
  else
    nlines = 0;

  if (nlines != FRAME_TOOL_BAR_LINES (f))
    {
      FRAME_TOOL_BAR_LINES (f) = nlines;
      if (FRAME_GPUI_WINDOW (f))
	gpui_change_tool_bar_height (f, nlines * FRAME_LINE_HEIGHT (f));
    }
}

static void
do_unwind_create_frame (Lisp_Object frame)
{
  struct frame *f = XFRAME (frame);

  if (!FRAME_LIVE_P (f))
    return;

  if (NILP (Fmemq (frame, Vframe_list)))
    {
      gpui_free_frame_resources (f);
      free_glyphs (f);
    }
}

static Lisp_Object
gpui_create_frame (Lisp_Object parms)
{
  struct frame *f;
  Lisp_Object frame, tem, name, display;
  bool minibuffer_only = false;
  specpdl_ref count = SPECPDL_INDEX ();
  struct gpui_display_info *dpyinfo = NULL;
  struct kboard *kb;

  parms = Fcopy_alist (parms);
  Vx_resource_name = Vinvocation_name;

  display = gui_display_get_arg (dpyinfo, parms, Qterminal, 0, 0,
				 RES_TYPE_STRING);
  if (BASE_EQ (display, Qunbound))
    display = Qnil;
  dpyinfo = check_gpui_display_info (display);
  kb = dpyinfo->terminal->kboard;

  if (!dpyinfo->terminal->name)
    error ("Terminal is not live, can't create new frames on it");

  name = gui_display_get_arg (dpyinfo, parms, Qname, 0, 0, RES_TYPE_STRING);
  if (!STRINGP (name) && !BASE_EQ (name, Qunbound) && !NILP (name))
    error ("Invalid frame name--not a string or nil");

  if (STRINGP (name))
    Vx_resource_name = name;

  frame = Qnil;
  tem = gui_display_get_arg (dpyinfo, parms, Qminibuffer,
			     "minibuffer", "Minibuffer", RES_TYPE_SYMBOL);
  if (EQ (tem, Qnone) || NILP (tem))
    f = make_frame_without_minibuffer (Qnil, kb, display);
  else if (EQ (tem, Qonly))
    {
      f = make_minibuffer_frame ();
      minibuffer_only = true;
    }
  else if (WINDOWP (tem))
    f = make_frame_without_minibuffer (tem, kb, display);
  else
    f = make_frame (1);

  XSETFRAME (frame, f);
  frame_set_id_from_params (f, parms);

  f->terminal = dpyinfo->terminal;
  f->output_method = output_gpui;
  f->output_data.gpui = xzalloc (sizeof *f->output_data.gpui);
  f->output_data.gpui->bg_rgb = 0xffffff;
  f->output_data.gpui->scale_factor = 1.0;

  fset_icon_name (f, gui_display_get_arg (dpyinfo, parms, Qicon_name,
					  "iconName", "Title",
					  RES_TYPE_STRING));
  if (!STRINGP (f->icon_name))
    fset_icon_name (f, Qnil);

  FRAME_DISPLAY_INFO (f) = dpyinfo;
  gpui_init_frame_cursors (f);
  record_unwind_protect (do_unwind_create_frame, frame);

  if (BASE_EQ (name, Qunbound) || NILP (name) || !STRINGP (name))
    {
      fset_name (f, Vinvocation_name);
      f->explicit_name = 0;
    }
  else
    {
      fset_name (f, name);
      f->explicit_name = 1;
      specbind (Qx_resource_name, name);
    }

  register_font_driver (&gpuifont_driver, f);
  gui_default_parameter (f, parms, Qfont_backend, Qnil,
			 "fontBackend", "FontBackend", RES_TYPE_STRING);
  FRAME_RIF (f)->default_font_parameter (f, parms);

  if (!FRAME_FONT (f))
    {
      delete_frame (frame, Qnoelisp);
      error ("Invalid frame font");
    }

  gui_default_parameter (f, parms, Qborder_width, make_fixnum (0),
			 "borderwidth", "BorderWidth", RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qinternal_border_width, make_fixnum (0),
			 "internalBorderWidth", "InternalBorderWidth",
			 RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qchild_frame_border_width, Qnil,
			 "childFrameBorderWidth", "childFrameBorderWidth",
			 RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qright_divider_width, make_fixnum (0),
			 NULL, NULL, RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qbottom_divider_width, make_fixnum (0),
			 NULL, NULL, RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qvertical_scroll_bars, Qright,
			 "verticalScrollBars", "VerticalScrollBars",
			 RES_TYPE_SYMBOL);
  gui_default_parameter (f, parms, Qhorizontal_scroll_bars, Qnil,
			 "horizontalScrollBars", "HorizontalScrollBars",
			 RES_TYPE_SYMBOL);
  gui_default_parameter (f, parms, Qforeground_color, build_string ("black"),
			 "foreground", "Foreground", RES_TYPE_STRING);
  gui_default_parameter (f, parms, Qbackground_color, build_string ("white"),
			 "background", "Background", RES_TYPE_STRING);
  gui_default_parameter (f, parms, Qcursor_color, build_string ("black"),
			 "cursorColor", "Foreground", RES_TYPE_STRING);
  gui_default_parameter (f, parms, Qmouse_color, build_string ("black"),
			 "pointerColor", "Foreground", RES_TYPE_STRING);
  gui_default_parameter (f, parms, Qline_spacing, Qnil,
			 "lineSpacing", "LineSpacing", RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qleft_fringe, Qnil,
			 "leftFringe", "LeftFringe", RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qright_fringe, Qnil,
			 "rightFringe", "RightFringe", RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qno_special_glyphs, Qnil,
			 NULL, NULL, RES_TYPE_BOOLEAN);
  gui_default_parameter (f, parms, Qparent_frame, Qnil,
			 NULL, NULL, RES_TYPE_SYMBOL);
  gui_default_parameter (f, parms, Qundecorated, Qnil,
			 NULL, NULL, RES_TYPE_BOOLEAN);
  gui_default_parameter (f, parms, Qskip_taskbar, Qnil,
			 NULL, NULL, RES_TYPE_BOOLEAN);
  gui_default_parameter (f, parms, Qno_focus_on_map, Qnil,
			 NULL, NULL, RES_TYPE_BOOLEAN);
  gui_default_parameter (f, parms, Qno_accept_focus, Qnil,
			 NULL, NULL, RES_TYPE_BOOLEAN);
  gui_default_parameter (f, parms, Qz_group, Qnil,
			 NULL, NULL, RES_TYPE_SYMBOL);
  gui_default_parameter (f, parms, Qoverride_redirect, Qnil,
			 NULL, NULL, RES_TYPE_BOOLEAN);

  init_frame_faces (f);

  tem = gui_display_get_arg (dpyinfo, parms, Qmin_width, NULL, NULL,
			     RES_TYPE_NUMBER);
  if (FIXNUMP (tem))
    store_frame_param (f, Qmin_width, tem);
  tem = gui_display_get_arg (dpyinfo, parms, Qmin_height, NULL, NULL,
			     RES_TYPE_NUMBER);
  if (FIXNUMP (tem))
    store_frame_param (f, Qmin_height, tem);

  adjust_frame_size (f, FRAME_COLS (f) * FRAME_COLUMN_WIDTH (f),
		     FRAME_LINES (f) * FRAME_LINE_HEIGHT (f), 5, 1,
		     Qx_create_frame_1);

  gui_default_parameter (f, parms, Qmenu_bar_lines,
			 NILP (Vmenu_bar_mode) ? make_fixnum (0) : make_fixnum (1),
			 NULL, NULL, RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qtab_bar_lines,
			 NILP (Vtab_bar_mode) ? make_fixnum (0) : make_fixnum (1),
			 NULL, NULL, RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qtool_bar_lines,
			 NILP (Vtool_bar_mode) ? make_fixnum (0) : make_fixnum (1),
			 NULL, NULL, RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qbuffer_predicate, Qnil,
			 "bufferPredicate", "BufferPredicate", RES_TYPE_SYMBOL);
  gui_default_parameter (f, parms, Qtitle, Qnil, "title", "Title",
			 RES_TYPE_STRING);

  gui_figure_window_size (f, parms, false, true);

  tem = gui_display_get_arg (dpyinfo, parms, Qunsplittable, 0, 0,
			     RES_TYPE_BOOLEAN);
  f->no_split = minibuffer_only || (!BASE_EQ (tem, Qunbound) && !NILP (tem));

  f->terminal->reference_count++;

  Lisp_Object title_obj = !NILP (f->title) ? f->title : f->name;
  const char *title_cstr = STRINGP (title_obj)
    ? SSDATA (ENCODE_UTF_8 (title_obj)) : "Emacs";

  Lisp_Object visibility = gui_display_get_arg (dpyinfo, parms, Qvisibility,
						0, 0, RES_TYPE_SYMBOL);
  if (BASE_EQ (visibility, Qunbound))
    visibility = Qt;
  bool initial_visible = !NILP (visibility) && !EQ (visibility, Qicon);

  struct frame *parent_f = FRAME_PARENT_FRAME (f);
  uint64_t parent_id = parent_f ? FRAME_GPUI_WINDOW (parent_f) : 0;
  int32_t init_w = parent_id
    ? max (FRAME_PIXEL_WIDTH (f), 1) : max (FRAME_PIXEL_WIDTH (f), 640);
  int32_t init_h = parent_id
    ? max (FRAME_PIXEL_HEIGHT (f), 1) : max (FRAME_PIXEL_HEIGHT (f), 480);
  int32_t border_w = 0;
  if (parent_id)
    border_w = (FRAME_CHILD_FRAME_BORDER_WIDTH (f) >= 0
		? FRAME_CHILD_FRAME_BORDER_WIDTH (f)
		: FRAME_INTERNAL_BORDER_WIDTH (f));

  struct gpui_window_config cfg = {
    .x = f->left_pos,
    .y = f->top_pos,
    .width = init_w,
    .height = init_h,
    .bg_rgb = FRAME_OUTPUT_DATA (f)->bg_rgb,
    .border_rgb = (uint32_t) (FRAME_FOREGROUND_PIXEL (f) & 0x00ffffffu),
    .border_width = max (border_w, 0),
    .parent_window_id = parent_id,
    .title = title_cstr,
    .undecorated = FRAME_UNDECORATED (f) ? 1 : 0,
    .no_accept_focus = FRAME_NO_ACCEPT_FOCUS (f) ? 1 : 0,
    .no_focus_on_map = FRAME_NO_FOCUS_ON_MAP (f) ? 1 : 0,
    .visible = initial_visible ? 1 : 0,
    .z_group = gpui_z_group_to_ffi (FRAME_Z_GROUP (f)),
    .override_redirect = FRAME_OVERRIDE_REDIRECT (f) ? 1 : 0,
  };

  uint64_t window_id = gpui_rust_create_window_ex (&cfg);
  if (window_id == 0)
    xsignal1 (Qerror, build_unibyte_string ("Could not create GPUI window"));

  FRAME_GPUI_WINDOW (f) = window_id;
  {
    double sf = gpui_rust_get_window_scale_factor (window_id);
    if (sf > 0.0)
      FRAME_OUTPUT_DATA (f)->scale_factor = sf;
  }

  Vframe_list = Fcons (frame, Vframe_list);

#ifdef HAVE_EXT_MENU_BAR
  if (!minibuffer_only && FRAME_EXTERNAL_MENU_BAR (f) && f == SELECTED_FRAME ())
    set_frame_menubar (f, true);
#endif

  gui_default_parameter (f, parms, Qcursor_type, Qbox,
			 "cursorType", "CursorType", RES_TYPE_SYMBOL);
  gui_default_parameter (f, parms, Qscroll_bar_width, Qnil,
			 "scrollBarWidth", "ScrollBarWidth", RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qscroll_bar_height, Qnil,
			 "scrollBarHeight", "ScrollBarHeight", RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qalpha, Qnil, "alpha", "Alpha",
			 RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qalpha_background, Qnil,
			 "alphaBackground", "AlphaBackground", RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qborders_respect_alpha_background, Qnil,
			 "bordersRespectAlphaBackground",
			 "BordersRespectAlphaBackground", RES_TYPE_NUMBER);
  gui_default_parameter (f, parms, Qfullscreen, Qnil,
			 "fullscreen", "Fullscreen", RES_TYPE_SYMBOL);

  f->can_set_window_size = true;

  adjust_frame_size (f, FRAME_TEXT_WIDTH (f), FRAME_TEXT_HEIGHT (f),
		     0, true, Qx_create_frame_2);

  if (parent_id
      && (FRAME_PIXEL_WIDTH (f) != init_w || FRAME_PIXEL_HEIGHT (f) != init_h))
    gpui_rust_resize_window (window_id,
			     max (FRAME_PIXEL_WIDTH (f), 1),
			     max (FRAME_PIXEL_HEIGHT (f), 1));

  if (EQ (visibility, Qicon))
    gpui_iconify_frame (f);
  else if (!NILP (visibility))
    gpui_visualize_frame (f);
  else
    f->was_invisible = true;

  if (FRAME_HAS_MINIBUF_P (f)
      && (!FRAMEP (KVAR (kb, Vdefault_minibuffer_frame))
	  || !FRAME_LIVE_P (XFRAME (KVAR (kb, Vdefault_minibuffer_frame)))))
    kset_default_minibuffer_frame (kb, frame);

  for (tem = parms; CONSP (tem); tem = XCDR (tem))
    if (CONSP (XCAR (tem)) && !NILP (XCAR (XCAR (tem))))
      fset_param_alist (f, Fcons (XCAR (tem), f->param_alist));

  SET_FRAME_GARBAGED (f);
  Vwindow_list = Qnil;

  return unbind_to (count, frame);
}

DEFUN ("x-open-connection", Fx_open_connection, Sx_open_connection,
       1, 3, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object display, Lisp_Object xrm_string, Lisp_Object must_succeed)
{
  ((void) display);
  ((void) xrm_string);

  if (x_display_list)
    {
      if (!NILP (must_succeed))
	fatal ("A display is already open");
      else
	error ("A display is already open");
    }

  gpui_term_init ();
  return Qnil;
}

DEFUN ("x-close-connection", Fx_close_connection, Sx_close_connection,
       1, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  struct gpui_display_info *dpyinfo = check_gpui_display_info (terminal);
  delete_terminal (dpyinfo->terminal);
  return Qnil;
}

DEFUN ("x-create-frame", Fx_create_frame, Sx_create_frame,
       1, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object parms)
{
  return gpui_create_frame (parms);
}

DEFUN ("x-display-list", Fx_display_list, Sx_display_list, 0, 0, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (void)
{
  Lisp_Object result = Qnil;
  for (struct gpui_display_info *d = x_display_list; d; d = d->next)
    result = Fcons (XCAR (d->name_list_element), result);
  return result;
}

DEFUN ("x-display-screens", Fx_display_screens, Sx_display_screens,
       0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  check_gpui_display_info (terminal);
  return make_fixnum (1);
}

DEFUN ("x-display-pixel-width", Fx_display_pixel_width, Sx_display_pixel_width,
       0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  int32_t w = 1920, h = 1080;
  check_gpui_display_info (terminal);
  gpui_rust_get_screen_size (&w, &h);
  return make_fixnum (w);
}

DEFUN ("x-display-pixel-height", Fx_display_pixel_height,
       Sx_display_pixel_height, 0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  int32_t w = 1920, h = 1080;
  check_gpui_display_info (terminal);
  gpui_rust_get_screen_size (&w, &h);
  return make_fixnum (h);
}

DEFUN ("x-display-mm-width", Fx_display_mm_width, Sx_display_mm_width,
       0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  struct gpui_display_info *dpyinfo = check_gpui_display_info (terminal);
  int32_t w = 1920, h = 1080;
  gpui_rust_get_screen_size (&w, &h);
  return make_fixnum ((EMACS_INT) (w / (dpyinfo->resx / 25.4)));
}

DEFUN ("x-display-mm-height", Fx_display_mm_height, Sx_display_mm_height,
       0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  struct gpui_display_info *dpyinfo = check_gpui_display_info (terminal);
  int32_t w = 1920, h = 1080;
  gpui_rust_get_screen_size (&w, &h);
  return make_fixnum ((EMACS_INT) (h / (dpyinfo->resy / 25.4)));
}

DEFUN ("gpui-display-monitor-attributes-list",
       Fgpui_display_monitor_attributes_list,
       Sgpui_display_monitor_attributes_list,
       0, 1, 0,
       doc: /* Return a list of physical monitor attributes on TERMINAL.
See `display-monitor-attributes-list' for the format of the returned
list.  */)
  (Lisp_Object terminal)
{
  struct gpui_display_info *dpyinfo = check_gpui_display_info (terminal);
  struct gpui_monitor_info raw[16];
  size_t count = gpui_rust_get_monitors (raw, countof (raw));

  if (count == 0)
    return Qnil;

  int n_monitors = (int) count;
  int primary_monitor = 0;
  struct MonitorInfo *monitors = xzalloc (n_monitors * sizeof *monitors);
  Lisp_Object monitor_frames = make_nil_vector (n_monitors);

  for (int i = 0; i < n_monitors; i++)
    {
      struct MonitorInfo *mi = &monitors[i];
      double sf = raw[i].scale_factor > 0.0 ? raw[i].scale_factor : 1.0;

      if (raw[i].is_primary)
	primary_monitor = i;

      mi->geom.x = raw[i].x;
      mi->geom.y = raw[i].y;
      mi->geom.width = raw[i].width;
      mi->geom.height = raw[i].height;
      mi->work.x = raw[i].work_x;
      mi->work.y = raw[i].work_y;
      mi->work.width = raw[i].work_width;
      mi->work.height = raw[i].work_height;
      mi->scale_factor = sf;
      mi->mm_width = (int) (raw[i].width / (dpyinfo->resx / 25.4));
      mi->mm_height = (int) (raw[i].height / (dpyinfo->resy / 25.4));
      mi->name = xstrdup (raw[i].name[0] ? raw[i].name : "GPUI-0");
    }

  Lisp_Object tail, frame;
  FOR_EACH_FRAME (tail, frame)
    {
      struct frame *f = XFRAME (frame);
      if (FRAME_GPUI_P (f)
	  && FRAME_DISPLAY_INFO (f) == dpyinfo
	  && !FRAME_TOOLTIP_P (f))
	{
	  int idx = primary_monitor;
	  for (int i = 0; i < n_monitors; i++)
	    {
	      if (f->left_pos >= monitors[i].geom.x
		  && f->left_pos < monitors[i].geom.x + monitors[i].geom.width
		  && f->top_pos >= monitors[i].geom.y
		  && f->top_pos < monitors[i].geom.y + monitors[i].geom.height)
		{
		  idx = i;
		  break;
		}
	    }
	  ASET (monitor_frames, idx, Fcons (frame, AREF (monitor_frames, idx)));
	}
    }

  Lisp_Object attributes_list
    = make_monitor_attribute_list (monitors, n_monitors, primary_monitor,
				   monitor_frames, "GPUI");
  free_monitors (monitors, n_monitors);
  return attributes_list;
}

DEFUN ("x-display-backing-store", Fx_display_backing_store,
       Sx_display_backing_store, 0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  check_gpui_display_info (terminal);
  return Qalways;
}

DEFUN ("x-display-save-under", Fx_display_save_under,
       Sx_display_save_under, 0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  check_gpui_display_info (terminal);
  return Qnil;
}

DEFUN ("x-display-planes", Fx_display_planes, Sx_display_planes,
       0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  struct gpui_display_info *dpyinfo = check_gpui_display_info (terminal);
  return make_fixnum (dpyinfo->n_planes);
}

DEFUN ("x-display-color-cells", Fx_display_color_cells,
       Sx_display_color_cells, 0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  check_gpui_display_info (terminal);
  return make_fixnum (16777216);
}

DEFUN ("x-display-visual-class", Fx_display_visual_class,
       Sx_display_visual_class, 0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  check_gpui_display_info (terminal);
  return Qtrue_color;
}

DEFUN ("xw-display-color-p", Fxw_display_color_p, Sxw_display_color_p,
       0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  struct gpui_display_info *dpyinfo = check_gpui_display_info (terminal);
  return dpyinfo->color_p ? Qt : Qnil;
}

DEFUN ("x-display-grayscale-p", Fx_display_grayscale_p,
       Sx_display_grayscale_p, 0, 1, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object terminal)
{
  check_gpui_display_info (terminal);
  return Qnil;
}

DEFUN ("xw-color-defined-p", Fxw_color_defined_p, Sxw_color_defined_p,
       1, 2, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object color, Lisp_Object frame)
{
  Emacs_Color foo;
  ((void) frame);
  CHECK_STRING (color);
  return gpui_get_color (SSDATA (color), &foo) == 0 ? Qt : Qnil;
}

DEFUN ("xw-color-values", Fxw_color_values, Sxw_color_values,
       1, 2, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object color, Lisp_Object frame)
{
  Emacs_Color foo;
  ((void) frame);
  CHECK_STRING (color);

  if (gpui_get_color (SSDATA (color), &foo) != 0)
    return Qnil;

  return list3i (foo.red, foo.green, foo.blue);
}

DEFUN ("x-synchronize", Fx_synchronize, Sx_synchronize, 1, 2, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object on, Lisp_Object terminal)
{
  ((void) on);
  ((void) terminal);
  return Qnil;
}

static Lisp_Object
gpui_hide_tip (bool delete_p)
{
  if (!NILP (tip_timer))
    {
      calln (Qcancel_timer, tip_timer);
      tip_timer = Qnil;
    }

  if (NILP (tip_frame))
    return Qnil;

  if (!FRAME_LIVE_P (XFRAME (tip_frame)))
    {
      tip_frame = Qnil;
      tip_last_frame = Qnil;
      tip_last_string = Qnil;
      tip_last_parms = Qnil;
      return Qnil;
    }

  if (!delete_p && !FRAME_VISIBLE_P (XFRAME (tip_frame)))
    return Qnil;

  specpdl_ref count = SPECPDL_INDEX ();
  specbind (Qinhibit_redisplay, Qt);
  specbind (Qinhibit_quit, Qt);

  if (delete_p)
    {
      delete_frame (tip_frame, Qnil);
      tip_frame = Qnil;
      tip_last_frame = Qnil;
      tip_last_string = Qnil;
      tip_last_parms = Qnil;
    }
  else
    gpui_unvisualize_frame (XFRAME (tip_frame));

  return unbind_to (count, Qt);
}

static bool
gpui_tip_pointer_in_parent (struct frame *parent, int *out_x, int *out_y)
{
  struct gpui_display_info *dpyinfo = FRAME_DISPLAY_INFO (parent);
  struct frame *mf = dpyinfo ? dpyinfo->last_mouse_motion_frame : NULL;

  if (!mf || !FRAME_LIVE_P (mf))
    return false;

  int x = dpyinfo->last_mouse_motion_x;
  int y = dpyinfo->last_mouse_motion_y;
  struct frame *cur = mf;

  while (cur && cur != parent)
    {
      x += cur->left_pos;
      y += cur->top_pos;
      cur = FRAME_PARENT_FRAME (cur);
    }

  if (cur != parent)
    return false;

  *out_x = x;
  *out_y = y;
  return true;
}

static void
gpui_compute_tip_xy (struct frame *parent, Lisp_Object parms,
		     int dx, int dy, int width, int height,
		     int *out_x, int *out_y)
{
  Lisp_Object left = Fcdr (Fassq (Qleft, parms));
  Lisp_Object top = Fcdr (Fassq (Qtop, parms));
  Lisp_Object right = Fcdr (Fassq (Qright, parms));
  Lisp_Object bottom = Fcdr (Fassq (Qbottom, parms));

  int pw = max (FRAME_PIXEL_WIDTH (parent), 1);
  int ph = max (FRAME_PIXEL_HEIGHT (parent), 1);
  int ptr_x = min (pw / 4, max (0, pw - width));
  int ptr_y = min (ph / 4, max (0, ph - height));

  if ((!FIXNUMP (left) && !FIXNUMP (right))
      || (!FIXNUMP (top) && !FIXNUMP (bottom)))
    gpui_tip_pointer_in_parent (parent, &ptr_x, &ptr_y);

  if (FIXNUMP (left))
    *out_x = XFIXNUM (left);
  else if (FIXNUMP (right))
    *out_x = XFIXNUM (right) - width;
  else if (ptr_x + dx + width <= pw)
    *out_x = max (0, ptr_x + dx);
  else if (ptr_x - dx - width >= 0)
    *out_x = ptr_x - dx - width;
  else
    *out_x = max (0, pw - width);

  if (FIXNUMP (top))
    *out_y = XFIXNUM (top);
  else if (FIXNUMP (bottom))
    *out_y = XFIXNUM (bottom) - height;
  else if (ptr_y + dy + height <= ph)
    *out_y = max (0, ptr_y + dy);
  else if (ptr_y - abs (dy) - height >= 0)
    *out_y = ptr_y - abs (dy) - height;
  else
    *out_y = max (0, ph - height);

  if (*out_x + width > pw)
    *out_x = max (0, pw - width);
  if (*out_y + height > ph)
    *out_y = max (0, ph - height);
  *out_x = max (0, *out_x);
  *out_y = max (0, *out_y);
}

static bool
gpui_tip_reuse_parms_match (Lisp_Object parms, Lisp_Object prev_parms)
{
  Lisp_Object prev = Fcopy_alist (prev_parms);

  for (Lisp_Object tail = parms; CONSP (tail); tail = XCDR (tail))
    {
      Lisp_Object elt = XCAR (tail);
      Lisp_Object parm = Fcar (elt);
      if (!EQ (parm, Qleft) && !EQ (parm, Qtop)
	  && !EQ (parm, Qright) && !EQ (parm, Qbottom))
	{
	  Lisp_Object last = Fassq (parm, prev);
	  if (NILP (Fequal (Fcdr (elt), Fcdr (last))))
	    return false;
	}
      prev = calln (Qassq_delete_all, parm, prev);
    }

  for (Lisp_Object tail = prev; CONSP (tail); tail = XCDR (tail))
    {
      Lisp_Object elt = XCAR (tail);
      Lisp_Object parm = Fcar (elt);
      if (!EQ (parm, Qleft) && !EQ (parm, Qtop)
	  && !EQ (parm, Qright) && !EQ (parm, Qbottom)
	  && !NILP (Fcdr (elt)))
	return false;
    }

  return true;
}

DEFUN ("x-hide-tip", Fx_hide_tip, Sx_hide_tip, 0, 0, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (void)
{
  return gpui_hide_tip (!tooltip_reuse_hidden_frame);
}

DEFUN ("x-show-tip", Fx_show_tip, Sx_show_tip, 1, 6, 0,
       doc: /* SKIP: real doc in xfns.c.  */)
  (Lisp_Object string, Lisp_Object frame, Lisp_Object parms,
   Lisp_Object timeout, Lisp_Object dx, Lisp_Object dy)
{
  specpdl_ref count = SPECPDL_INDEX ();
  int old_windows_or_buffers_changed = windows_or_buffers_changed;
  AUTO_STRING (tip_buf_name, " *tip*");

  specbind (Qinhibit_redisplay, Qt);

  CHECK_STRING (string);
  if (SCHARS (string) == 0)
    string = make_unibyte_string (" ", 1);

  if (NILP (frame))
    frame = selected_frame;
  struct frame *f = decode_window_system_frame (frame);
  XSETFRAME (frame, f);

  if (NILP (timeout))
    timeout = Vx_show_tooltip_timeout;
  CHECK_FIXNAT (timeout);

  if (NILP (dx))
    dx = make_fixnum (5);
  else
    CHECK_FIXNUM (dx);

  if (NILP (dy))
    dy = make_fixnum (10);
  else
    CHECK_FIXNUM (dy);

  if (!NILP (tip_frame) && FRAME_LIVE_P (XFRAME (tip_frame)))
    {
      struct frame *tip_f = XFRAME (tip_frame);
      if (FRAME_VISIBLE_P (tip_f)
	  && EQ (frame, tip_last_frame)
	  && !NILP (Fequal_including_properties (tip_last_string, string))
	  && !NILP (Fequal (tip_last_parms, parms)))
	{
	  int tip_x = 0, tip_y = 0;
	  if (!NILP (tip_timer))
	    {
	      calln (Qcancel_timer, tip_timer);
	      tip_timer = Qnil;
	    }
	  gpui_compute_tip_xy (f, parms, XFIXNUM (dx), XFIXNUM (dy),
			       FRAME_PIXEL_WIDTH (tip_f),
			       FRAME_PIXEL_HEIGHT (tip_f),
			       &tip_x, &tip_y);
	  tip_f->left_pos = tip_x;
	  tip_f->top_pos = tip_y;
	  if (FRAME_GPUI_WINDOW (tip_f))
	    gpui_rust_set_window_position (FRAME_GPUI_WINDOW (tip_f),
					   tip_x, tip_y);
	  goto start_timer;
	}
      else if (tooltip_reuse_hidden_frame && EQ (frame, tip_last_frame)
	       && gpui_tip_reuse_parms_match (parms, tip_last_parms))
	gpui_hide_tip (false);
      else
	gpui_hide_tip (true);
    }
  else
    gpui_hide_tip (true);

  tip_last_frame = frame;
  tip_last_string = string;
  tip_last_parms = Fcopy_alist (parms);

  if (NILP (tip_frame) || !FRAME_LIVE_P (XFRAME (tip_frame)))
    {
      Lisp_Object tip_parms = Fcopy_alist (parms);
      if (NILP (Fassq (Qname, tip_parms)))
	tip_parms = Fcons (Fcons (Qname, build_string ("tooltip")), tip_parms);
      if (NILP (Fassq (Qinternal_border_width, tip_parms)))
	tip_parms = Fcons (Fcons (Qinternal_border_width, make_fixnum (3)),
			   tip_parms);
      if (NILP (Fassq (Qchild_frame_border_width, tip_parms)))
	{
	  Lisp_Object bw = Fcdr (Fassq (Qborder_width, tip_parms));
	  tip_parms = Fcons (Fcons (Qchild_frame_border_width,
				    FIXNUMP (bw) ? bw : make_fixnum (1)),
			     tip_parms);
	}
      if (NILP (Fassq (Qforeground_color, tip_parms)))
	tip_parms = Fcons (Fcons (Qforeground_color, build_string ("black")),
			   tip_parms);
      if (NILP (Fassq (Qbackground_color, tip_parms)))
	tip_parms = Fcons (Fcons (Qbackground_color,
				  build_string ("lightyellow")),
			   tip_parms);
      tip_parms = Fcons (Fcons (Qparent_frame, frame), tip_parms);
      tip_parms = Fcons (Fcons (Qundecorated, Qt), tip_parms);
      tip_parms = Fcons (Fcons (Qno_accept_focus, Qt), tip_parms);
      tip_parms = Fcons (Fcons (Qno_focus_on_map, Qt), tip_parms);
      tip_parms = Fcons (Fcons (Qz_group, Qabove), tip_parms);
      tip_parms = Fcons (Fcons (Qminibuffer, Qnil), tip_parms);
      tip_parms = Fcons (Fcons (Qvisibility, Qnil), tip_parms);
      tip_parms = Fcons (Fcons (Qmenu_bar_lines, make_fixnum (0)), tip_parms);
      tip_parms = Fcons (Fcons (Qtab_bar_lines, make_fixnum (0)), tip_parms);
      tip_parms = Fcons (Fcons (Qtool_bar_lines, make_fixnum (0)), tip_parms);
      tip_parms = Fcons (Fcons (Qvertical_scroll_bars, Qnil), tip_parms);
      tip_parms = Fcons (Fcons (Qhorizontal_scroll_bars, Qnil), tip_parms);
      tip_parms = Fcons (Fcons (Qleft_fringe, make_fixnum (0)), tip_parms);
      tip_parms = Fcons (Fcons (Qright_fringe, make_fixnum (0)), tip_parms);
      tip_parms = Fcons (Fcons (Qtooltip, Qt), tip_parms);

      tip_frame = gpui_create_frame (tip_parms);
      if (NILP (tip_frame))
	return unbind_to (count, Qnil);

      struct frame *tf = XFRAME (tip_frame);
      tf->tooltip = true;
      tf->wants_modeline = false;
      tf->no_split = true;
      store_frame_param (tf, Qtooltip, Qt);
    }

  struct frame *tip_f = XFRAME (tip_frame);
  Lisp_Object window = FRAME_ROOT_WINDOW (tip_f);
  Lisp_Object tip_buf = Fget_buffer_create (tip_buf_name, Qnil);
  bset_left_margin_cols (XBUFFER (tip_buf), make_fixnum (0));
  bset_right_margin_cols (XBUFFER (tip_buf), make_fixnum (0));
  set_window_buffer (window, tip_buf, false, false);
  struct window *w = XWINDOW (window);
  w->pseudo_window_p = true;
  Fset_window_parameter (window, Qno_other_window, Qt);

  w->left_col = 0;
  w->top_line = 0;
  w->pixel_left = 0;
  w->pixel_top = 0;

  if (CONSP (Vx_max_tooltip_size)
      && RANGED_FIXNUMP (1, XCAR (Vx_max_tooltip_size), INT_MAX)
      && RANGED_FIXNUMP (1, XCDR (Vx_max_tooltip_size), INT_MAX))
    {
      w->total_cols = XFIXNAT (XCAR (Vx_max_tooltip_size));
      w->total_lines = XFIXNAT (XCDR (Vx_max_tooltip_size));
    }
  else
    {
      w->total_cols = 80;
      w->total_lines = 40;
    }

  w->pixel_width = w->total_cols * FRAME_COLUMN_WIDTH (tip_f);
  w->pixel_height = w->total_lines * FRAME_LINE_HEIGHT (tip_f);
  FRAME_TOTAL_COLS (tip_f) = w->total_cols;
  adjust_frame_glyphs (tip_f);

  specpdl_ref count_1 = SPECPDL_INDEX ();
  struct buffer *old_buffer = current_buffer;
  set_buffer_internal_1 (XBUFFER (w->contents));
  bset_truncate_lines (current_buffer, Qnil);
  specbind (Qinhibit_read_only, Qt);
  specbind (Qinhibit_modification_hooks, Qt);
  specbind (Qinhibit_point_motion_hooks, Qt);
  Ferase_buffer ();
  Finsert (1, &string);
  clear_glyph_matrix (w->desired_matrix);
  clear_glyph_matrix (w->current_matrix);
  struct text_pos pos;
  SET_TEXT_POS (pos, BEGV, BEGV_BYTE);
  try_window (window, pos, TRY_WINDOW_IGNORE_FONTS_CHANGE);

  Lisp_Object sz = Fwindow_text_pixel_size (window, Qnil, Qnil, Qnil,
					    make_fixnum (w->pixel_height),
					    Qnil, Qnil);
  int ibw = max (FRAME_INTERNAL_BORDER_WIDTH (tip_f), 0);
  int width = max ((int) XFIXNUM (Fcar (sz)) + 2 * ibw, 16);
  int height = max ((int) XFIXNUM (Fcdr (sz)) + 2 * ibw, 16);
  int tip_x = 0, tip_y = 0;

  gpui_compute_tip_xy (f, parms, XFIXNUM (dx), XFIXNUM (dy),
		       width, height, &tip_x, &tip_y);

  tip_f->left_pos = tip_x;
  tip_f->top_pos = tip_y;
  FRAME_PIXEL_WIDTH (tip_f) = width;
  FRAME_PIXEL_HEIGHT (tip_f) = height;
  w->pixel_left = ibw;
  w->pixel_top = ibw;
  w->pixel_width = max (width - 2 * ibw, 1);
  w->pixel_height = max (height - 2 * ibw, 1);
  if (FRAME_GPUI_WINDOW (tip_f))
    {
      gpui_rust_set_window_position (FRAME_GPUI_WINDOW (tip_f), tip_x, tip_y);
      gpui_rust_resize_window (FRAME_GPUI_WINDOW (tip_f), width, height);
    }
  struct gpui_output *tip_out = FRAME_OUTPUT_DATA (tip_f);
  if (tip_out)
    {
      tip_out->pending_ops_count = 0;
      tip_out->pending_text_len = 0;
      tip_out->pending_clear = true;
      tip_out->pending_dirty = true;
      tip_out->bg_rgb = (uint32_t) (FRAME_BACKGROUND_PIXEL (tip_f) & 0x00ffffffu);
    }
  gpui_visualize_frame (tip_f);

  w->must_be_updated_p = true;
  update_single_window (w);
  flush_frame (tip_f);

  set_buffer_internal_1 (old_buffer);
  unbind_to (count_1, Qnil);
  windows_or_buffers_changed = old_windows_or_buffers_changed;

 start_timer:
  tip_timer = calln (Qrun_at_time, timeout, Qnil, Qx_hide_tip);

  return unbind_to (count, Qnil);
}

static Lisp_Object
gpui_frame_geometry (Lisp_Object frame, Lisp_Object attribute)
{
  struct frame *f = decode_window_system_frame (frame);
  if (!FRAME_GPUI_WINDOW (f))
    return Qnil;

  int outer_left = f->left_pos;
  int outer_top = f->top_pos;
  int outer_width = f->pixel_width;
  int outer_height = f->pixel_height;

  int native_left = outer_left;
  int native_top = outer_top;
  int native_right = outer_left + outer_width;
  int native_bottom = outer_top + outer_height;

  int internal_border_width = FRAME_INTERNAL_BORDER_WIDTH (f);
  int menu_bar_height = FRAME_MENU_BAR_HEIGHT (f);
  int menu_bar_width = (menu_bar_height
			? max (outer_width - 2 * internal_border_width, 0)
			: 0);
  int tab_bar_height = FRAME_TAB_BAR_HEIGHT (f);
  int tab_bar_width = (tab_bar_height
		       ? max (outer_width - 2 * internal_border_width, 0)
		       : 0);
  int tool_bar_height = FRAME_TOOL_BAR_HEIGHT (f);
  int tool_bar_width = (tool_bar_height
			? max (outer_width - 2 * internal_border_width, 0)
			: 0);

  int inner_left = native_left + internal_border_width;
  int inner_top = (native_top + internal_border_width
		   + FRAME_TOP_MARGIN_HEIGHT (f));
  int inner_right = native_right - internal_border_width;
  int inner_bottom = (native_bottom - internal_border_width
		      - FRAME_TOOL_BAR_BOTTOM_HEIGHT (f));

  if (EQ (attribute, Qouter_edges))
    return list4i (outer_left, outer_top, native_right, native_bottom);
  else if (EQ (attribute, Qnative_edges))
    return list4i (native_left, native_top, native_right, native_bottom);
  else if (EQ (attribute, Qinner_edges))
    return list4i (inner_left, inner_top, inner_right, inner_bottom);
  else
    return
      list (Fcons (Qouter_position,
		   Fcons (make_fixnum (outer_left), make_fixnum (outer_top))),
	    Fcons (Qouter_size,
		   Fcons (make_fixnum (outer_width), make_fixnum (outer_height))),
	    Fcons (Qexternal_border_size,
		   Fcons (make_fixnum (0), make_fixnum (0))),
	    Fcons (Qtitle_bar_size,
		   Fcons (make_fixnum (0), make_fixnum (0))),
	    Fcons (Qmenu_bar_external,
		   FRAME_EXTERNAL_MENU_BAR (f) ? Qt : Qnil),
	    Fcons (Qmenu_bar_size,
		   Fcons (make_fixnum (menu_bar_width),
			  make_fixnum (menu_bar_height))),
	    Fcons (Qtab_bar_size,
		   Fcons (make_fixnum (tab_bar_width),
			  make_fixnum (tab_bar_height))),
	    Fcons (Qtool_bar_external, Qnil),
	    Fcons (Qtool_bar_position, FRAME_TOOL_BAR_POSITION (f)),
	    Fcons (Qtool_bar_size,
		   Fcons (make_fixnum (tool_bar_width),
			  make_fixnum (tool_bar_height))),
	    Fcons (Qinternal_border_width,
		   make_fixnum (internal_border_width)));
}

DEFUN ("gpui-frame-geometry", Fgpui_frame_geometry, Sgpui_frame_geometry,
       0, 1, 0,
       doc: /* Return geometric attributes of FRAME.
See `frame-geometry' for details.  */)
  (Lisp_Object frame)
{
  return gpui_frame_geometry (frame, Qnil);
}

DEFUN ("gpui-frame-edges", Fgpui_frame_edges, Sgpui_frame_edges,
       0, 2, 0,
       doc: /* Return edge coordinates of FRAME.
See `frame-edges' for details.  */)
  (Lisp_Object frame, Lisp_Object type)
{
  return gpui_frame_geometry (frame, ((EQ (type, Qouter_edges)
				       || EQ (type, Qinner_edges))
				      ? type : Qnative_edges));
}

DEFUN ("gpui-mouse-absolute-pixel-position",
       Fgpui_mouse_absolute_pixel_position,
       Sgpui_mouse_absolute_pixel_position, 0, 0, 0,
       doc: /* Return absolute position of mouse cursor in pixels.
See `mouse-absolute-pixel-position' for details.  */)
  (void)
{
  struct frame *f = SELECTED_FRAME ();
  struct gpui_display_info *dpyinfo
    = FRAME_GPUI_P (f) ? FRAME_DISPLAY_INFO (f) : NULL;

  if (dpyinfo && dpyinfo->last_mouse_motion_frame
      && FRAME_LIVE_P (dpyinfo->last_mouse_motion_frame))
    {
      struct frame *mf = dpyinfo->last_mouse_motion_frame;
      return Fcons (make_fixnum (mf->left_pos + dpyinfo->last_mouse_motion_x),
		    make_fixnum (mf->top_pos + dpyinfo->last_mouse_motion_y));
    }

  return Fcons (make_fixnum (0), make_fixnum (0));
}

DEFUN ("gpui-set-mouse-absolute-pixel-position",
       Fgpui_set_mouse_absolute_pixel_position,
       Sgpui_set_mouse_absolute_pixel_position, 2, 2, 0,
       doc: /* Move mouse pointer to absolute pixel position (X, Y).
See `set-mouse-absolute-pixel-position' for details.  */)
  (Lisp_Object x, Lisp_Object y)
{
  CHECK_FIXNUM (x);
  CHECK_FIXNUM (y);
  return Qnil;
}

DEFUN ("gpui-frame-restack", Fgpui_frame_restack, Sgpui_frame_restack,
       2, 3, 0,
       doc: /* Restack FRAME1 below or above FRAME2.
See `frame-restack' for details.  */)
  (Lisp_Object frame1, Lisp_Object frame2, Lisp_Object above)
{
  struct frame *f1 = decode_window_system_frame (frame1);
  struct frame *f2 = decode_window_system_frame (frame2);

  if (!(FRAME_GPUI_WINDOW (f1) && FRAME_GPUI_WINDOW (f2)))
    error ("Cannot restack frames");

  gpui_rust_raise_lower_window (FRAME_GPUI_WINDOW (f1), !NILP (above));
  return Qt;
}

DEFUN ("gpui-set-text-rendering-mode", Fgpui_set_text_rendering_mode,
       Sgpui_set_text_rendering_mode, 1, 1, 0,
       doc: /* Set GPUI text antialiasing mode to MODE.
MODE should be `grayscale' (default), `subpixel', or `default'.  */)
  (Lisp_Object mode)
{
  uint32_t code = 0;
  Lisp_Object ret = mode;

  if (EQ (mode, Qgrayscale))
    code = 2;
  else if (EQ (mode, Qsubpixel))
    code = 1;
  else if (EQ (mode, Qdefault) || NILP (mode))
    {
      code = 0;
      ret = Qdefault;
    }
  else
    error ("Invalid GPUI text rendering mode; expected grayscale, subpixel, or default");

  gpui_rust_set_text_rendering_mode (code);
  return ret;
}

DEFUN ("gpui-frame-stats", Fgpui_frame_stats, Sgpui_frame_stats, 0, 0, 0,
       doc: /* Return GPUI renderer and glyph-cache statistics as an alist.  */)
  (void)
{
  struct gpui_frame_stats st;
  if (!gpui_rust_get_frame_stats (&st))
    return Qnil;

  return list (Fcons (Qframes_painted, make_uint (st.frames_painted)),
	       Fcons (Qlast_paint_us, make_uint (st.last_paint_us)),
	       Fcons (Qavg_paint_us, make_uint (st.avg_paint_us)),
	       Fcons (Qlast_op_count, make_uint (st.last_op_count)),
	       Fcons (Qfill_batches_merged, make_uint (st.fill_batches_merged)),
	       Fcons (Qglyph_cache_hits, make_uint (st.glyph_cache_hits)),
	       Fcons (Qglyph_cache_misses, make_uint (st.glyph_cache_misses)),
	       Fcons (Qglyph_cache_entries, make_uint (st.glyph_cache_entries)));
}

/* Must match frame_parms[] in frame.c in order and length (63 entries).  */
frame_parm_handler gpui_frame_parm_handlers[] =
  {
    gui_set_autoraise,
    gui_set_autolower,
    gpui_set_background_color,
    NULL, /* border-color */
    gui_set_border_width,
    gpui_set_cursor_color,
    gpui_set_cursor_type,
    gui_set_font,
    gpui_set_foreground_color,
    NULL, /* icon-name */
    NULL, /* icon-type */
    gpui_set_child_frame_border_width,
    gpui_set_internal_border_width,
    gui_set_right_divider_width,
    gui_set_bottom_divider_width,
    gpui_set_menu_bar_lines,
    gpui_set_mouse_color,
    gpui_explicitly_set_name,
    gui_set_scroll_bar_width,
    gui_set_scroll_bar_height,
    gpui_set_title,
    gui_set_unsplittable,
    gui_set_vertical_scroll_bars,
    gui_set_horizontal_scroll_bars,
    gui_set_visibility,
    gpui_set_tab_bar_lines,
    gpui_set_tool_bar_lines,
    NULL, /* scroll-bar-foreground */
    NULL, /* scroll-bar-background */
    gui_set_screen_gamma,
    gui_set_line_spacing,
    gui_set_left_fringe,
    gui_set_right_fringe,
    NULL, /* wait-for-wm */
    gui_set_fullscreen,
    gui_set_font_backend,
    gui_set_alpha,
    NULL, /* sticky */
    NULL, /* tool-bar-position */
    NULL, /* inhibit-double-buffering */
    gpui_set_undecorated,
    gpui_set_parent_frame,
    gpui_set_skip_taskbar,
    gpui_set_no_focus_on_map,
    gpui_set_no_accept_focus,
    gpui_set_z_group,
    gpui_set_override_redirect,
    gui_set_no_special_glyphs,
    gui_set_alpha_background,
    gui_set_borders_respect_alpha_background,
    NULL, /* use-frame-synchronization */
    NULL, /* display */
    NULL, /* left */
    NULL, /* top */
    NULL, /* width */
    NULL, /* height */
    NULL, /* parent-id */
    NULL, /* window-id */
    NULL, /* outer-window-id */
    NULL, /* explicit-name */
    NULL, /* modeline */
    NULL, /* buffer-list */
    NULL, /* buried-buffer-list */
  };

void
syms_of_gpuifns (void)
{
  DEFSYM (Qalways, "always");
  DEFSYM (Qtrue_color, "true-color");
  DEFSYM (Qx_hide_tip, "x-hide-tip");
  DEFSYM (Qcancel_timer, "cancel-timer");
  DEFSYM (Qrun_at_time, "run-at-time");
  DEFSYM (Qassq_delete_all, "assq-delete-all");
  DEFSYM (Qframes_painted, "frames-painted");
  DEFSYM (Qlast_paint_us, "last-paint-us");
  DEFSYM (Qavg_paint_us, "avg-paint-us");
  DEFSYM (Qlast_op_count, "last-op-count");
  DEFSYM (Qfill_batches_merged, "fill-batches-merged");
  DEFSYM (Qglyph_cache_hits, "glyph-cache-hits");
  DEFSYM (Qglyph_cache_misses, "glyph-cache-misses");
  DEFSYM (Qglyph_cache_entries, "glyph-cache-entries");
  DEFSYM (Qgrayscale, "grayscale");
  DEFSYM (Qsubpixel, "subpixel");

  defsubr (&Sx_open_connection);
  defsubr (&Sx_close_connection);
  defsubr (&Sx_create_frame);
  defsubr (&Sx_display_list);
  defsubr (&Sx_display_screens);
  defsubr (&Sx_display_pixel_width);
  defsubr (&Sx_display_pixel_height);
  defsubr (&Sx_display_mm_width);
  defsubr (&Sx_display_mm_height);
  defsubr (&Sgpui_display_monitor_attributes_list);
  defsubr (&Sx_display_backing_store);
  defsubr (&Sx_display_save_under);
  defsubr (&Sx_display_planes);
  defsubr (&Sx_display_color_cells);
  defsubr (&Sx_display_visual_class);
  defsubr (&Sxw_display_color_p);
  defsubr (&Sx_display_grayscale_p);
  defsubr (&Sxw_color_defined_p);
  defsubr (&Sxw_color_values);
  defsubr (&Sx_synchronize);
  defsubr (&Sx_hide_tip);
  defsubr (&Sx_show_tip);
  defsubr (&Sgpui_frame_geometry);
  defsubr (&Sgpui_frame_edges);
  defsubr (&Sgpui_mouse_absolute_pixel_position);
  defsubr (&Sgpui_set_mouse_absolute_pixel_position);
  defsubr (&Sgpui_frame_restack);
  defsubr (&Sgpui_set_text_rendering_mode);
  defsubr (&Sgpui_frame_stats);

  tip_frame = Qnil;
  staticpro (&tip_frame);
  tip_timer = Qnil;
  staticpro (&tip_timer);
  tip_last_frame = Qnil;
  staticpro (&tip_last_frame);
  tip_last_string = Qnil;
  staticpro (&tip_last_string);
  tip_last_parms = Qnil;
  staticpro (&tip_last_parms);

  DEFVAR_LISP ("x-max-tooltip-size", Vx_max_tooltip_size,
	       doc: /* SKIP: real doc in xfns.c.  */);
  Vx_max_tooltip_size = Qnil;

  DEFVAR_LISP ("x-cursor-fore-pixel", Vx_cursor_fore_pixel,
	       doc: /* SKIP: real doc in xfns.c.  */);
  Vx_cursor_fore_pixel = Qnil;

  DEFVAR_LISP ("x-pointer-shape", Vx_pointer_shape,
	       doc: /* SKIP: real doc in xfns.c.  */);
  Vx_pointer_shape = Qnil;

  DEFVAR_LISP ("x-hourglass-pointer-shape", Vx_hourglass_pointer_shape,
	       doc: /* SKIP: real doc in xfns.c.  */);
  Vx_hourglass_pointer_shape = Qnil;

  DEFVAR_LISP ("x-sensitive-text-pointer-shape",
	       Vx_sensitive_text_pointer_shape,
	       doc: /* SKIP: real doc in xfns.c.  */);
  Vx_sensitive_text_pointer_shape = Qnil;
}
