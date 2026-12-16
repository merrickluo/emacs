;; -*- lexical-binding: t; -*-
(defun nix--profile-paths ()
  "Return a list of all paths in NIX_PROFILES.
The list is ordered from more-specific (the user profile) to the
least specific (the system profile)."
  (reverse (split-string (or (getenv "NIX_PROFILES") ""))))

;;; Extend `load-path' to search for elisp files in subdirectories of all folders in `NIX_PROFILES'.
(dolist (profile (reverse (nix--profile-paths)))
  (let ((default-directory (directory-file-name
                            (expand-file-name "share/emacs/site-lisp/" profile))))
    (when (file-exists-p default-directory)
      (setq load-path (cons default-directory load-path))
      (normal-top-level-add-subdirs-to-load-path))))
(custom-reevaluate-setting 'package-directory-list)

;;; Set up native-comp load path.
(when (featurep 'native-compile)
  (setq native-comp-eln-load-path
        (append (list (car native-comp-eln-load-path))
                (mapcar (lambda (profile-dir)
                          (concat profile-dir "/share/emacs/native-lisp/"))
                        (nix--profile-paths))
                (cdr native-comp-eln-load-path))))

;;; Make `woman' find the man pages.
(defvar woman-manpath)
(eval-after-load 'woman
  '(setq woman-manpath
         (append (mapcar (lambda (x) (concat x "/share/man/"))
                         (nix--profile-paths))
                 woman-manpath)))

;;; Make info manuals of installed elisp pkgs available.
(when-let* ((path (getenv "INFOPATH")))
  (unless (string-suffix-p path-separator path)
    (setenv "INFOPATH" (concat path path-separator))))

;;; Make tramp work for remote NixOS machines.
(defvar tramp-remote-path)
(eval-after-load 'tramp
  '(add-to-list 'tramp-remote-path "/run/wrappers/bin"))

;;; C source directory.
(defvar find-function-C-source-directory)
(let ((emacs
       (file-name-directory
        (directory-file-name
         (file-name-directory load-file-name))))
      (version
       (file-name-as-directory
        emacs-version))
      (src (file-name-as-directory "src")))
  (setq find-function-C-source-directory (concat emacs version src)))
