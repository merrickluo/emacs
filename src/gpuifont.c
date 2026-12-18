/* GPUI font driver backed by GPUI's TextSystem via FFI.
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

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <c-strcase.h>

#include "lisp.h"
#include "dispextern.h"
#include "frame.h"
#include "font.h"
#include "pdumper.h"
#include "gpui_ffi.h"
#include "gpuiterm.h"

#define GPUIFONT_ASCII_MAX 128
#define GPUIFONT_CACHE_SLOTS 64

struct gpuifont_char_slot
{
  uint32_t codepoint;
  uint8_t state; /* 0 = empty, 1 = absent, 2 = present */
  uint8_t pad[3];
};

struct gpuifont_metric_slot
{
  struct font_metrics metrics;
  uint32_t codepoint;
  uint8_t state; /* 0 = empty, 1 = populated */
  uint8_t pad[3];
};

/* Emacs keeps encoded font codes in 16 bits, so supplementary
   codepoints need per-font 16-bit aliases.  */
struct gpuifont_extra_code
{
  uint16_t code;
  uint32_t codepoint;
};

struct gpuifont_info
{
  struct font font;
  uint32_t handle;
  uint8_t is_monospace;
  uint8_t ascii_ok[GPUIFONT_ASCII_MAX];
  uint8_t ascii_metric_state[GPUIFONT_ASCII_MAX];
  struct font_metrics ascii_metrics[GPUIFONT_ASCII_MAX];
  struct gpuifont_char_slot char_slots[GPUIFONT_CACHE_SLOTS];
  struct gpuifont_metric_slot metric_slots[GPUIFONT_CACHE_SLOTS];
  struct gpuifont_extra_code *extra_codes;
  size_t extra_count;
  size_t extra_capacity;
  unsigned next_extra_code;
};

static Lisp_Object gpuifont_cache;

uint32_t
gpuifont_get_handle (struct font *font)
{
  if (!font || font->driver != &gpuifont_driver)
    return 0;
  return ((struct gpuifont_info *) font)->handle;
}

static struct gpuifont_info *
gpuifont_get_info (struct font *font)
{
  if (!font || font->driver != &gpuifont_driver)
    return NULL;
  return (struct gpuifont_info *) font;
}

static unsigned
gpuifont_cache_slot (uint32_t codepoint)
{
  return (codepoint * 2654435761u) & (GPUIFONT_CACHE_SLOTS - 1);
}

static void
gpuifont_init_cache (struct gpuifont_info *info)
{
  memset (info->ascii_ok, 0, sizeof info->ascii_ok);
  memset (info->ascii_metric_state, 0, sizeof info->ascii_metric_state);
  memset (info->char_slots, 0, sizeof info->char_slots);
  memset (info->metric_slots, 0, sizeof info->metric_slots);
}

#define GPUIFONT_FAMILY_CACHE_SLOTS 1024

struct gpuifont_family_cache_entry
{
  uint64_t hash;
  uint32_t codepoint;
  uint8_t state; /* 0 = empty, 1 = absent, 2 = present */
  char family[56];
};

static struct gpuifont_family_cache_entry
  gpuifont_family_cache[GPUIFONT_FAMILY_CACHE_SLOTS];

static uint64_t
gpuifont_family_hash (const char *family, uint32_t codepoint)
{
  uint64_t h = 1469598103934665603ull;
  for (const unsigned char *p = (const unsigned char *) family; *p; p++)
    {
      h ^= *p;
      h *= 1099511628211ull;
    }
  h ^= codepoint;
  h *= 1099511628211ull;
  return h;
}

static bool
gpuifont_family_has_char_cached (const char *family, uint32_t codepoint)
{
  size_t len = strlen (family);
  uint64_t h = gpuifont_family_hash (family, codepoint);
  struct gpuifont_family_cache_entry *e
    = &gpuifont_family_cache[h & (GPUIFONT_FAMILY_CACHE_SLOTS - 1)];
  if (e->state != 0 && e->hash == h && e->codepoint == codepoint
      && len < sizeof e->family && memcmp (e->family, family, len + 1) == 0)
    return e->state == 2;
  bool found = gpui_rust_font_family_has_char (family, codepoint) != 0;
  if (len < sizeof e->family)
    {
      e->hash = h;
      e->codepoint = codepoint;
      memcpy (e->family, family, len + 1);
      e->state = found ? 2 : 1;
    }
  return found;
}

static bool
gpuifont_info_has_char (struct gpuifont_info *info, uint32_t codepoint)
{
  if (codepoint < GPUIFONT_ASCII_MAX)
    {
      uint8_t st = info->ascii_ok[codepoint];
      if (st != 0)
        return st == 2;
      bool ok = gpui_rust_font_has_char (info->handle, codepoint);
      info->ascii_ok[codepoint] = ok ? 2 : 1;
      return ok;
    }
  unsigned slot = gpuifont_cache_slot (codepoint);
  struct gpuifont_char_slot *s = &info->char_slots[slot];
  if (s->state != 0 && s->codepoint == codepoint)
    return s->state == 2;
  bool ok = gpui_rust_font_has_char (info->handle, codepoint);
  s->codepoint = codepoint;
  s->state = ok ? 2 : 1;
  return ok;
}

static uint32_t
gpuifont_decode_char (struct gpuifont_info *info, unsigned int code)
{
  if (!info || info->extra_count == 0 || code > 0xFFFF)
    return code;
  size_t lo = 0, hi = info->extra_count;
  while (lo < hi)
    {
      size_t mid = lo + (hi - lo) / 2;
      if (info->extra_codes[mid].code > code)
	lo = mid + 1;
      else
	hi = mid;
    }
  if (lo < info->extra_count && info->extra_codes[lo].code == code)
    return info->extra_codes[lo].codepoint;
  return code;
}

static unsigned int
gpuifont_encode_extra (struct gpuifont_info *info, uint32_t codepoint)
{
  for (size_t i = 0; i < info->extra_count; i++)
    if (info->extra_codes[i].codepoint == codepoint)
      return info->extra_codes[i].code;

  unsigned int code = info->next_extra_code;
  while (code > 0 && gpuifont_info_has_char (info, code))
    code--;
  if (code == 0)
    return FONT_INVALID_CODE;
  info->next_extra_code = code - 1;

  if (info->extra_count == info->extra_capacity)
    {
      size_t capacity = info->extra_capacity ? info->extra_capacity * 2 : 64;
      info->extra_codes
	= xrealloc (info->extra_codes, capacity * sizeof *info->extra_codes);
      info->extra_capacity = capacity;
    }
  info->extra_codes[info->extra_count].code = (uint16_t) code;
  info->extra_codes[info->extra_count].codepoint = codepoint;
  info->extra_count++;
  return code;
}

uint32_t
gpuifont_decode_charcode (struct font *font, unsigned int code)
{
  return gpuifont_decode_char (gpuifont_get_info (font), code);
}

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

static bool
gpuifont_family_is_alias (const char *name)
{
  return (xstrcasecmp (name, "monospace") == 0
	  || xstrcasecmp (name, "fixed") == 0
	  || xstrcasecmp (name, "mono") == 0
	  || xstrcasecmp (name, "sans-serif") == 0
	  || xstrcasecmp (name, "sans") == 0
	  || xstrcasecmp (name, "serif") == 0
	  || xstrcasecmp (name, "variable-pitch") == 0);
}

static bool
gpuifont_family_exists (const char *requested, char *matched_buf, size_t buf_len)
{
  if (!requested || !*requested)
    return false;

  size_t count = gpui_rust_font_family_count ();
  for (size_t i = 0; i < count; i++)
    {
      char buf[128];
      if (!gpui_rust_font_family_name (i, buf, sizeof buf))
	continue;
      if (xstrcasecmp (buf, requested) == 0)
	{
	  if (matched_buf && buf_len > 0)
	    {
	      size_t n = strnlen (buf, buf_len - 1);
	      memcpy (matched_buf, buf, n);
	      matched_buf[n] = '\0';
	    }
	  return true;
	}
    }

  if (gpuifont_family_is_alias (requested))
    {
      if (matched_buf && buf_len > 0)
	{
	  size_t n = strnlen (requested, buf_len - 1);
	  memcpy (matched_buf, requested, n);
	  matched_buf[n] = '\0';
	}
      return true;
    }

  return false;
}

static Lisp_Object
gpuifont_make_entity_numeric (Lisp_Object family_sym, int weight, int slant,
			      int width, bool is_monospace, int size_px,
			      int dpi)
{
  Lisp_Object entity = font_make_entity ();

  ASET (entity, FONT_TYPE_INDEX, Qgpuifont);
  ASET (entity, FONT_FOUNDRY_INDEX, Qunknown);
  ASET (entity, FONT_FAMILY_INDEX,
	SYMBOLP (family_sym) && !NILP (family_sym) ? family_sym : Qmonospace);
  ASET (entity, FONT_ADSTYLE_INDEX, Qnil);
  ASET (entity, FONT_REGISTRY_INDEX, Qiso10646_1);

  FONT_SET_STYLE (entity, FONT_WEIGHT_INDEX,
		  make_fixnum (weight >= 0 ? weight : 80));
  FONT_SET_STYLE (entity, FONT_SLANT_INDEX,
		  make_fixnum (slant >= 0 ? slant : 100));
  FONT_SET_STYLE (entity, FONT_WIDTH_INDEX,
		  make_fixnum (width >= 0 ? width : 100));

  ASET (entity, FONT_SIZE_INDEX, make_fixnum (size_px > 0 ? size_px : 0));
  ASET (entity, FONT_DPI_INDEX, make_fixnum (dpi > 0 ? dpi : 96));
  ASET (entity, FONT_SPACING_INDEX,
	make_fixnum (is_monospace ? FONT_SPACING_MONO
		     : FONT_SPACING_PROPORTIONAL));
  ASET (entity, FONT_AVGWIDTH_INDEX, make_fixnum (0));

  return entity;
}

static Lisp_Object
gpuifont_append_family_entities (Lisp_Object result, Lisp_Object family_sym,
				 const char *family_str, int dpi)
{
  struct gpui_font_face_info faces[64];
  size_t count = gpui_rust_font_list_faces (family_str, faces,
					    countof (faces));
  if (count == 0)
    return Fcons (gpuifont_make_entity_numeric (family_sym, 80, 100, 100,
						true, 0, dpi),
		  result);

  for (size_t i = count; i > 0; i--)
    {
      const struct gpui_font_face_info *fi = &faces[i - 1];
      result = Fcons (gpuifont_make_entity_numeric (family_sym, fi->weight,
						    fi->slant, fi->width,
						    fi->is_monospace != 0,
						    0, dpi),
		      result);
    }
  return result;
}

struct gpui_registry_entry
{
  const char *name;
  uint32_t chars[4];
  const char *lang;
};

static const struct gpui_registry_entry gpui_registry_table[] =
  {
    { "gb2312.1980", { 0x4E13, 0x5B57, 0 }, "zh-cn" },
    { "gb18030", { 0x4E13, 0x5B57, 0 }, "zh-cn" },
    { "gbk", { 0x4E06, 0x5B57, 0 }, "zh-cn" },
    { "big5", { 0x9C21, 0x5B57, 0 }, "zh-tw" },
    { "cns11643", { 0x5B57, 0 }, "zh-tw" },
    { "jisx0208", { 0x4E55, 0x304B, 0 }, "ja" },
    { "jisx0201", { 0xFF71, 0 }, "ja" },
    { "jisx0212", { 0x4E44, 0 }, "ja" },
    { "jisx0213", { 0xFA10, 0 }, "ja" },
    { "ksc5601", { 0xAC00, 0 }, "ko" },
    { "ksx1001", { 0xAC00, 0 }, "ko" },
    { NULL, { 0 }, NULL }
  };

static bool
gpui_registry_prefix (const char *reg, const char *prefix)
{
  return c_strncasecmp (reg, prefix, strlen (prefix)) == 0;
}

static bool
gpuifont_registry_supported (Lisp_Object registry, const char **lang,
			     uint32_t *chars, size_t *chars_count,
			     size_t max_chars)
{
  *chars_count = 0;
  if (NILP (registry) || !SYMBOLP (registry))
    return true;
  if (EQ (registry, Qiso10646_1) || EQ (registry, Qunicode_bmp)
      || EQ (registry, Qascii_0))
    return true;

  const char *reg = SSDATA (SYMBOL_NAME (registry));
  if (gpui_registry_prefix (reg, "iso10646")
      || gpui_registry_prefix (reg, "unicode")
      || gpui_registry_prefix (reg, "ascii")
      || gpui_registry_prefix (reg, "iso8859-"))
    return true;

  for (size_t i = 0; gpui_registry_table[i].name; i++)
    if (gpui_registry_prefix (reg, gpui_registry_table[i].name))
      {
	const struct gpui_registry_entry *entry = &gpui_registry_table[i];
	*lang = entry->lang;
	for (size_t j = 0; j < 4 && entry->chars[j]; j++)
	  if (*chars_count < max_chars)
	    chars[(*chars_count)++] = entry->chars[j];
	return true;
      }
  return false;
}

static bool
gpuifont_spec_lang (Lisp_Object font_spec, char *buf, size_t buf_len)
{
  Lisp_Object extra = AREF (font_spec, FONT_EXTRA_INDEX);
  Lisp_Object val = assq_no_quit (QClang, extra);
  if (!CONSP (val))
    return false;
  val = XCDR (val);
  if (CONSP (val))
    val = XCAR (val);
  if (!SYMBOLP (val) || NILP (val))
    return false;
  Lisp_Object name = SYMBOL_NAME (val);
  ptrdiff_t len = SBYTES (name);
  if (len <= 0 || (size_t) len >= buf_len)
    return false;
  memcpy (buf, SSDATA (name), len);
  buf[len] = '\0';
  return true;
}

static bool
gpuifont_spec_script_chars (Lisp_Object font_spec, uint32_t *chars,
			     size_t *chars_count, size_t max_chars,
			     int *any_char)
{
  Lisp_Object extra = AREF (font_spec, FONT_EXTRA_INDEX);
  Lisp_Object val = assq_no_quit (QCscript, extra);
  if (!CONSP (val))
    return false;
  val = XCDR (val);
  if (!SYMBOLP (val) || NILP (val))
    return false;
  Lisp_Object chars_val = assq_no_quit (val, Vscript_representative_chars);
  if (!CONSP (chars_val))
    return false;
  chars_val = XCDR (chars_val);
  if (CONSP (chars_val))
    {
      for (; CONSP (chars_val); chars_val = XCDR (chars_val))
	if (CHARACTERP (XCAR (chars_val)) && *chars_count < max_chars)
	  chars[(*chars_count)++] = XFIXNAT (XCAR (chars_val));
      *any_char = 0;
    }
  else if (VECTORP (chars_val))
    {
      for (ptrdiff_t i = 0; i < ASIZE (chars_val) && *chars_count < max_chars; i++)
	if (CHARACTERP (AREF (chars_val, i)))
	  chars[(*chars_count)++] = XFIXNAT (AREF (chars_val, i));
      *any_char = 1;
    }
  return *chars_count > 0;
}

static bool
gpuifont_family_has_required (const char *family, const uint32_t *chars,
			       size_t chars_count, int any_char)
{
  if (chars_count == 0)
    return true;
  if (any_char)
    {
      for (size_t i = 0; i < chars_count; i++)
	if (gpui_rust_font_family_has_char (family, chars[i]))
	  return true;
      return false;
    }
  for (size_t i = 0; i < chars_count; i++)
    if (!gpui_rust_font_family_has_char (family, chars[i]))
      return false;
  return true;
}

static Lisp_Object
gpuifont_list (struct frame *f, Lisp_Object font_spec)
{
  Lisp_Object family = AREF (font_spec, FONT_FAMILY_INDEX);
  int dpi = f && FRAME_DISPLAY_INFO (f) ? (int) FRAME_DISPLAY_INFO (f)->resy : 96;

  if (CONSP (assq_no_quit (QCotf, AREF (font_spec, FONT_EXTRA_INDEX))))
    return Qnil;

  const char *registry_lang = NULL;
  char lang_buf[32];
  bool has_lang = false;
  uint32_t required[64];
  size_t required_count = 0;
  int any_char = 0;

  Lisp_Object registry = AREF (font_spec, FONT_REGISTRY_INDEX);
  if (!gpuifont_registry_supported (registry, &registry_lang, required,
				    &required_count, countof (required)))
    return Qnil;

  const char *lang = registry_lang;
  if (lang)
    {
      size_t n = strnlen (lang, sizeof lang_buf - 1);
      memcpy (lang_buf, lang, n);
      lang_buf[n] = '\0';
      lang = lang_buf;
      has_lang = true;
    }
  else if (gpuifont_spec_lang (font_spec, lang_buf, sizeof lang_buf))
    {
      lang = lang_buf;
      has_lang = true;
    }

  if (required_count == 0)
    gpuifont_spec_script_chars (font_spec, required, &required_count,
				countof (required), &any_char);

  if (required_count == 0 && has_lang)
    {
      if (c_strncasecmp (lang, "zh", 2) == 0)
	required[required_count++] = 0x5B57;
      else if (c_strncasecmp (lang, "ja", 2) == 0)
	{
	  required[required_count++] = 0x304B;
	  required[required_count++] = 0x4E55;
	}
      else if (c_strncasecmp (lang, "ko", 2) == 0)
	required[required_count++] = 0xAC00;
    }

  if (SYMBOLP (family) && !NILP (family))
    {
      const char *req = SSDATA (SYMBOL_NAME (family));
      char matched[128];
      if (!gpuifont_family_exists (req, matched, sizeof matched))
	return Qnil;
      if (!gpuifont_family_has_required (matched, required, required_count,
					 any_char))
	return Qnil;
      return gpuifont_append_family_entities (Qnil, intern (matched),
					      matched, dpi);
    }

  if (has_lang || required_count > 0)
    {
      size_t buf_size = 65536;
      char *buf = xmalloc (buf_size);
      size_t n = gpui_rust_font_match_families (NULL, has_lang ? lang : "",
						 required, required_count,
						 any_char, buf, buf_size);
      char **names = xmalloc ((n ? n : 1) * sizeof *names);
      size_t parsed = 0;
      char *p = buf;
      char *end = buf + buf_size;
      while (parsed < n && p < end && *p)
	{
	  size_t len = strlen (p);
	  names[parsed++] = p;
	  p += len + 1;
	}
      Lisp_Object result = Qnil;
      for (size_t i = parsed; i > 0; i--)
	{
	  const char *name = names[i - 1];
	  result = gpuifont_append_family_entities (result, intern (name),
						    name, dpi);
	}
      xfree (names);
      xfree (buf);
      return result;
    }

  Lisp_Object result = Qnil;
  size_t count = gpui_rust_font_family_count ();
  for (size_t i = count; i > 0; i--)
    {
      char buf[128];
      if (gpui_rust_font_family_name (i - 1, buf, sizeof buf) && buf[0])
	result = gpuifont_append_family_entities (result, intern (buf),
						  buf, dpi);
    }

  result = gpuifont_append_family_entities (result, Qmonospace,
					    "monospace", dpi);
  return result;
}

static Lisp_Object
gpuifont_match (struct frame *f, Lisp_Object font_spec)
{
  int req_weight = FONT_WEIGHT_NUMERIC (font_spec);
  if (req_weight < 0)
    req_weight = 80;
  int req_slant = FONT_SLANT_NUMERIC (font_spec);
  if (req_slant < 0)
    req_slant = 100;
  int req_width = FONT_WIDTH_NUMERIC (font_spec);
  if (req_width < 0)
    req_width = 100;

  int dpi = f && FRAME_DISPLAY_INFO (f) ? (int) FRAME_DISPLAY_INFO (f)->resy : 96;
  Lisp_Object list = gpuifont_list (f, font_spec);
  Lisp_Object best = Qnil;
  int best_score = INT_MAX;

  for (Lisp_Object tail = list; CONSP (tail); tail = XCDR (tail))
    {
      Lisp_Object ent = XCAR (tail);
      int w = FONT_WEIGHT_NUMERIC (ent);
      int s = FONT_SLANT_NUMERIC (ent);
      int wd = FONT_WIDTH_NUMERIC (ent);
      int score = ((s >= 0 ? abs (s - req_slant) : 0) * 1000
		   + (w >= 0 ? abs (w - req_weight) : 0) * 10
		   + (wd >= 0 ? abs (wd - req_width) : 0));
      if (score < best_score)
	{
	  best_score = score;
	  best = ent;
	}
    }

  if (!NILP (best))
    return best;

  return gpuifont_make_entity_numeric (Qmonospace, req_weight, req_slant,
				       req_width, true, 0, dpi);
}

static Lisp_Object
gpuifont_list_family (struct frame *f)
{
  ((void) f);

  Lisp_Object list = Qnil;
  size_t count = gpui_rust_font_family_count ();
  for (size_t i = count; i > 0; i--)
    {
      char buf[128];
      if (gpui_rust_font_family_name (i - 1, buf, sizeof buf) && buf[0])
	list = Fcons (intern (buf), list);
    }
  list = Fcons (Qmonospace, list);
  return list;
}

static Lisp_Object
gpuifont_open (struct frame *f, Lisp_Object font_entity, int pixel_size)
{
  Lisp_Object family = AREF (font_entity, FONT_FAMILY_INDEX);
  const char *family_str
    = (SYMBOLP (family) && !NILP (family))
    ? SSDATA (SYMBOL_NAME (family))
    : "monospace";

  int entity_size = (FIXNUMP (AREF (font_entity, FONT_SIZE_INDEX))
		     ? XFIXNUM (AREF (font_entity, FONT_SIZE_INDEX))
		     : 0);
  if (entity_size > 0)
    pixel_size = entity_size;
  if (pixel_size <= 0)
    pixel_size = 14;

  int weight = FONT_WEIGHT_NUMERIC (font_entity);
  if (weight < 0)
    weight = 80;
  int slant = FONT_SLANT_NUMERIC (font_entity);
  if (slant < 0)
    slant = 100;

  struct gpui_font_metrics metrics;
  if (!gpui_rust_font_open (family_str, weight, slant, (float) pixel_size,
			    &metrics))
    return Qnil;

  Lisp_Object font_object
    = font_make_object (VECSIZE (struct gpuifont_info), font_entity, pixel_size);
  ASET (font_object, FONT_TYPE_INDEX, Qgpuifont);

  struct gpuifont_info *info
    = (struct gpuifont_info *) XFONT_OBJECT (font_object);
  struct font *font = &info->font;

  info->handle = metrics.font_handle;
  info->is_monospace = metrics.is_monospace;
  info->extra_codes = NULL;
  info->extra_count = 0;
  info->extra_capacity = 0;
  info->next_extra_code = 0xFFFF;
  gpuifont_init_cache (info);

  font->driver = &gpuifont_driver;
  font->encoding_charset = -1;
  font->repertory_charset = -1;
  font->pixel_size = pixel_size;
  font->ascent = metrics.ascent > 0 ? metrics.ascent : 12;
  font->descent = metrics.descent > 0 ? metrics.descent : 4;
  font->height = (metrics.height > 0
		  ? metrics.height
		  : (font->ascent + font->descent));
  font->default_ascent = font->ascent;
  font->space_width = metrics.space_width > 0 ? metrics.space_width : 8;
  font->average_width = (metrics.average_width > 0
			 ? metrics.average_width
			 : font->space_width);
  font->min_width = metrics.min_width > 0 ? metrics.min_width : font->space_width;
  font->max_width = metrics.max_width > 0 ? metrics.max_width : font->space_width;
  font->underline_thickness
    = metrics.underline_thickness > 0 ? metrics.underline_thickness : 1;
  font->underline_position
    = metrics.underline_position >= 0 ? metrics.underline_position : 1;
  font->baseline_offset = 0;
  font->vertical_centering = 0;
  font->relative_compose = 0;

  const char *resolved
    = metrics.resolved_family[0] ? metrics.resolved_family : family_str;
  ASET (font_object, FONT_FAMILY_INDEX, intern (resolved));
  ASET (font_object, FONT_SPACING_INDEX,
	make_fixnum (metrics.is_monospace
		     ? FONT_SPACING_MONO
		     : FONT_SPACING_PROPORTIONAL));

  Lisp_Object xlfd = Ffont_xlfd_name (font_object, Qnil, Qt);
  char name_buf[192];
  snprintf (name_buf, sizeof name_buf, "%s:pixelsize=%d",
	    resolved, pixel_size);
  Lisp_Object fullname = build_string (name_buf);
  font->props[FONT_NAME_INDEX] = STRINGP (xlfd) ? xlfd : fullname;
  font->props[FONT_FULLNAME_INDEX] = fullname;
  ((void) f);

  return font_object;
}

static void
gpuifont_close (struct font *font)
{
  if (!font || font->driver != &gpuifont_driver)
    return;
  struct gpuifont_info *info = (struct gpuifont_info *) font;
  if (info->handle != 0)
    {
      gpui_rust_font_close (info->handle);
      info->handle = 0;
    }
  if (info->extra_codes)
    {
      xfree (info->extra_codes);
      info->extra_codes = NULL;
    }
  info->extra_count = 0;
  info->extra_capacity = 0;
}

static int
gpuifont_has_char (Lisp_Object font, int c)
{
  if (c < 0)
    return 0;
  if (FONT_ENTITY_P (font))
    {
      Lisp_Object family = AREF (font, FONT_FAMILY_INDEX);
      if (!SYMBOLP (family) || NILP (family))
	return 0;
      return gpuifont_family_has_char_cached (SSDATA (SYMBOL_NAME (family)),
					      (uint32_t) c) ? 1 : 0;
    }
  if (!FONT_OBJECT_P (font))
    return 0;
  struct font *fobj = XFONT_OBJECT (font);
  struct gpuifont_info *info = gpuifont_get_info (fobj);
  if (!info || info->handle == 0)
    return 0;
  return gpuifont_info_has_char (info, (uint32_t) c) ? 1 : 0;
}

static unsigned int
gpuifont_encode_char (struct font *font, int c)
{
  if (c < 0)
    return FONT_INVALID_CODE;
  struct gpuifont_info *info = gpuifont_get_info (font);
  if (!info || info->handle == 0)
    return FONT_INVALID_CODE;
  uint32_t codepoint = (uint32_t) c;
  if (!gpuifont_info_has_char (info, codepoint))
    return FONT_INVALID_CODE;
  if (codepoint <= 0xFFFF)
    return (unsigned int) codepoint;
  return gpuifont_encode_extra (info, codepoint);
}

static void
gpuifont_text_extents (struct font *font, const unsigned int *code,
		       int nglyphs, struct font_metrics *metrics)
{
  if (!metrics)
    return;
  if (nglyphs <= 0 || !code)
    {
      metrics->width = 0;
      metrics->lbearing = 0;
      metrics->rbearing = 0;
      metrics->ascent = font ? font->ascent : 12;
      metrics->descent = font ? font->descent : 4;
      return;
    }

  uint32_t handle = gpuifont_get_handle (font);
  struct gpuifont_info *info = gpuifont_get_info (font);
  uint32_t single_cp = 0;
  bool single = nglyphs == 1 && code && info && info->handle != 0;
  if (single)
    {
      single_cp = gpuifont_decode_char (info, code[0]);
      if (single_cp < GPUIFONT_ASCII_MAX)
        {
          if (info->ascii_metric_state[single_cp])
            {
              *metrics = info->ascii_metrics[single_cp];
              return;
            }
        }
      else
        {
          unsigned slot = gpuifont_cache_slot (single_cp);
          struct gpuifont_metric_slot *s = &info->metric_slots[slot];
          if (s->state != 0 && s->codepoint == single_cp)
            {
              *metrics = s->metrics;
              return;
            }
        }
    }

  uint32_t stack_buf[256];
  uint32_t *cps = stack_buf;
  if (nglyphs > (int) (sizeof stack_buf / sizeof stack_buf[0]))
    cps = xmalloc ((size_t) nglyphs * sizeof *cps);

  for (int i = 0; i < nglyphs; i++)
    cps[i] = gpuifont_decode_char (info, code[i]);

  struct gpui_glyph_extents ext;
  gpui_rust_font_text_extents (handle, cps, (size_t) nglyphs, &ext);

  if (cps != stack_buf)
    xfree (cps);

  metrics->width = ext.width;
  metrics->lbearing = ext.lbearing;
  metrics->rbearing = ext.rbearing;
  metrics->ascent = ext.ascent;
  metrics->descent = ext.descent;

  if (single)
    {
      if (single_cp < GPUIFONT_ASCII_MAX)
        {
          info->ascii_metrics[single_cp] = *metrics;
          info->ascii_metric_state[single_cp] = 1;
        }
      else
        {
          unsigned slot = gpuifont_cache_slot (single_cp);
          struct gpuifont_metric_slot *s = &info->metric_slots[slot];
          s->codepoint = single_cp;
          s->state = 1;
          s->metrics = *metrics;
        }
    }
}

static int
gpuifont_draw (struct glyph_string *s, int from, int to,
	       int x, int y, bool with_background)
{
  return gpui_draw_glyphs_text (s, from, to, x, y, with_background);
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
    .has_char = gpuifont_has_char,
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
