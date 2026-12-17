;;; render-bench.el --- Render benchmarks for Emacs GUI frontends -*- lexical-binding: t -*-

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

;; GUI redisplay benchmark harness used by render-bench.sh.  It runs in
;; a live graphical Emacs process (started by render-bench-run.el) and
;; writes one JSON result per scenario.  Scenarios cover synthetic
;; terminal-like buffers, layout changes, large-buffer opening, mixed
;; Unicode/fallback-font rows, and, when a ghostel package directory is
;; supplied, real ghostel buffers driven through the native module.

;;; Code:

(require 'json)

(defun render-bench-env (name default)
  (or (getenv name) default))

(defun render-bench-env-int (name default)
  (let ((v (getenv name)))
    (if (and v (string-match-p "\\`[0-9]+\\'" v))
        (string-to-number v)
      default)))

(defvar render-bench-log-file (render-bench-env "RENDER_BENCH_LOG" nil))
(defvar render-bench-initial-meta nil)

(defun render-bench-log (fmt &rest args)
  (when render-bench-log-file
    (with-temp-buffer
      (insert (apply #'format fmt args) "\n")
      (append-to-file (point-min) (point-max) render-bench-log-file))))

(defun render-bench-gpui-p ()
  (eq (window-system) 'gpui))

(defun render-bench-gpui-stats ()
  (when (and (render-bench-gpui-p) (fboundp 'gpui-frame-stats))
    (gpui-frame-stats)))

(defun render-bench-frames-painted ()
  (let ((st (render-bench-gpui-stats)))
    (or (alist-get 'frames-painted st) 0)))

(defun render-bench-wait-gpui-paint (prev-frames &optional timeout)
  "Wait until frames-painted exceeds PREV-FRAMES.  Return (stats . painted)."
  (let ((deadline (+ (float-time) (or timeout 0.5))))
    (while (and (< (float-time) deadline)
                (<= (render-bench-frames-painted) prev-frames))
      (accept-process-output nil 0.0002))
    (let ((st (render-bench-gpui-stats)))
      (cons st (> (or (alist-get 'frames-painted st) 0) prev-frames)))))

(defun render-bench-cpu-ticks ()
  "Return process user+system CPU ticks, or nil when unavailable (e.g. macOS)."
  (when (file-exists-p "/proc/self/stat")
    (condition-case nil
        (with-temp-buffer
          (insert-file-contents "/proc/self/stat")
          (let* ((s (buffer-string))
                 (rest (progn (string-match ")" s) (substring s (match-end 0))))
                 (f (split-string rest " " t)))
            (+ (string-to-number (nth 11 f))
               (string-to-number (nth 12 f)))))
      (error nil))))

(defun render-bench-us (seconds)
  (round (* seconds 1000000.0)))

;;; Faces and synthetic terminal rows

(defface render-bench-dim
  '((t :foreground "#7f8c8d"))
  "Benchmark dim face.")
(defface render-bench-red
  '((t :foreground "#c0392b"))
  "Benchmark red face.")
(defface render-bench-green
  '((t :foreground "#1e8449"))
  "Benchmark green face.")
(defface render-bench-yellow
  '((t :foreground "#9a7d0a"))
  "Benchmark yellow face.")
(defface render-bench-blue
  '((t :foreground "#2471a3"))
  "Benchmark blue face.")
(defface render-bench-magenta
  '((t :foreground "#7d3c98"))
  "Benchmark magenta face.")
(defface render-bench-cyan
  '((t :foreground "#117a65"))
  "Benchmark cyan face.")
(defface render-bench-fg
  '((t :foreground "#1c2833"))
  "Benchmark default foreground face.")
(defface render-bench-bold
  '((t :weight bold))
  "Benchmark bold face.")
(defface render-bench-italic
  '((t :slant italic))
  "Benchmark italic face.")
(defface render-bench-error-bg
  '((t :background "#f5b7b1" :foreground "#641e16"))
  "Benchmark error background face.")

(defconst render-bench-row-width 110)

(defun render-bench-level (i)
  (let ((lvl (% i 5)))
    (cond
     ((= lvl 0) (cons "DEBUG" 'render-bench-dim))
     ((= lvl 1) (cons "INFO " 'render-bench-green))
     ((= lvl 2) (cons "WARN " '(render-bench-yellow render-bench-bold)))
     ((= lvl 3) (cons "ERROR" '(render-bench-red render-bench-bold)))
     (t         (cons "TRACE" 'render-bench-cyan)))))

(defun render-bench-pad (s)
  (if (< (length s) render-bench-row-width)
      (concat s (make-string (- render-bench-row-width (length s)) ?\s))
    s))

(defun render-bench-row (i)
  (let* ((lv (render-bench-level i))
         (lvl (car lv))
         (lvl-face (cdr lv))
         (msg-face (cond
                    ((zerop (% i 13)) 'render-bench-error-bg)
                    ((zerop (% i 11)) '(render-bench-fg render-bench-italic))
                    ((zerop (% i 7)) '(render-bench-fg render-bench-bold))
                    (t 'render-bench-fg)))
         (s (concat
             (propertize (format "%7d " (% i 1000000)) 'face 'render-bench-dim)
             (propertize (format "%s " lvl) 'face lvl-face)
             (propertize (format "%-14s"
                                 (concat "module." (number-to-string (% i 37))))
                         'face 'render-bench-cyan)
             " "
             (propertize "GET " 'face 'render-bench-blue)
             (propertize (format "/api/v1/items/%06d " (% (* i 7919) 1000000))
                         'face 'render-bench-fg)
             (propertize (format "status=%d latency=%dms "
                                 (+ 200 (% i 5)) (% (* i 13) 900))
                         'face msg-face)
             (propertize (format "user=u%d request-id=%08x"
                                 (% i 97) (logand i #xffffffff))
                         'face 'render-bench-magenta))))
    (render-bench-pad s)))

(defun render-bench-row-unicode (i mode)
  (let* ((lv (render-bench-level i))
         (lvl (car lv))
         (lvl-face (cdr lv))
         (extra (pcase mode
                  ("mixed" "│ 状态: 正常 → 终端渲染性能测试 │ 🚀 ✅ ❌   ~/proj/emacs  main ")
                  ("cjk" "│ 状态: 正常 → 终端渲染性能测试请求处理完成 │ ")
                  ("emoji" "🚀 ✅ ❌ 🔥 ⚡ 🎉 ")
                  ("nerd" "┌──────────────┐   ~/proj/emacs  main ")
                  (_ "│ 状态: 正常 → 终端渲染性能测试 │ ")))
         (msg-face (cond
                    ((zerop (% i 13)) 'render-bench-error-bg)
                    ((zerop (% i 11)) '(render-bench-fg render-bench-italic))
                    ((zerop (% i 7)) '(render-bench-fg render-bench-bold))
                    (t 'render-bench-fg)))
         (s (concat
             (propertize (format "%7d " (% i 1000000)) 'face 'render-bench-dim)
             (propertize (format "%s " lvl) 'face lvl-face)
             (propertize extra 'face 'render-bench-fg)
             (propertize (format "request=%08x status=%d latency=%dms path=/api/v1/items/%06d "
                                 i (+ 200 (% i 5)) (% (* i 13) 900)
                                 (% (* i 7919) 1000000))
                         'face msg-face))))
    (render-bench-pad s)))

;;; Buffer and loop helpers

(defun render-bench-setup-buffer (buf)
  (with-current-buffer buf
    (setq-local truncate-lines t)
    (setq-local line-spacing 2)
    (setq-local scroll-conservatively 101)
    (setq-local auto-hscroll-mode nil)
    (setq-local hscroll-margin 0)
    (setq-local scroll-margin 0)
    (setq-local nobreak-char-display nil)
    (setq-local default-text-properties nil)
    (setq-local word-wrap nil)
    (setq-local face-remapping-alist nil)
    (setq-local cursor-type 'box)
    (setq-local cursor-in-non-selected-windows nil)
    (setq-local buffer-read-only nil)
    (buffer-disable-undo)
    (setq buffer-undo-list t)
    (when (fboundp 'font-lock-mode) (font-lock-mode -1))
    (setq buffer-read-only t)))

(defun render-bench-create-buffer (name n &optional start)
  (let ((buf (generate-new-buffer name))
        (start (or start 0)))
    (with-current-buffer buf
      (setq buffer-undo-list t)
      (setq inhibit-read-only t)
      (dotimes (i n)
        (insert (render-bench-row (+ start i)) "\n")))
    (render-bench-setup-buffer buf)
    buf))

(defun render-bench-settle (&optional seconds)
  (sit-for (or seconds 0.25)))

(defun render-bench-run-loop (label iterations step-fn &optional labels-fn)
  (garbage-collect)
  (render-bench-settle 0.2)
  (let* ((gpui (render-bench-gpui-p))
         (stats-before (render-bench-gpui-stats))
         (cpu0 (render-bench-cpu-ticks))
         (samples nil)
         (loop-start (float-time)))
    (dotimes (i iterations)
      (let* ((mut0 (float-time))
             (_ (funcall step-fn i))
             (mut1 (float-time))
             (rp0 (float-time))
             (prev-frames (if gpui (render-bench-frames-painted) 0))
             (sample nil))
        (redisplay t)
        (let* ((rp1 (float-time))
               (st-after (if gpui
                             (render-bench-wait-gpui-paint prev-frames 0.75)
                           nil))
               (end (float-time)))
          (if gpui
              (let* ((st (car st-after))
                     (painted (cdr st-after))
                     (latency (if painted (- end rp0) nil)))
                (setq sample
                      (list (cons 'index i)
                            (cons 'label (if labels-fn (funcall labels-fn i) label))
                            (cons 'mut_us (render-bench-us (- mut1 mut0)))
                            (cons 'redisplay_us (render-bench-us (- rp1 rp0)))
                            (cons 'paint_latency_us
                                  (and latency (render-bench-us latency)))
                            (cons 'paint_us (alist-get 'last-paint-us st))
                            (cons 'op_count (alist-get 'last-op-count st))
                            (cons 'glyph_cache_hits
                                  (alist-get 'glyph-cache-hits st))
                            (cons 'glyph_cache_misses
                                  (alist-get 'glyph-cache-misses st))
                            (cons 'glyph_cache_entries
                                  (alist-get 'glyph-cache-entries st))
                            (cons 'fill_batches_merged
                                  (alist-get 'fill-batches-merged st))
                            (cons 'painted painted))))
            (progn
              (accept-process-output nil 0.004)
              (setq sample
                    (list (cons 'index i)
                          (cons 'label (if labels-fn (funcall labels-fn i) label))
                          (cons 'mut_us (render-bench-us (- mut1 mut0)))
                          (cons 'redisplay_us (render-bench-us (- rp1 rp0)))
                          (cons 'paint_latency_us nil)
                          (cons 'paint_us nil)
                          (cons 'op_count nil)
                          (cons 'glyph_cache_hits nil)
                          (cons 'glyph_cache_misses nil)
                          (cons 'glyph_cache_entries nil)
                          (cons 'fill_batches_merged nil)
                          (cons 'painted nil)))))
        (push sample samples))))
    (render-bench-settle 0.25)
    (let* ((cpu1 (render-bench-cpu-ticks))
           (stats-after (render-bench-gpui-stats))
           (loop-end (float-time)))
      (list (cons 'label label)
            (cons 'iterations iterations)
            (cons 'samples (vconcat (nreverse samples)))
            (cons 'cpu_ticks_delta
                  (and cpu0 cpu1 (- cpu1 cpu0)))
            (cons 'loop_wall_us (render-bench-us (- loop-end loop-start)))
            (cons 'stats_before stats-before)
            (cons 'stats_after stats-after)))))

(defun render-bench-run-fullscreen-updates (label row-fn iterations)
  (let* ((buf (generate-new-buffer "*render-bench-stream*")))
    (with-current-buffer buf
      (setq buffer-undo-list t)
      (setq inhibit-read-only t)
      (dotimes (i 48)
        (insert (funcall row-fn i) "\n")))
    (render-bench-setup-buffer buf)
    (switch-to-buffer buf)
    (goto-char (point-min))
    (set-window-start nil (point-min) t)
    (redisplay t)
    (render-bench-settle 0.2)
    (let* ((nrows (max 10 (floor (window-screen-lines)))))
      (with-current-buffer buf
        (let ((inhibit-read-only t) (buffer-undo-list t))
          (erase-buffer)
          (dotimes (i nrows)
            (insert (funcall row-fn i) "\n"))
          (goto-char (point-min))
          (set-window-start nil (point-min) t)))
      (redisplay t)
      (render-bench-settle 0.2)
      (render-bench-log "%s nrows=%s" label nrows)
      (render-bench-run-loop
       label iterations
       (lambda (i)
         (let ((base (* (1+ i) 100)))
           (with-current-buffer buf
             (let ((inhibit-read-only t) (buffer-undo-list t))
               (erase-buffer)
               (dotimes (r nrows)
                 (insert (funcall row-fn (+ base r)) "\n"))
               (goto-char (point-min))
               (set-window-start nil (point-min) t)))))))))

;;; Scenarios

(defun render-bench-scenario-scroll-big ()
  (let* ((n (render-bench-env-int "RENDER_BENCH_LINES" 50000))
         (iters (render-bench-env-int "RENDER_BENCH_ITERS" 30))
         (buf (render-bench-create-buffer "*render-bench-big*" n 0))
         (start-line 1000)
         (pos (save-excursion
                (goto-char (point-min))
                (forward-line start-line)
                (point))))
    (switch-to-buffer buf)
    (goto-char pos)
    (set-window-start nil pos t)
    (redisplay t)
    (render-bench-settle 0.2)
    (let* ((screen-lines (max 1 (floor (window-screen-lines))))
           (step (max 1 (1- screen-lines))))
      (render-bench-log "scroll-big screen-lines=%s step=%s" screen-lines step)
      (render-bench-run-loop
       "scroll-big" iters
       (lambda (_i)
         (let* ((ws (window-start))
                (new-start (save-excursion
                             (goto-char ws)
                             (forward-line step)
                             (point))))
           (goto-char new-start)
           (set-window-start nil new-start t)))))))

(defun render-bench-scenario-stream-full ()
  (render-bench-run-fullscreen-updates
   "stream-full" #'render-bench-row
   (render-bench-env-int "RENDER_BENCH_ITERS" 30)))

(defun render-bench-scenario-stream-scroll ()
  (let* ((iters (render-bench-env-int "RENDER_BENCH_ITERS" 40))
         (buf (render-bench-create-buffer "*render-bench-scroll*" 2000 0)))
    (switch-to-buffer buf)
    (goto-char (point-max))
    (redisplay t)
    (render-bench-settle 0.2)
    (render-bench-run-loop
     "stream-scroll" iters
     (lambda (i)
       (with-current-buffer buf
         (let ((inhibit-read-only t) (buffer-undo-list t))
           (goto-char (point-max))
           (insert (render-bench-row (+ 100000 i)) "\n")
           (goto-char (point-max))))))))

(defun render-bench-scenario-layout-split ()
  (let* ((iters (render-bench-env-int "RENDER_BENCH_ITERS" 30))
         (buf (render-bench-create-buffer "*render-bench-layout*" 3000 0))
         (pos (save-excursion
                (goto-char (point-min))
                (forward-line 1000)
                (point))))
    (switch-to-buffer buf)
    (goto-char pos)
    (set-window-start nil pos t)
    (redisplay t)
    (render-bench-settle 0.2)
    (render-bench-run-loop
     "layout-split" iters
     (lambda (i)
       (if (zerop (% i 2))
           (split-window-right)
         (delete-other-windows)))
     (lambda (i) (if (zerop (% i 2)) "split" "unsplit")))))

(defun render-bench-scenario-layout-resize ()
  (let* ((iters (render-bench-env-int "RENDER_BENCH_ITERS" 30))
         (buf (render-bench-create-buffer "*render-bench-layout-resize*" 3000 0))
         (pos (save-excursion
                (goto-char (point-min))
                (forward-line 1000)
                (point))))
    (switch-to-buffer buf)
    (goto-char pos)
    (set-window-start nil pos t)
    (redisplay t)
    (split-window-right)
    (redisplay t)
    (render-bench-settle 0.2)
    (render-bench-run-loop
     "layout-resize" iters
     (lambda (i)
       (if (zerop (% i 2))
           (enlarge-window-horizontally 10)
         (shrink-window-horizontally 10)))
     (lambda (i) (if (zerop (% i 2)) "enlarge" "shrink")))))

(defun render-bench-scenario-layout-sidebar ()
  (let* ((iters (render-bench-env-int "RENDER_BENCH_ITERS" 30))
         (buf (render-bench-create-buffer "*render-bench-main*" 3000 0))
         (side (render-bench-create-buffer "*render-bench-side*" 200 5000))
         (pos (save-excursion
                (goto-char (point-min))
                (forward-line 1000)
                (point)))
         (side-open nil))
    (switch-to-buffer buf)
    (goto-char pos)
    (set-window-start nil pos t)
    (redisplay t)
    (render-bench-settle 0.2)
    (render-bench-run-loop
     "layout-sidebar" iters
     (lambda (i)
       (if (zerop (% i 2))
           (progn
             (setq side-open (split-window-right 30))
             (set-window-buffer side-open side)
             (set-window-start side-open (point-min)))
         (when (window-live-p side-open)
           (delete-window side-open))
         (setq side-open nil)))
     (lambda (i) (if (zerop (% i 2)) "open" "close")))))

(defun render-bench-scenario-load-big ()
  (let* ((n (render-bench-env-int "RENDER_BENCH_LINES" 100000))
         (creation0 (float-time))
         (buf (render-bench-create-buffer "*render-bench-load-big*" n 0))
         (creation-us (render-bench-us (- (float-time) creation0)))
         (samples nil)
         (stats0 nil)
         (cpu0 nil))
    (switch-to-buffer "*scratch*")
    (redisplay t)
    (render-bench-settle 0.3)
    (setq stats0 (render-bench-gpui-stats)
          cpu0 (render-bench-cpu-ticks))
    (let* ((gpui (render-bench-gpui-p))
           (t0 (float-time))
           (_prev (if gpui (render-bench-frames-painted) 0))
           (sw0 (float-time))
           (_ (switch-to-buffer buf))
           (sw1 (float-time))
           (rd0 (float-time))
           (_ (redisplay t))
           (rd1 (float-time))
           (st (if gpui (render-bench-wait-gpui-paint _prev 0.75) nil))
           (end (float-time)))
      (push (list (cons 'label "open-end")
                  (cons 'switch_us (render-bench-us (- sw1 sw0)))
                  (cons 'redisplay_us (render-bench-us (- rd1 rd0)))
                  (cons 'total_us (render-bench-us (- end t0)))
                  (cons 'paint_latency_us
                        (and gpui (render-bench-us (- end t0))))
                  (cons 'paint_us (and gpui (alist-get 'last-paint-us (car st))))
                  (cons 'op_count (and gpui (alist-get 'last-op-count (car st))))
                  (cons 'painted (and gpui (cdr st))))
            samples))
    (switch-to-buffer "*scratch*")
    (redisplay t)
    (render-bench-settle 0.3)
    (with-current-buffer buf (goto-char (point-min)))
    (let* ((gpui (render-bench-gpui-p))
           (t0 (float-time))
           (_prev (if gpui (render-bench-frames-painted) 0))
           (sw0 (float-time))
           (_ (switch-to-buffer buf))
           (sw1 (float-time))
           (rd0 (float-time))
           (_ (redisplay t))
           (rd1 (float-time))
           (st (if gpui (render-bench-wait-gpui-paint _prev 0.75) nil))
           (end (float-time)))
      (push (list (cons 'label "open-start")
                  (cons 'switch_us (render-bench-us (- sw1 sw0)))
                  (cons 'redisplay_us (render-bench-us (- rd1 rd0)))
                  (cons 'total_us (render-bench-us (- end t0)))
                  (cons 'paint_latency_us
                        (and gpui (render-bench-us (- end t0))))
                  (cons 'paint_us (and gpui (alist-get 'last-paint-us (car st))))
                  (cons 'op_count (and gpui (alist-get 'last-op-count (car st))))
                  (cons 'painted (and gpui (cdr st))))
            samples))
    (switch-to-buffer "*scratch*")
    (redisplay t)
    (render-bench-settle 0.3)
    (with-current-buffer buf (goto-char (point-max)))
    (let* ((gpui (render-bench-gpui-p))
           (t0 (float-time))
           (_prev (if gpui (render-bench-frames-painted) 0))
           (sw0 (float-time))
           (_ (switch-to-buffer buf))
           (sw1 (float-time))
           (rd0 (float-time))
           (_ (redisplay t))
           (rd1 (float-time))
           (st (if gpui (render-bench-wait-gpui-paint _prev 0.75) nil))
           (end (float-time))
           (cpu1 (render-bench-cpu-ticks))
           (stats1 (render-bench-gpui-stats)))
      (push (list (cons 'label "open-end-2")
                  (cons 'switch_us (render-bench-us (- sw1 sw0)))
                  (cons 'redisplay_us (render-bench-us (- rd1 rd0)))
                  (cons 'total_us (render-bench-us (- end t0)))
                  (cons 'paint_latency_us
                        (and gpui (render-bench-us (- end t0))))
                  (cons 'paint_us (and gpui (alist-get 'last-paint-us (car st))))
                  (cons 'op_count (and gpui (alist-get 'last-op-count (car st))))
                  (cons 'painted (and gpui (cdr st))))
            samples)
      (list (cons 'label "load-big")
            (cons 'iterations (length samples))
            (cons 'buffer_lines n)
            (cons 'creation_us creation-us)
            (cons 'samples (vconcat (nreverse samples)))
            (cons 'cpu_ticks_delta
                  (and cpu0 cpu1 (- cpu1 cpu0)))
            (cons 'stats_before stats0)
            (cons 'stats_after stats1)))))

;;; Unicode/fallback-font scenarios

(defun render-bench-scenario-unicode-mode (mode)
  (let ((label (format "unicode-%s" mode)))
    (render-bench-run-fullscreen-updates
     label
     (lambda (i) (render-bench-row-unicode i mode))
     (render-bench-env-int "RENDER_BENCH_ITERS" 12))))

(defun render-bench-scenario-unicode-mixed ()
  (render-bench-scenario-unicode-mode "mixed"))
(defun render-bench-scenario-unicode-cjk ()
  (render-bench-scenario-unicode-mode "cjk"))
(defun render-bench-scenario-unicode-emoji ()
  (render-bench-scenario-unicode-mode "emoji"))
(defun render-bench-scenario-unicode-nerd ()
  (render-bench-scenario-unicode-mode "nerd"))

;;; Real ghostel scenarios

(defun render-bench-ghostel-load-setup ()
  (let ((dir (render-bench-env "RENDER_BENCH_GHOSTEL_DIR" nil)))
    (unless dir
      (error "RENDER_BENCH_GHOSTEL_DIR is not set"))
    (add-to-list 'load-path dir)
    (module-load (expand-file-name "ghostel-module.so" dir))
    (require 'ghostel)
    (setq ghostel-line-spacing 2
          ghostel-enable-file-detection nil
          ghostel-timer-delay 0.016
          ghostel-max-scrollback (* 5 1024 1024))
    (when (boundp 'ghostel--pixel-anchor-supported-p)
      (setq ghostel--pixel-anchor-supported-p nil))))

(defun render-bench-ghostel-chunk (n start)
  (with-temp-buffer
    (dotimes (i n)
      (let ((idx (+ start i)))
        (insert
         (format "\e[38;5;%dm%06d \e[1mINFO\e[0m \e[36mmodule.%d\e[0m request=%08x \e[33mstatus=%d\e[0m latency=%dms user=u%d \e[32mpath=/api/v1/items/%06d\e[0m\e[0m\r\n"
                 (+ 16 (% idx 200)) idx (% idx 37) idx
                 (+ 200 (% idx 5)) (% (* idx 13) 900) (% idx 97)
                 (% (* idx 7919) 1000000)))))
    (string-to-unibyte (buffer-string))))

(defun render-bench-ghostel-populate (name nlines cols rows)
  (let ((buf (ghostel-make-terminal name :size (cons cols rows))))
    (switch-to-buffer buf)
    (redisplay t)
    (render-bench-settle 0.2)
    (let ((t0 (float-time)))
      (when (> nlines 0)
        (ghostel-write-output (render-bench-ghostel-chunk nlines 0))
        (ghostel--redraw-now buf t)
        (redisplay t)
        (render-bench-settle 0.05))
      (list buf (render-bench-us (- (float-time) t0))))))

(defun render-bench-scenario-ghostel-scroll ()
  (render-bench-ghostel-load-setup)
  (let* ((iters (render-bench-env-int "RENDER_BENCH_ITERS" 30))
         (nlines (render-bench-env-int "RENDER_BENCH_LINES" 3000))
         (res (render-bench-ghostel-populate "*render-bench-ghostel-scroll*"
                                             nlines 130 45))
         (buf (car res))
         (populate-us (cadr res)))
    (goto-char (point-min))
    (forward-line 300)
    (let ((pos (point)))
      (set-window-start nil pos t)
      (goto-char pos)
      (redisplay t)
      (render-bench-settle 0.2))
    (let* ((screen-lines (max 1 (floor (window-screen-lines))))
           (step (max 1 (1- screen-lines))))
      (render-bench-log "ghostel-scroll lines=%s screen=%s step=%s"
                        nlines screen-lines step)
      (let ((out (render-bench-run-loop
                  "ghostel-scroll" iters
                  (lambda (_i)
                    (let* ((ws (window-start))
                           (new-start (save-excursion
                                        (goto-char ws)
                                        (forward-line step)
                                        (point))))
                      (goto-char new-start)
                      (set-window-start nil new-start t))))))
        (append (list (cons 'populate_us populate-us)) out)))))

(defun render-bench-scenario-ghostel-stream ()
  (render-bench-ghostel-load-setup)
  (let* ((iters (render-bench-env-int "RENDER_BENCH_ITERS" 20))
         (nlines (render-bench-env-int "RENDER_BENCH_LINES" 2000))
         (buf (ghostel-make-terminal "*render-bench-ghostel-stream*"
                                     :size '(130 . 40))))
    (switch-to-buffer buf)
    (redisplay t)
    (render-bench-settle 0.2)
    (let ((t0 (float-time)))
      (when (> nlines 0)
        (ghostel-write-output (render-bench-ghostel-chunk nlines 0))
        (ghostel--redraw-now buf t)
        (redisplay t)
        (render-bench-settle 0.1))
      (let ((populate-us (render-bench-us (- (float-time) t0))))
        (goto-char (point-max))
        (redisplay t)
        (render-bench-settle 0.2)
        (render-bench-log "ghostel-stream lines=%s" nlines)
        (garbage-collect)
        (render-bench-settle 0.2)
        (let* ((gpui (render-bench-gpui-p))
               (stats0 (render-bench-gpui-stats))
               (cpu0 (render-bench-cpu-ticks))
               (samples nil))
          (dotimes (i iters)
            (let* ((chunk (render-bench-ghostel-chunk 40 (+ 10000 (* i 40))))
                   (w0 (float-time))
                   (_ (ghostel-write-output chunk))
                   (w1 (float-time))
                   (r0 (float-time))
                   (_ (ghostel--redraw-now buf t))
                   (r1 (float-time))
                   (d0 (float-time))
                   (prev-frames (if gpui (render-bench-frames-painted) 0))
                   (_ (redisplay t))
                   (d1 (float-time))
                   (st (if gpui
                           (render-bench-wait-gpui-paint prev-frames 0.75)
                         nil))
                   (end (float-time)))
              (if gpui
                  (let ((s (car st))
                        (painted (cdr st)))
                    (push (list (cons 'index i)
                                (cons 'label "ghostel-stream")
                                (cons 'write_us (render-bench-us (- w1 w0)))
                                (cons 'redraw_us (render-bench-us (- r1 r0)))
                                (cons 'redisplay_us (render-bench-us (- d1 d0)))
                                (cons 'paint_latency_us
                                      (and painted (render-bench-us (- end d0))))
                                (cons 'paint_us (alist-get 'last-paint-us s))
                                (cons 'op_count (alist-get 'last-op-count s))
                                (cons 'painted painted))
                          samples))
                (progn
                  (accept-process-output nil 0.004)
                  (push (list (cons 'index i)
                              (cons 'label "ghostel-stream")
                              (cons 'write_us (render-bench-us (- w1 w0)))
                              (cons 'redraw_us (render-bench-us (- r1 r0)))
                              (cons 'redisplay_us (render-bench-us (- d1 d0)))
                              (cons 'paint_latency_us nil)
                              (cons 'paint_us nil)
                              (cons 'op_count nil)
                              (cons 'painted nil))
                        samples)))))
          (render-bench-settle 0.25)
          (let ((cpu1 (render-bench-cpu-ticks))
                (stats1 (render-bench-gpui-stats)))
            (list (cons 'label "ghostel-stream")
                  (cons 'iterations iters)
                  (cons 'populate_us populate-us)
                  (cons 'samples (vconcat (nreverse samples)))
                  (cons 'cpu_ticks_delta
                        (and cpu0 cpu1 (- cpu1 cpu0)))
                  (cons 'stats_before stats0)
                  (cons 'stats_after stats1))))))))

(defun render-bench-scenario-ghostel-layout-split ()
  (render-bench-ghostel-load-setup)
  (let* ((iters (render-bench-env-int "RENDER_BENCH_ITERS" 20))
         (nlines (render-bench-env-int "RENDER_BENCH_LINES" 2000))
         (res (render-bench-ghostel-populate "*render-bench-ghostel-layout*"
                                             nlines 130 45))
         (buf (car res))
         (populate-us (cadr res)))
    (goto-char (point-min))
    (forward-line 300)
    (let ((pos (point)))
      (set-window-start nil pos t)
      (goto-char pos)
      (redisplay t)
      (render-bench-settle 0.2))
    (let ((out (render-bench-run-loop
                "ghostel-layout-split" iters
                (lambda (i)
                  (if (zerop (% i 2))
                      (split-window-right)
                    (delete-other-windows)))
                (lambda (i) (if (zerop (% i 2)) "split" "unsplit")))))
      (append (list (cons 'populate_us populate-us)) out))))

(defun render-bench-scenario-ghostel-layout-resize ()
  (render-bench-ghostel-load-setup)
  (let* ((iters (render-bench-env-int "RENDER_BENCH_ITERS" 20))
         (nlines (render-bench-env-int "RENDER_BENCH_LINES" 2000))
         (res (render-bench-ghostel-populate "*render-bench-ghostel-resize*"
                                             nlines 130 45))
         (buf (car res))
         (populate-us (cadr res)))
    (goto-char (point-min))
    (forward-line 300)
    (let ((pos (point)))
      (set-window-start nil pos t)
      (goto-char pos)
      (redisplay t)
      (render-bench-settle 0.2)
      (split-window-right)
      (redisplay t)
      (render-bench-settle 0.2))
    (let ((out (render-bench-run-loop
                "ghostel-layout-resize" iters
                (lambda (i)
                  (if (zerop (% i 2))
                      (enlarge-window-horizontally 10)
                    (shrink-window-horizontally 10)))
                (lambda (i) (if (zerop (% i 2)) "enlarge" "shrink")))))
      (append (list (cons 'populate_us populate-us)) out))))

(defun render-bench-scenario-ghostel-load ()
  (render-bench-ghostel-load-setup)
  (let* ((nlines (render-bench-env-int "RENDER_BENCH_LINES" 5000))
         (res (render-bench-ghostel-populate "*render-bench-ghostel-load*"
                                             nlines 130 45))
         (buf (car res))
         (populate-us (cadr res))
         (samples nil))
    (switch-to-buffer "*scratch*")
    (redisplay t)
    (render-bench-settle 0.3)
    (dotimes (k 2)
      (let* ((gpui (render-bench-gpui-p))
             (t0 (float-time))
             (_prev (if gpui (render-bench-frames-painted) 0))
             (sw0 (float-time))
             (_ (switch-to-buffer buf))
             (sw1 (float-time))
             (rd0 (float-time))
             (_ (redisplay t))
             (rd1 (float-time))
             (st (if gpui (render-bench-wait-gpui-paint _prev 0.75) nil))
             (end (float-time)))
        (push (list (cons 'label (format "open-%d" (1+ k)))
                    (cons 'switch_us (render-bench-us (- sw1 sw0)))
                    (cons 'redisplay_us (render-bench-us (- rd1 rd0)))
                    (cons 'total_us (render-bench-us (- end t0)))
                    (cons 'paint_latency_us
                          (and gpui (render-bench-us (- end t0))))
                    (cons 'paint_us (and gpui (alist-get 'last-paint-us (car st))))
                    (cons 'op_count (and gpui (alist-get 'last-op-count (car st))))
                    (cons 'painted (and gpui (cdr st))))
              samples)
        (switch-to-buffer "*scratch*")
        (redisplay t)
        (render-bench-settle 0.3)))
    (list (cons 'label "ghostel-load")
          (cons 'iterations (length samples))
          (cons 'buffer_lines nlines)
          (cons 'populate_us populate-us)
          (cons 'samples (vconcat (nreverse samples))))))

;;; Result output

(defun render-bench-scenario-params ()
  (list (cons 'scenario (render-bench-env "RENDER_BENCH_SCENARIO" "stream-full"))
        (cons 'lines (render-bench-env-int "RENDER_BENCH_LINES" nil))
        (cons 'iters (render-bench-env-int "RENDER_BENCH_ITERS" nil))
        (cons 'ghostel_dir (render-bench-env "RENDER_BENCH_GHOSTEL_DIR" nil))))

(defun render-bench-meta ()
  (let ((mon (car (display-monitor-attributes-list))))
    (list (cons 'window_system (symbol-name (window-system)))
          (cons 'emacs_version emacs-version)
          (cons 'build_features system-configuration-features)
          (cons 'frame_pixel (format "%sx%s"
                                     (frame-pixel-width) (frame-pixel-height)))
          (cons 'body_pixel (format "%sx%s"
                                    (window-body-width nil t)
                                    (window-body-height nil t)))
          (cons 'body_chars (format "%sx%s"
                                    (window-body-width nil)
                                    (window-body-height nil)))
          (cons 'char_pixel (format "%sx%s"
                                    (frame-char-width) (frame-char-height)))
          (cons 'menu_bar_lines (frame-parameter nil 'menu-bar-lines))
          (cons 'tool_bar_lines (frame-parameter nil 'tool-bar-lines))
          (cons 'scale (alist-get 'scale-factor mon))
          (cons 'display (format "%s" (frame-parameter nil 'display-type)))
          (cons 'gpui_frame_stats_available
                (and (render-bench-gpui-p) (fboundp 'gpui-frame-stats)))
          (cons 'gc_cons_threshold gc-cons-threshold)
          (cons 'emacs_pid (emacs-pid)))))

(defun render-bench-write-result (scenario payload)
  (let ((out (render-bench-env "RENDER_BENCH_OUT" "/tmp/render-bench-result.json")))
    (with-temp-file out
      (insert (json-encode
               (list (cons 'meta (or render-bench-initial-meta (render-bench-meta)))
                     (cons 'meta_end (render-bench-meta))
                     (cons 'params (render-bench-scenario-params))
                     (cons 'scenario scenario)
                     (cons 'results payload)))))
    (render-bench-log "wrote %s" out)))

(defun render-bench-main ()
  (condition-case err
      (progn
        (render-bench-log "start ws=%S" (window-system))
        (setq gc-cons-threshold most-positive-fixnum)
        (setq ring-bell-function #'ignore)
        (ignore-errors (blink-cursor-mode -1))
        (redisplay t)
        (render-bench-settle 0.35)
        (redisplay t)
        (render-bench-settle 0.35)
        (render-bench-log "settled frame=%sx%s body=%sx%s chars=%sx%s"
                          (frame-pixel-width) (frame-pixel-height)
                          (window-body-width nil t) (window-body-height nil t)
                          (window-body-width nil) (window-body-height nil))
        (setq render-bench-initial-meta (render-bench-meta))
        (let* ((scenario (render-bench-env "RENDER_BENCH_SCENARIO" "stream-full"))
               (fn (intern (concat "render-bench-scenario-" scenario)))
               (payload (funcall fn)))
          (render-bench-write-result scenario payload)
          (kill-emacs 0)))
    (error
     (render-bench-log "ERROR: %S" err)
     (when (render-bench-env "RENDER_BENCH_OUT" nil)
       (with-temp-file (render-bench-env "RENDER_BENCH_OUT"
                                         "/tmp/render-bench-result.json")
         (insert (json-encode
                  (list (cons 'meta (or render-bench-initial-meta
                                        (ignore-errors (render-bench-meta))))
                        (cons 'scenario
                              (render-bench-env "RENDER_BENCH_SCENARIO" "unknown"))
                        (cons 'error (format "%S" err)))))))
     (kill-emacs 1))))

(provide 'render-bench)

;;; render-bench.el ends here
