;;; render-bench-run.el --- Entry point for render-bench.el

;; Copyright (C) 2026 Free Software Foundation, Inc.

;; This file is part of GNU Emacs.

;; GNU Emacs is free software: you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.

;; GNU Emacs is distributed in the hope that it will be useful,
;; but WITHOUT ANY WARRANTY; without even the implied warranty of
;; MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
;; GNU General Public License for more details.

;; You should have received a copy of the GNU General Public License
;; along with GNU Emacs.  If not, see <https://www.gnu.org/licenses/>.

;;; Commentary:

;; Loaded via -l by render-bench.sh.  Loading render-bench.el from a
;; separate file lets the initial frame finish its map/configure pass
;; before measurement.
;;
;; Keep this file without a lexical-binding cookie: with one, the
;; initial frame's menu/tool-bar layout differs under headless Wayland
;; in our tests (Emacs 31/32, both GPUI and PGTK).

;;; Code:

(load (expand-file-name "render-bench.el"
                        (file-name-directory
                         (or load-file-name buffer-file-name)))
      nil t)

(render-bench-main)

;;; render-bench-run.el ends here
