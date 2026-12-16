/* GPUI clipboard and selection primitives for GNU Emacs.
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

#include "lisp.h"
#include "blockinput.h"
#include "coding.h"
#include "frame.h"
#include "gpui_ffi.h"
#include "gpuiterm.h"

static bool gpui_owned_clipboard;
static bool gpui_owned_primary;

static bool
gpui_selection_is_primary (Lisp_Object selection)
{
  return EQ (selection, QPRIMARY);
}

static bool
gpui_selection_supported_p (Lisp_Object selection)
{
  return NILP (selection) || EQ (selection, QCLIPBOARD)
    || EQ (selection, QPRIMARY);
}

DEFUN ("gpui-set-clipboard-text", Fgpui_set_clipboard_text,
       Sgpui_set_clipboard_text, 1, 2, 0,
       doc: /* Set system selection SELECTION to TEXT on GPUI displays.
TEXT may be a string, or nil to disown SELECTION.
SELECTION defaults to `CLIPBOARD'; `PRIMARY' is also supported on Linux.  */)
  (Lisp_Object text, Lisp_Object selection)
{
  if (!gpui_selection_supported_p (selection))
    return Qnil;

  bool primary = gpui_selection_is_primary (selection);
  bool *owned = primary ? &gpui_owned_primary : &gpui_owned_clipboard;

  if (NILP (text))
    {
      gpui_rust_clipboard_set (primary, NULL, 0);
      *owned = false;
      return Qnil;
    }

  CHECK_STRING (text);
  Lisp_Object utf8 = ENCODE_UTF_8 (text);
  bool ok = gpui_rust_clipboard_set (primary,
				     (const uint8_t *) SDATA (utf8),
				     (size_t) SBYTES (utf8));
  *owned = ok;
  return ok ? Qt : Qnil;
}

DEFUN ("gpui-get-clipboard-text", Fgpui_get_clipboard_text,
       Sgpui_get_clipboard_text, 0, 1, 0,
       doc: /* Return text from system selection SELECTION on GPUI displays, or nil.
SELECTION defaults to `CLIPBOARD'; `PRIMARY' is also supported on Linux.  */)
  (Lisp_Object selection)
{
  if (!gpui_selection_supported_p (selection))
    return Qnil;

  bool primary = gpui_selection_is_primary (selection);
  ptrdiff_t len = gpui_rust_clipboard_get (primary, NULL, 0);
  if (len < 0)
    return Qnil;
  if (len == 0)
    return empty_unibyte_string;

  uint8_t *buf = xmalloc ((size_t) len);
  ptrdiff_t actual = gpui_rust_clipboard_get (primary, buf, (size_t) len);
  if (actual < 0)
    {
      xfree (buf);
      return Qnil;
    }

  ptrdiff_t use_len = min (len, actual);
  Lisp_Object str = make_string ((const char *) buf, use_len);
  xfree (buf);
  return str;
}

DEFUN ("gpui-selection-owner-p", Fgpui_selection_owner_p,
       Sgpui_selection_owner_p, 0, 1, 0,
       doc: /* Return non-nil if Emacs owns GPUI selection SELECTION.  */)
  (Lisp_Object selection)
{
  if (!gpui_selection_supported_p (selection))
    return Qnil;
  return (gpui_selection_is_primary (selection)
	  ? gpui_owned_primary : gpui_owned_clipboard) ? Qt : Qnil;
}

DEFUN ("gpui-selection-exists-p", Fgpui_selection_exists_p,
       Sgpui_selection_exists_p, 0, 1, 0,
       doc: /* Return non-nil if GPUI selection SELECTION currently has a value.  */)
  (Lisp_Object selection)
{
  if (!gpui_selection_supported_p (selection))
    return Qnil;
  return gpui_rust_clipboard_get (gpui_selection_is_primary (selection),
				  NULL, 0) >= 0 ? Qt : Qnil;
}

void
syms_of_gpuiselect (void)
{
  DEFSYM (QCLIPBOARD, "CLIPBOARD");

  defsubr (&Sgpui_set_clipboard_text);
  defsubr (&Sgpui_get_clipboard_text);
  defsubr (&Sgpui_selection_owner_p);
  defsubr (&Sgpui_selection_exists_p);
}
