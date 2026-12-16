/* Minimal GPUI font driver for Phase 1 skeleton window bring-up.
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
#include "dispextern.h"
#include "frame.h"
#include "font.h"
#include "pdumper.h"
#include "gpuiterm.h"

static Lisp_Object gpuifont_cache;

static Lisp_Object
gpuifont_get_cache (struct frame *f)
{
  if (f && FRAME_TERMINAL (f))
    {
      Lisp_Object cache = TERMINAL_FONT_CACHE (FRAME_TERMINAL (f));
      if (!NILP (cache))
	return cache;
    }
  return gpuifont_cache;
}

static Lisp_Object
gpuifont_make_entity (void)
{
  Lisp_Object entity = font_make_entity ();

  ASET (entity, FONT_TYPE_INDEX, Qgpuifont);
  ASET (entity, FONT_FOUNDRY_INDEX, Qunknown);
  ASET (entity, FONT_FAMILY_INDEX, Qmonospace);
  ASET (entity, FONT_ADSTYLE_INDEX, Qnil);
  ASET (entity, FONT_REGISTRY_INDEX, Qiso10646_1);
  FONT_SET_STYLE (entity, FONT_WEIGHT_INDEX, Qnormal);
  FONT_SET_STYLE (entity, FONT_SLANT_INDEX, Qnormal);
  FONT_SET_STYLE (entity, FONT_WIDTH_INDEX, Qnormal);
  ASET (entity, FONT_SIZE_INDEX, make_fixnum (0));
  ASET (entity, FONT_DPI_INDEX, make_fixnum (96));
  ASET (entity, FONT_SPACING_INDEX, make_fixnum (FONT_SPACING_MONO));
  ASET (entity, FONT_AVGWIDTH_INDEX, make_fixnum (0));

  return entity;
}

static Lisp_Object
gpuifont_list (struct frame *f, Lisp_Object font_spec)
{
  ((void) f);

  if (CONSP (assq_no_quit (QCotf, AREF (font_spec, FONT_EXTRA_INDEX))))
    return Qnil;

  return list1 (gpuifont_make_entity ());
}

static Lisp_Object
gpuifont_match (struct frame *f, Lisp_Object font_spec)
{
  ((void) f);
  ((void) font_spec);
  return gpuifont_make_entity ();
}

static Lisp_Object
gpuifont_list_family (struct frame *f)
{
  ((void) f);
  return list1 (Qmonospace);
}

static Lisp_Object
gpuifont_open (struct frame *f, Lisp_Object font_entity, int pixel_size)
{
  Lisp_Object font_object;
  struct font *font;

  ((void) f);
  if (pixel_size <= 0)
    pixel_size = 14;

  font_object = font_make_object (VECSIZE (struct font),
				  font_entity, pixel_size);
  ASET (font_object, FONT_TYPE_INDEX, Qgpuifont);

  font = XFONT_OBJECT (font_object);
  font->driver = &gpuifont_driver;
  font->encoding_charset = -1;
  font->repertory_charset = -1;
  font->pixel_size = pixel_size;
  font->ascent = 12;
  font->descent = 4;
  font->height = 16;
  font->default_ascent = 12;
  font->space_width = 8;
  font->average_width = 8;
  font->min_width = 8;
  font->max_width = 8;
  font->underline_thickness = 1;
  font->underline_position = 1;
  font->baseline_offset = 0;
  font->vertical_centering = 0;
  font->relative_compose = 0;

  font->props[FONT_NAME_INDEX] = build_string ("monospace-14");
  font->props[FONT_FULLNAME_INDEX] = build_string ("monospace-14");

  return font_object;
}

static void
gpuifont_close (struct font *font)
{
  ((void) font);
}

static unsigned int
gpuifont_encode_char (struct font *font, int c)
{
  ((void) font);
  return c >= 0 ? (unsigned int) c : FONT_INVALID_CODE;
}

static void
gpuifont_text_extents (struct font *font, const unsigned int *code,
		       int nglyphs, struct font_metrics *metrics)
{
  ((void) code);
  if (!metrics)
    return;

  metrics->width = nglyphs * font->space_width;
  metrics->lbearing = 0;
  metrics->rbearing = metrics->width;
  metrics->ascent = font->ascent;
  metrics->descent = font->descent;
}

static int
gpuifont_draw (struct glyph_string *s, int from, int to,
	       int x, int y, bool with_background)
{
  ((void) s);
  ((void) x);
  ((void) y);
  ((void) with_background);
  return to - from;
}

struct font_driver const gpuifont_driver =
  {
    .type = LISPSYM_INITIALLY (Qgpuifont),
    .case_sensitive = false,
    .get_cache = gpuifont_get_cache,
    .list = gpuifont_list,
    .match = gpuifont_match,
    .list_family = gpuifont_list_family,
    .open_font = gpuifont_open,
    .close_font = gpuifont_close,
    .encode_char = gpuifont_encode_char,
    .text_extents = gpuifont_text_extents,
    .draw = gpuifont_draw,
  };

static void
syms_of_gpuifont_for_pdumper (void)
{
  register_font_driver (&gpuifont_driver, NULL);
}

void
syms_of_gpuifont (void)
{
  DEFSYM (Qgpuifont, "gpuifont");
  DEFSYM (Qmonospace, "monospace");
  DEFSYM (Qunknown, "unknown");

  gpuifont_cache = list1 (Qt);
  staticpro (&gpuifont_cache);

  pdumper_do_now_and_after_load (syms_of_gpuifont_for_pdumper);
}
