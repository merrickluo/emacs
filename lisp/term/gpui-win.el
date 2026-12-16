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
(declare-function gpui-set-clipboard-text "gpuiselect.c"
                  (text &optional selection))
(declare-function gpui-get-clipboard-text "gpuiselect.c"
                  (&optional selection))
(declare-function gpui-selection-owner-p "gpuiselect.c"
                  (&optional selection))
(declare-function gpui-selection-exists-p "gpuiselect.c"
                  (&optional selection))

(defvar gpui-local-selections nil
  "Alist of non-clipboard selection values local to Emacs.")

(cl-defmethod gui-backend-set-selection (selection value
                                         &context (window-system gpui))
  "Set SELECTION to VALUE on GPUI frames."
  (if (memq selection '(CLIPBOARD PRIMARY))
      (if (or (stringp value) (null value))
          (gpui-set-clipboard-text value selection)
        (setq gpui-local-selections
              (cons (cons selection value)
                    (assq-delete-all selection gpui-local-selections)))
        value)
    (if (null value)
        (setq gpui-local-selections
              (assq-delete-all selection gpui-local-selections))
      (setq gpui-local-selections
            (cons (cons selection value)
                  (assq-delete-all selection gpui-local-selections))))
    value))

(cl-defmethod gui-backend-get-selection (selection-symbol target-type
                                         &context (window-system gpui))
  "Return the value of SELECTION-SYMBOL of type TARGET-TYPE on GPUI frames."
  (cond
   ((eq target-type 'TARGETS)
    [UTF8_STRING STRING])
   ((eq target-type 'TIMESTAMP)
    nil)
   ((and (memq selection-symbol '(CLIPBOARD PRIMARY))
         (memq target-type '(UTF8_STRING STRING TEXT COMPOUND_TEXT
                             text/plain\;charset=utf-8)))
    (gpui-get-clipboard-text selection-symbol))
   (t
    (cdr (assq selection-symbol gpui-local-selections)))))

(cl-defmethod gui-backend-selection-owner-p (selection
                                             &context (window-system gpui))
  "Return non-nil if Emacs owns SELECTION on GPUI frames."
  (if (memq selection '(CLIPBOARD PRIMARY))
      (gpui-selection-owner-p selection)
    (not (null (assq selection gpui-local-selections)))))

(cl-defmethod gui-backend-selection-exists-p (selection
                                              &context (window-system gpui))
  "Return non-nil if SELECTION exists on GPUI frames."
  (if (memq selection '(CLIPBOARD PRIMARY))
      (gpui-selection-exists-p selection)
    (not (null (assq selection gpui-local-selections)))))

(defvar gpui-preedit-overlay nil
  "Overlay displaying active IME preedit text on GPUI frames.")

(defun gpui-preedit-text (event)
  "Display or clear IME preedit text described by EVENT."
  (interactive "e")
  (when gpui-preedit-overlay
    (delete-overlay gpui-preedit-overlay)
    (setq gpui-preedit-overlay nil))
  (let ((parts (nth 1 event)))
    (when parts
      (let ((ovstr "")
            (idx 0))
        (dolist (part parts)
          (let* ((str (copy-sequence (car part)))
                 (face-name (intern (format "gpui-im-%d" idx)))
                 (atts nil)
                 color)
            (unless (facep face-name)
              (eval `(defface ,face-name nil "Face for GPUI IME preedit.")))
            (when (setq color (cdr (assq 'fg (cdr part))))
              (setq atts (append atts `(:foreground ,color))))
            (when (setq color (cdr (assq 'bg (cdr part))))
              (setq atts (append atts `(:background ,color))))
            (when (setq color (cdr (assq 'ul (cdr part))))
              (setq atts (append atts `(:underline ,color))))
            (face-spec-set face-name `((t . ,atts)))
            (add-text-properties 0 (length str) `(face ,face-name) str)
            (setq ovstr (concat ovstr str))
            (setq idx (1+ idx))))
        (let ((ov (make-overlay (point) (point))))
          (overlay-put ov 'before-string ovstr)
          (setq gpui-preedit-overlay ov))))))

(define-key special-event-map [preedit-text] #'gpui-preedit-text)

(defun gpui-drag-n-drop (event)
  "Handle drag-and-drop EVENT on GPUI frames."
  (interactive "e")
  (let* ((window (posn-window (event-start event)))
         (files (nth 2 event))
         (uris (mapcar (lambda (path) (concat "file:" path)) files))
         (dnd-unescape-file-uris nil))
    (when uris
      (dnd-handle-multiple-urls window uris 'private)
      (raise-frame (window-frame window)))))

(define-key special-event-map [drag-n-drop] #'gpui-drag-n-drop)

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
