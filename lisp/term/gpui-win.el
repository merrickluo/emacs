;;; gpui-win.el --- parse relevant switches and set up for GPUI  -*- lexical-binding: t -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.

;; Author: FSF
;; Keywords: terminals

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

;;; Code:

(eval-when-compile (require 'cl-lib))
(unless (featurep 'gpui)
  (error "%s: Loading gpui-win.el but not compiled with GPUI"
         invocation-name))

;; Documentation-purposes only: actually loaded in loadup.el.
(require 'term/common-win)
(require 'frame)
(require 'mouse)
(require 'scroll-bar)
(require 'faces)
(require 'menu-bar)
(require 'fontset)
(require 'dnd)

(defvar x-command-line-resources)
(defvar x-resource-name)
(defvar x-display-name)

(defun gpui-suspend-error ()
  "Don't allow suspending if any of the frames are GPUI frames."
  (if (memq 'gpui (mapcar #'window-system (frame-list)))
      (error "Cannot suspend Emacs while a GPUI GUI frame exists")))

(defvar gpui-initialized nil
  "Non-nil if GPUI windowing has been initialized.")

(declare-function x-handle-args "common-win" (args))
(declare-function x-open-connection "gpuifns.c"
                  (display &optional xrm-string must-succeed))

(cl-defmethod window-system-initialization (&context (window-system gpui)
                                            &optional display)
  "Initialize the GPUI window system.
WINDOW-SYSTEM is, aptly, `gpui'.
DISPLAY is the name of the display Emacs should connect to."
  (cl-assert (not gpui-initialized))

  (setq command-line-args (x-handle-args command-line-args))

  (when (boundp 'x-resource-name)
    (unless (stringp x-resource-name)
      (let (i)
        (setq x-resource-name (copy-sequence invocation-name))
        (while (setq i (string-match "[.*]" x-resource-name))
          (aset x-resource-name i ?-)))))

  (create-default-fontset)
  (condition-case err
      (create-fontset-from-fontset-spec standard-fontset-spec t)
    (error (display-warning
            'initialization
            (format "Creation of the standard fontset failed: %s" err)
            :error)))

  (x-open-connection (or display x-display-name)
                     x-command-line-resources
                     (= (length (frame-list)) 0))

  (x-apply-session-resources)
  (add-hook 'suspend-hook #'gpui-suspend-error)

  (setq gpui-initialized t))

(add-to-list 'display-format-alist '(".*" . gpui))

(cl-defmethod handle-args-function (args &context (window-system gpui))
  (x-handle-args args))

(cl-defmethod frame-creation-function (params &context (window-system gpui))
  (x-create-frame-with-faces params))

(provide 'gpui-win)
(provide 'term/gpui-win)

;;; gpui-win.el ends here
