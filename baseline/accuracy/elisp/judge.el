;;; judge.el --- What Emacs says about the names of a file  -*- lexical-binding: t -*-
;; Copyright 2026 NotoriousPyro
;;
;; Use of this source code is governed by an MIT-style
;; license that can be found in the LICENSE file or at
;; https://opensource.org/licenses/MIT.

;;; Commentary:
;; emacs --batch -Q -L DIR... -l judge.el -f judge-main ROOT FILE OUT
;;
;; Emacs loads FILE with all that it requires, reads it again with positions and expands all
;; macros.  Each name that is left has its place in the source.  `symbol-file' says which file
;; defined it, and `find-function-search-for-symbol' where.  neutral.py joins the files.
;;
;; Lines of OUT, all JSON:
;;   {"file": F, "ok": true|false, "error": E, "forms": N, "failed": N}
;;   ["def", SPACE, NAME, LINE or null]
;;   ["use", LINE, COLUMN, NAME, SPACE, FILE or false (outside) or null (unknown here), NOTE]

;;; Code:
(require 'cl-lib)
(require 'find-func)
(require 'json)

(defvar judge-root nil)
(defvar judge-file nil)
(defvar judge-buffer nil)
(defvar judge-seen (make-hash-table :test #'equal))
(defvar judge-rows nil)
(defvar judge-special nil "Variables that `(defvar NAME)' of the file makes special.")
(defvar judge-walking nil)

(defconst judge-function-parameters
  (concat "\\`\\(?:.*-\\)?\\(?:function\\|func\\|fun\\|fn\\|pred\\|predicate\\|command"
          "\\|callback\\|def\\|definitions?\\)\\'")
  "Names that parameters have which take a function.")

(defun judge-own (file)
  "FILE relative to the project, or nil if it is not in it."
  (when (and file (string-prefix-p judge-root (file-truename file)))
    (substring (file-truename file) (length judge-root))))

(defun judge-put (row)
  (unless (gethash row judge-seen)
    (puthash row t judge-seen)
    (push row judge-rows)))

(defun judge-where (name space)
  "Project file that defines NAME in SPACE, :false if it is defined elsewhere, or :null."
  (let ((known (pcase space
                 ("function" (and (fboundp name) (not (autoloadp (symbol-function name)))))
                 ("variable" (or (boundp name) (special-variable-p name)))
                 ("face" (facep name))
                 ("feature" (featurep name))
                 ("type" (or (cl--find-class name) (get name 'cl-deftype-handler)))))
        file)
    (if (not known) :null
      (setq file
            (pcase space
              ("function" (symbol-file name 'defun))
              ("variable" (symbol-file name 'defvar))
              ("face" (symbol-file name 'defface))
              ("feature" (car (cl-find-if (lambda (e) (member (cons 'provide name) (cdr e)))
                                          load-history)))
              ;; Emacs keeps no file for a type.
              ("type" nil)))
      (cond ((judge-own file))
            ((equal space "type") :null)
            (t :false)))))

(defun judge-use (symbol space &optional note)
  "Record SYMBOL, if it has a position."
  (when (and symbol (symbol-with-pos-p symbol))
    (let ((name (bare-symbol symbol)) (at (symbol-with-pos-pos symbol)))
      (unless (or (keywordp name) (memq name '(nil t)))
        (with-current-buffer judge-buffer
          (save-excursion
            (goto-char at)
            (judge-put (vector "use" (line-number-at-pos at t) (- at (line-beginning-position))
                               (symbol-name name) space
                               (if (equal note "local") :false (judge-where name space))
                               (or note "")))))))))

(defun judge-head (form env)
  "Record the macro in the head of FORM, before it is expanded."
  (when (and judge-walking (consp form) (symbol-with-pos-p (car form)))
    (let* ((head (bare-symbol (car form))) (local (assq head env)))
      (cond ((and local (not (memq head '(eval-when-compile eval-and-compile))))
             (when (cdr local) (judge-use (car form) "function" "local")))
            ((or (macrop head) local)
             (judge-use (car form) "function")
             (ignore-errors (judge-raw head (cdr form))))))))

(defun judge-types (args)
  "Record the types in the ARGS of a method."
  (while (and (consp args) (not (memq (car args) '(&optional &rest &key &body &context))))
    (let ((arg (pop args)))
      (when (and (consp arg) (consp (cdr arg)) (symbolp (cadr arg)))
        (judge-use (cadr arg) "type")))))

(defun judge-raw (head args)
  "Names in the ARGS of the macro HEAD that its expansion does not keep."
  (pcase head
    ('declare-function (judge-use (car args) "function"))
    ('defclass (dolist (parent (nth 1 args)) (judge-use parent "type")))
    ('cl-defstruct
     (when (consp (car args))
       (dolist (option (cdar args))
         (when (eq (car-safe option) :include) (judge-use (cadr option) "type")))))
    ((or 'cl-defmethod 'defmethod)
     (when (symbolp (car args)) (judge-use (car args) "function" "method"))
     (setq args (cdr args))
     (while (and args (not (listp (car args))))
       (setq args (if (eq (car args) :extra) (cddr args) (cdr args))))
     (judge-types (car args)))))

(defun judge-binds (args scope)
  (dolist (arg args scope)
    (unless (memq arg '(&optional &rest)) (push (bare-symbol arg) scope))))

(defun judge-all (forms scope)
  (while (consp forms) (judge-walk (pop forms) scope)))

(defun judge-variable (symbol scope &optional kind)
  (let ((name (bare-symbol symbol)))
    (if (or (special-variable-p name) (memq name judge-special) (not (memq name scope)))
        (unless (and (eq kind 'bind) (not (special-variable-p name))
                     (not (memq name judge-special)))
          (judge-use symbol "variable"))
      (judge-use symbol "variable" "local"))))

(defun judge-parameters (head)
  "For each parameter of the function HEAD, whether it takes a function."
  (let ((list (ignore-errors (help-function-arglist (bare-symbol head) t))) rest found)
    (while (consp list)
      (let ((name (pop list)))
        (cond ((eq name '&rest) (setq rest t))
              ((eq name '&optional))
              (t (push (and (symbolp name)
                            (string-match-p judge-function-parameters (symbol-name name)) t)
                       found)))))
    (cons rest (nreverse found))))

(defun judge-call (form scope)
  "Record the arguments of the call FORM."
  (let* ((head (car form)) (known (and (symbolp head) (judge-parameters head)))
         (rest (car known)) (takes (cdr known))
         (feature (and (symbolp head) (memq (bare-symbol head) '(require featurep)))))
    (dolist (arg (cdr form))
      (let ((takes-it (car takes)))
        (when (or (cdr takes) (not rest)) (pop takes))
        (if (and (eq (car-safe arg) 'quote) (symbolp (cadr arg)))
            (cond (feature (judge-use (cadr arg) "feature") (setq feature nil))
                  (takes-it (judge-use (cadr arg) "function"))
                  ((and (symbolp head) (memq (bare-symbol head) '(add-hook remove-hook))
                        (eq arg (cadr form)))
                   (judge-use (cadr arg) "variable"))
                  (t (judge-use (cadr arg) "any" "quoted")))
          (judge-walk arg scope))))))

(defun judge-walk (form scope)
  "Record the names in FORM, which has no macros.  SCOPE has the local variables."
  (cond
   ((symbolp form) (when (symbol-with-pos-p form) (judge-variable form scope)))
   ((not (consp form)))
   (t
    (pcase (if (symbolp (car form)) (bare-symbol (car form)) (car form))
      ('quote nil)
      ('function
       (let ((what (cadr form)))
         (cond ((symbolp what) (judge-use what "function"))
               ((eq (car-safe what) 'lambda)
                (judge-all (cddr what) (judge-binds (cadr what) scope))))))
      ('lambda (judge-all (cddr form) (judge-binds (cadr form) scope)))
      ((and head (or 'let 'let*))
       (let ((inner scope))
         (dolist (one (cadr form))
           (let ((name (or (car-safe one) one)))
             (judge-walk (car (cdr-safe one)) (if (eq head 'let*) inner scope))
             (judge-variable name scope 'bind)
             (push (bare-symbol name) inner)))
         (judge-all (cddr form) inner)))
      ('cond (dolist (clause (cdr form)) (judge-all clause scope)))
      ('condition-case
       (let ((inner (if (cadr form) (cons (bare-symbol (cadr form)) scope) scope)))
         (judge-walk (nth 2 form) scope)
         (dolist (handler (nthcdr 3 form)) (judge-all (cdr handler) inner))))
      ((or 'defvar 'defconst)
       (if (cddr form) (judge-walk (nth 2 form) scope)
         (push (bare-symbol (cadr form)) judge-special)
         (judge-use (cadr form) "variable")))
      ((or 'setq 'if 'and 'or 'progn 'prog1 'prog2 'while 'save-excursion 'save-restriction
           'save-current-buffer 'unwind-protect 'catch 'interactive)
       (judge-all (cdr form) scope))
      (_
       (if (symbolp (car form)) (judge-use (car form) "function") (judge-walk (car form) scope))
       (judge-call form scope))))))

(defun judge-line (name type)
  "Line of the definition of NAME, or nil if a macro made it."
  (ignore-errors
    (let ((found (save-window-excursion
                   (find-function-search-for-symbol name type (concat judge-root judge-file)))))
      (when (cdr found)
        (with-current-buffer (car found)
          (save-excursion
            (goto-char (cdr found))
            ;; For a function the search can stop at a variable or face of that name.
            (when (and (not type) (looking-at-p "[ \t]*(def\\(?:var\\|custom\\|const\\|group\\|face\\)"))
              (re-search-forward (concat "^[ \t]*(\\(?:def\\(?:un\\|subst\\|macro\\|alias\\)\\|cl-def[a-z]*\\|"
                                         "define-[^ \n]*\\|transient-[^ \n]*\\)[ \t]+['(\"]*"
                                         (regexp-quote (symbol-name name)) "[) \t\n\"]"))
              (goto-char (match-beginning 0)))
            (when (looking-at-p (concat "[ \t]*([^ \t\n]+[ \t\n]+[('\"]*"
                                        (regexp-quote (symbol-name name)) "[) \t\n\"]"))
              (line-number-at-pos (+ (point) (skip-chars-forward " \t")) t))))))))

(defun judge-definitions ()
  "What `load-history' says that the file defined."
  (dolist (entry (cdr (assoc (concat judge-root judge-file) load-history)))
    (pcase entry
      ((pred symbolp)
       (judge-put (vector "def" "variable" (symbol-name entry) (or (judge-line entry 'defvar) :null))))
      (`(defun . ,name)
       (when (symbolp name)
         (judge-put (vector "def" "function" (symbol-name name) (or (judge-line name nil) :null)))))
      (`(defface . ,name)
       (judge-put (vector "def" "face" (symbol-name name) (or (judge-line name 'defface) :null))))
      (`(provide . ,name) (judge-put (vector "def" "feature" (symbol-name name) :null))))))

(defun judge-heads (form)
  "Record the types and methods that FORM declares, also in `progn' and the like."
  (when (consp form)
    (let* ((head (and (symbolp (car form)) (bare-symbol (car form))))
           (name (car (cdr-safe form)))
           (name (if (eq head 'cl-defstruct) (or (car-safe name) name) name))
           (space (pcase head ((or 'defclass 'cl-defstruct 'cl-deftype) "type")
                         ((or 'cl-defmethod 'defmethod) "method") ('cl-defgeneric "generic")
                         ('defgroup "group"))))
      (cond ((and space name (symbol-with-pos-p name))
             (with-current-buffer judge-buffer
               (judge-put (vector "def" space (symbol-name (bare-symbol name))
                                  (line-number-at-pos (symbol-with-pos-pos name) t)))))
            ((memq head '(progn eval-and-compile eval-when-compile when unless if with-no-warnings
                                with-suppressed-warnings))
             (mapc #'judge-heads (cdr form)))))))

(defun judge-main ()
  (pcase-let ((`(,root ,file ,out) command-line-args-left) (forms 0) (failed 0) (why nil))
    (setq command-line-args-left nil
          judge-root (file-name-as-directory (file-truename root)) judge-file file)
    (condition-case err (let ((inhibit-message t)) (load (concat judge-root file) nil t t))
      (error (setq why (error-message-string err))))
    (unless why
      (judge-definitions)
      (advice-add 'macroexp-macroexpand :before #'judge-head)
      ;; Compiler macros replace calls that the source has.
      (advice-add 'macroexp--compiler-macro :override (lambda (_handler form) form))
      (advice-add 'gv-get :before
                  (lambda (place &rest _)
                    (when (and judge-walking (consp place) (symbolp (car place)))
                      (judge-use (car place) "function"))))
      (setq judge-buffer (generate-new-buffer "source"))
      (with-current-buffer judge-buffer
        (insert-file-contents (concat judge-root file))
        (emacs-lisp-mode)
        (setq lexical-binding (cdr (assq 'lexical-binding (hack-local-variables-prop-line))))
        (goto-char (point-min))
        (let ((symbols-with-pos-enabled t) (print-symbols-bare t) form
              (load-file-name (concat judge-root file)) (max-lisp-eval-depth 10000)
              (macroexp--dynvars nil) (judge-walking t)
              (env (cons (cons 'eval-when-compile #'macroexp-progn-rest)
                         (cons (cons 'eval-and-compile #'macroexp-progn-rest)
                               macroexpand-all-environment))))
          (while (setq form (condition-case nil (list (read-positioning-symbols judge-buffer))
                              (end-of-file nil)))
            (cl-incf forms)
            (condition-case err
                (progn (judge-heads (car form))
                       (judge-walk (macroexpand-all (car form) env) nil))
              (error (cl-incf failed)
                     (message "%s:%s: %s" file (line-number-at-pos) (error-message-string err))))))))
    (let ((coding-system-for-write 'utf-8-unix))
      (with-temp-file out
        (insert (json-serialize (list :file file :ok (if why :false t) :error (or why "")
                                      :forms forms :failed failed)) "\n")
        (dolist (row (nreverse judge-rows)) (insert (json-serialize row) "\n"))))))

(defun macroexp-progn-rest (&rest body) (macroexp-progn body))

(provide 'judge)
;;; judge.el ends here
