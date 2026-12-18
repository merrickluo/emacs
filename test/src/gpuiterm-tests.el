;;; gpuiterm-tests.el --- Tests for GPUI frontend  -*- lexical-binding: t -*-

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

;; Regression tests for the GPUI window-system frontend.  Tests skip
;; cleanly when run in batch mode (`make check') and run against the live
;; GPUI backend under `./src/emacs -Q'.

;;; Code:

(require 'ert)

(declare-function gpui-preedit-text "gpui-win" (event))
(defvar gpui-preedit-overlay)

(ert-deftest gpuiterm-tests-size-stable-on-theme-change ()
  "Initial frame keeps non-shrunk size across `load-theme' and redisplay."
  (skip-unless (eq (window-system) 'gpui))
  (sit-for 0.3)
  (let* ((f (selected-frame))
         (init-w (frame-pixel-width f))
         (init-h (frame-pixel-height f))
         (prev-themes (copy-sequence custom-enabled-themes)))
    (should (> init-w 200))
    (should (> init-h 200))
    (unwind-protect
        (progn
          (load-theme 'modus-vivendi t)
          (redisplay t)
          (sit-for 0.2)
          (should (eq (car custom-enabled-themes) 'modus-vivendi))
          (should (>= (frame-pixel-width f) init-w))
          (should (>= (frame-pixel-height f) init-h)))
      (disable-theme 'modus-vivendi)
      (dolist (th prev-themes)
        (load-theme th t)))))

(ert-deftest gpuiterm-tests-monitors-and-hidpi ()
  "Monitor attributes report GPUI geometry, mm-size, and scale factor."
  (skip-unless (eq (window-system) 'gpui))
  (sit-for 0.2)
  (let ((mons (display-monitor-attributes-list)))
    (should (consp mons))
    (should (> (display-pixel-width) 0))
    (should (> (display-pixel-height) 0))
    (let ((primary (car mons)))
      (should (equal (cdr (assq 'source primary)) "GPUI"))
      (should (consp (assq 'geometry primary)))
      (should (consp (assq 'workarea primary)))
      (should (consp (assq 'mm-size primary)))
      (should (> (cdr (assq 'scale-factor primary)) 0)))))

(ert-deftest gpuiterm-tests-images-and-transforms ()
  "GPUI reports supported image types and native rotation/scaling."
  (skip-unless (eq (window-system) 'gpui))
  (should (display-images-p))
  (should (memq 'png image-types))
  (should (memq 'svg image-types))
  (should (memq 'scale (image-transforms-p)))
  (should (memq 'rotate90 (image-transforms-p)))
  (let* ((png-file (expand-file-name "etc/images/splash.png" source-directory))
         (svg-file (expand-file-name "etc/images/splash.svg" source-directory))
         (png (create-image png-file 'png nil :scale 0.25))
         (rot (create-image png-file 'png nil :scale 0.25 :rotation 90))
         (svg (create-image svg-file 'svg nil :width 64))
         (png-sz (image-size png t))
         (rot-sz (image-size rot t))
         (svg-sz (image-size svg t)))
    (should (> (car png-sz) 0))
    (should (> (cdr png-sz) 0))
    (should (equal rot-sz (cons (cdr png-sz) (car png-sz))))
    (should (> (car svg-sz) 0))
    (should (> (cdr svg-sz) 0))))

(ert-deftest gpuiterm-tests-clipboard-selection ()
  "GPUI clipboard selection round-trips UTF-8 text and ownership predicates."
  (skip-unless (eq (window-system) 'gpui))
  (gui-set-selection 'CLIPBOARD "Hello GPUI 世界")
  (should (equal (gui-get-selection 'CLIPBOARD) "Hello GPUI 世界"))
  (should (gui-backend-selection-owner-p 'CLIPBOARD))
  (should (gui-backend-selection-exists-p 'CLIPBOARD)))

(ert-deftest gpuiterm-tests-preedit-overlay ()
  "GPUI IME preedit overlay is created and cleared cleanly."
  (skip-unless (eq (window-system) 'gpui))
  (with-temp-buffer
    (insert "abc")
    (unwind-protect
        (progn
          (gpui-preedit-text '(preedit-text (("ni" (ul . "white")))))
          (should (overlayp gpui-preedit-overlay))
          (should (equal (overlay-get gpui-preedit-overlay 'before-string) "ni"))
          (gpui-preedit-text '(preedit-text nil))
          (should-not gpui-preedit-overlay))
      (when (overlayp gpui-preedit-overlay)
        (delete-overlay gpui-preedit-overlay)
        (setq gpui-preedit-overlay nil)))))

(ert-deftest gpuiterm-tests-multi-frame-and-child-frame ()
  "GPUI supports multiple frames, child frames, and z-group/position updates."
  (skip-unless (eq (window-system) 'gpui))
  (let* ((f0 (selected-frame))
         (orig-count (length (frame-list)))
         (f2 nil)
         (cf nil))
    (unwind-protect
        (progn
          (setq f2 (make-frame '((name . "GPUI-ERT-Multi")
                                 (width . 50) (height . 15))))
          (setq cf (make-frame `((parent-frame . ,f0)
                                 (name . "GPUI-ERT-Child")
                                 (left . 40) (top . 30)
                                 (width . 30) (height . 8)
                                 (undecorated . t)
                                 (child-frame-border-width . 2)
                                 (z-group . above))))
          (sit-for 0.2)
          (should (frame-live-p f2))
          (should (frame-live-p cf))
          (should (eq (frame-parent cf) f0))
          (should (frame-parameter cf 'undecorated))
          (should (eq (frame-parameter cf 'z-group) 'above))
          (should (equal (frame-parameter cf 'child-frame-border-width) 2))
          (set-frame-parameter cf 'z-group 'above-suspended)
          (set-frame-parameter cf 'left 60)
          (set-frame-parameter cf 'top 50)
          (should (eq (frame-parameter cf 'z-group) 'above-suspended))
          (should (equal (frame-parameter cf 'left) 60))
          (should (equal (frame-parameter cf 'top) 50))
          (iconify-frame f2)
          (sit-for 0.1)
          (make-frame-visible f2)
          (sit-for 0.1))
      (when (frame-live-p cf) (delete-frame cf t))
      (when (frame-live-p f2) (delete-frame f2 t)))
    (should (= (length (frame-list)) orig-count))))

(ert-deftest gpuiterm-tests-toolkit-theme ()
  "GPUI sets `toolkit-theme' to either `light' or `dark'."
  (skip-unless (eq (window-system) 'gpui))
  (should (memq toolkit-theme '(light dark))))

(ert-deftest gpuiterm-tests-drag-n-drop-binding ()
  "GPUI binds `[drag-n-drop]' on `special-event-map'."
  (skip-unless (eq (window-system) 'gpui))
  (should (eq (lookup-key special-event-map [drag-n-drop])
              #'gpui-drag-n-drop)))

(ert-deftest gpuiterm-tests-tooltips ()
  "GPUI `x-show-tip' displays tooltip child frame and `x-hide-tip' hides it."
  (skip-unless (eq (window-system) 'gpui))
  (unwind-protect
      (progn
        (x-show-tip "GPUI tip test" (selected-frame) nil 5 10 10)
        (should (eq (x-hide-tip) t))
        (should-not (x-hide-tip)))
    (x-hide-tip)))

(ert-deftest gpuiterm-tests-scroll-bars ()
  "GPUI vertical and horizontal scroll bars enable and update cleanly."
  (skip-unless (eq (window-system) 'gpui))
  (should x-toolkit-scroll-bars)
  (let ((orig-v scroll-bar-mode)
        (orig-h horizontal-scroll-bar-mode))
    (unwind-protect
        (with-temp-buffer
          (switch-to-buffer (current-buffer))
          (dotimes (_ 80)
            (insert (make-string 160 ?a) "\n"))
          (setq truncate-lines t)
          (scroll-bar-mode 1)
          (horizontal-scroll-bar-mode 1)
          (redisplay t)
          (sit-for 0.1)
          (should (memq (frame-parameter (selected-frame) 'vertical-scroll-bars)
                        '(left right t)))
          (should (frame-parameter (selected-frame) 'horizontal-scroll-bars))
          (should (window-scroll-bars)))
      (horizontal-scroll-bar-mode (if orig-h 1 -1))
      (scroll-bar-mode (if orig-v 1 -1)))))

(ert-deftest gpuiterm-tests-menu-bar-and-hooks ()
  "GPUI menu-bar/tab-bar/tool-bar toggles and menu/dialog functions work."
  (skip-unless (eq (window-system) 'gpui))
  (should (fboundp 'x-popup-menu))
  (should (fboundp 'x-popup-dialog))
  (should (fboundp 'menu-or-popup-active-p))
  (should-not (menu-or-popup-active-p))
  (let ((orig-menu menu-bar-mode)
        (orig-tab tab-bar-mode)
        (orig-tool tool-bar-mode))
    (unwind-protect
        (progn
          (menu-bar-mode 1)
          (tab-bar-mode 1)
          (tool-bar-mode 1)
          (redisplay t)
          (should menu-bar-mode)
          (should tab-bar-mode)
          (should tool-bar-mode)
          (should (> (frame-parameter nil 'menu-bar-lines) 0))
          (if (eq system-type 'darwin)
              (progn
                (should (alist-get 'menu-bar-external (frame-geometry)))
                (should (equal (alist-get 'menu-bar-size (frame-geometry)) '(0 . 0))))
            (should (> (cdr (alist-get 'menu-bar-size (frame-geometry))) 0)))
          (menu-bar-mode -1)
          (redisplay t)
          (should-not menu-bar-mode)
          (should (= (frame-parameter nil 'menu-bar-lines) 0))
          (should-not (alist-get 'menu-bar-external (frame-geometry)))
          (should (equal (alist-get 'menu-bar-size (frame-geometry)) '(0 . 0))))
      (tool-bar-mode (if orig-tool 1 -1))
      (tab-bar-mode (if orig-tab 1 -1))
      (menu-bar-mode (if orig-menu 1 -1)))))

(ert-deftest gpuiterm-tests-frame-stats ()
  "GPUI frame-pacing and cache statistics are exposed as an alist."
  (skip-unless (eq (window-system) 'gpui))
  (should (fboundp 'gpui-frame-stats))
  (redisplay t)
  (let ((stats (gpui-frame-stats)))
    (should (listp stats))
    (should (> (alist-get 'frames-painted stats) 0))
    (dolist (key '(frames-painted last-paint-us avg-paint-us
                   last-op-count fill-batches-merged
                   glyph-cache-hits glyph-cache-misses
                   glyph-cache-entries))
      (let ((val (alist-get key stats)))
        (should (integerp val))
        (should (>= val 0))))))

(ert-deftest gpuiterm-tests-frame-geometry-and-edges ()
  "Frame geometry, edges, z-order, restack, and selections work on GPUI."
  (skip-unless (eq (window-system) 'gpui))
  (let* ((f1 (selected-frame))
         (geom (frame-geometry f1)))
    (should (assq 'outer-position geom))
    (should (assq 'outer-size geom))
    (should (assq 'internal-border-width geom))
    (dolist (kind '(nil outer-edges native-edges inner-edges))
      (let ((edges (frame-edges f1 kind)))
        (should (listp edges))
        (should (= (length edges) 4))
        (dolist (n edges)
          (should (integerp n)))
        (should (> (nth 2 edges) (nth 0 edges)))
        (should (> (nth 3 edges) (nth 1 edges)))))
    (let ((pos (mouse-absolute-pixel-position)))
      (should (consp pos))
      (should (integerp (car pos)))
      (should (integerp (cdr pos))))
    (should (display-selections-p))
    (should (listp (frame-list-z-order)))
    (let ((f2 (make-frame `((parent-frame . ,f1)
                            (undecorated . t)
                            (width . 20)
                            (height . 4)
                            (left . 10)
                            (top . 10)))))
      (unwind-protect
          (progn
            (redisplay t)
            (should (frame-restack f2 f1 t)))
        (when (frame-live-p f2)
          (delete-frame f2))))))

(ert-deftest gpuiterm-tests-font-metrics-and-text-rendering ()
  "Font info pixel sizes match logical cell metrics and antialiasing toggles."
  (skip-unless (eq (window-system) 'gpui))
  (redisplay t)
  (let ((info (font-info (face-font 'default))))
    (should info)
    (should (= (window-font-width) (frame-char-width)))
    (should (= (aref info 11) (frame-char-width)))
    (should (>= (window-max-chars-per-line) (- (window-body-width) 4)))
    (with-temp-buffer
      (insert "abc")
      (set-window-buffer (selected-window) (current-buffer))
      (redisplay t)
      (let ((fobj (font-at 1)))
        (should fobj)
        (should (= (aref info 2) (font-get fobj :size))))))
  (should (eq (gpui-set-text-rendering-mode 'grayscale) 'grayscale)))

(ert-deftest gpuiterm-tests-bold-and-italic-fonts ()
  "Bold and italic faces resolve distinct font weights/slants instead of overstrike."
  (skip-unless (eq (window-system) 'gpui))
  (redisplay t)
  (let* ((def-font (with-temp-buffer
                     (insert "a")
                     (set-window-buffer (selected-window) (current-buffer))
                     (redisplay t)
                     (font-at 1)))
         (fam (and def-font (symbol-name (font-get def-font :family))))
         (bold-candidates (and fam (list-fonts (font-spec :family fam :weight 'bold))))
         (italic-candidates (and fam (or (list-fonts (font-spec :family fam :slant 'italic))
                                         (list-fonts (font-spec :family fam :slant 'oblique))))))
    (should fam)
    (should bold-candidates)
    (with-temp-buffer
      (insert (propertize "b" 'face 'bold)
              (propertize "i" 'face 'italic))
      (set-window-buffer (selected-window) (current-buffer))
      (redisplay t)
      (let ((bold-weight (font-get (font-at 1) :weight)))
        (should (memq bold-weight '(bold semi-bold extra-bold ultra-bold heavy black))))
      (when italic-candidates
        (let ((it-slant (font-get (font-at 2) :slant)))
          (should (memq it-slant '(italic oblique))))))))

(ert-deftest gpuiterm-tests-cjk-fallback-fonts ()
  "CJK text resolves through OS font fallback instead of showing tofu boxes."
  (skip-unless (eq (window-system) 'gpui))
  (redisplay t)
  (let* ((registry-fonts (list-fonts (font-spec :registry "gb2312.1980-0")))
         (lang-fonts (list-fonts (font-spec :registry "iso10646-1" :lang 'zh)))
         (preferred-installed
          (catch 'found
            (dolist (entity registry-fonts)
              (let ((family (symbol-name (font-get entity :family))))
                (when (string-match-p "Noto Sans CJK\\|PingFang\\|Source Han"
                                      family)
                  (throw 'found t))))
            nil)))
    (should registry-fonts)
    (should lang-fonts)
    (with-temp-buffer
      (insert "abc移居香港")
      (set-window-buffer (selected-window) (current-buffer))
      (redisplay t)
      (let* ((latin (font-at 1))
             (cjk (font-at 4))
             (family (and cjk (symbol-name (font-get cjk :family)))))
        (should latin)
        (should cjk)
        (should-not (eq latin cjk))
        (should family)
        (when preferred-installed
          (should-not (string-equal (downcase family) "unifont")))))))

(ert-deftest gpuiterm-tests-non-bmp-glyph-codes ()
  "Supplementary characters get 16-bit font codes and real metrics."
  (skip-unless (eq (window-system) 'gpui))
  ;; Each case is (FAMILY-CANDIDATES . CHAR).
  (let ((cases '((("Noto Color Emoji" "Noto Emoji") . "😀")
                 (("Symbols Nerd Font Mono" "Symbols Nerd Font")
                  . "\U000F0001")
                 (("Symbols Nerd Font Mono" "Symbols Nerd Font")
                  . "\uF015")))
        (checked 0))
    (dolist (case cases)
      (let ((entity
             (catch 'found
               (dolist (family (car case))
                 (when-let ((font (find-font (font-spec :family family))))
                   (throw 'found font))))))
        (when entity
          (let* ((font (open-font entity))
                 (ch (aref (cdr case) 0))
                 (glyphs (font-get-glyphs font 0 1 (cdr case)))
                 (glyph (and glyphs (> (length glyphs) 0) (aref glyphs 0))))
            (should glyph)
            (let ((code (aref glyph 3))
                  (width (aref glyph 4)))
              (should (integerp code))
              (should (<= 0 code #xFFFF))
              (should (> code 0))
              (when (<= ch #xFFFF)
                (should (= code ch)))
              (should (> width 0)))
            (setq checked (1+ checked))))))
    (should (> checked 0))))

;;; gpuiterm-tests.el ends here
