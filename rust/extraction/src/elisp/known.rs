// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What Emacs and its libraries expect as arguments.

/// What a quoted name in an argument stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Function,
    Variable,
    Feature,
    Type,
    Face,
}

/// Functions without a hyphen in their name that nearly every file uses. A project does not
/// define them, so their uses are not kept.
const CORE: &str = " * + - / /= 1+ 1- < <= = > >= % and append apply aref aset assoc assq atom \
    boundp bolp bobp caar cadr car catch cdar cddr cdr char-after char-before concat cond cons \
    consp current-buffer defun delete delq display-buffer eobp eolp eq eql equal error \
    expand-file-name fboundp format format-message forward-char forward-line funcall functionp \
    get gethash get-buffer goto-char identity if ignore ignore-errors insert integerp keymapp \
    kill-buffer length let let* line-beginning-position line-end-position list listp \
    looking-at make-hash-table make-sparse-keymap make-string mapc mapcar mapconcat \
    match-beginning match-end match-string max member memq message min mod nconc not nreverse \
    nth nthcdr null number-to-string numberp or point point-max point-min prin1 princ prog1 \
    prog2 progn propertize push put puthash pop quote re-search-backward re-search-forward \
    regexp-quote replace-match require reverse save-excursion save-match-data \
    save-restriction set setcar setcdr setq signal sort split-string string string-match \
    string= stringp substring symbol-name symbolp terpri throw unless unwind-protect \
    user-error vector vectorp when while with-current-buffer with-temp-buffer zerop \
    forward-word backward-char looking-back signal error file-exists-p file-name-directory ";

pub(super) fn core(name: &str) -> bool {
    use crate::files::FastSet;
    use std::sync::LazyLock;
    static SET: LazyLock<FastSet<&str>> = LazyLock::new(|| CORE.split_ascii_whitespace().collect());
    SET.contains(name)
}

/// What a quoted name stands for as argument `at`, from 0, of a function of Emacs or of a
/// well known library.
pub(super) fn role(head: &str, at: usize) -> Option<Role> {
    use Role::*;
    let functions: &[usize] = match head {
        "funcall"
        | "apply"
        | "mapcar"
        | "mapc"
        | "mapcan"
        | "mapconcat"
        | "maphash"
        | "mapatoms"
        | "map-keymap"
        | "map-char-table"
        | "apply-partially"
        | "call-interactively"
        | "fboundp"
        | "symbol-function"
        | "indirect-function"
        | "func-arity"
        | "commandp"
        | "functionp"
        | "funcall-interactively"
        | "command-execute"
        | "fmakunbound"
        | "fset"
        | "byte-compile"
        | "autoload"
        | "make-obsolete"
        | "function-get"
        | "function-put"
        | "cl-remove-if"
        | "cl-remove-if-not"
        | "cl-delete-if"
        | "cl-delete-if-not"
        | "cl-find-if"
        | "cl-find-if-not"
        | "cl-position-if"
        | "cl-count-if"
        | "cl-some"
        | "cl-every"
        | "cl-notany"
        | "cl-notevery"
        | "cl-mapcar"
        | "cl-mapc"
        | "cl-mapcan"
        | "cl-mapl"
        | "cl-maplist"
        | "cl-map"
        | "cl-reduce"
        | "cl-member-if"
        | "cl-assoc-if"
        | "cl-remove-duplicates"
        | "seq-map"
        | "seq-do"
        | "seq-filter"
        | "seq-remove"
        | "seq-reduce"
        | "seq-some"
        | "seq-find"
        | "seq-every-p"
        | "seq-count"
        | "seq-mapn"
        | "seq-mapcat"
        | "seq-keep"
        | "seq-group-by"
        | "seq-sort"
        | "seq-sort-by"
        | "seq-take-while"
        | "seq-drop-while"
        | "seq-map-indexed"
        | "map-apply"
        | "map-do"
        | "map-filter"
        | "map-remove"
        | "advice-remove"
        | "ad-activate"
        | "ad-get-orig-definition"
        | "debug-on-entry"
        | "key-binding"
        | "where-is-internal"
        | "defalias"
        | "define-obsolete-function-alias"
        | "set-process-filter"
        | "unload-function"
        | "documentation"
        | "interactive-form"
        | "describe-function"
        | "make-thread"
        | "advice-member-p"
        | "find-function" => &[0],
        "advice-add" | "advice--p" => &[0, 2],
        "global-set-key"
        | "local-set-key"
        | "keymap-global-set"
        | "keymap-local-set"
        | "add-hook"
        | "remove-hook"
        | "sort"
        | "substitute-key-definition"
        | "set-process-sentinel"
        | "add-function"
        | "remove-function"
        | "completion-table-dynamic"
        | "cl-sort"
        | "cl-stable-sort" => &[1],
        "define-key"
        | "keymap-set"
        | "define-key-after"
        | "run-with-timer"
        | "run-with-idle-timer"
        | "run-at-time"
        | "keymap-set-after"
        | "evil-define-key*" => &[2],
        _ => &[],
    };
    if functions.contains(&at) {
        return Some(Function);
    }
    // The alias and what it stands for.
    if at == 1 && matches!(head, "defalias" | "define-obsolete-function-alias" | "fset") {
        return Some(Function);
    }
    if matches!(head, "set-process-filter") && at == 1 {
        return Some(Function);
    }
    match head {
        "add-hook"
        | "remove-hook"
        | "symbol-value"
        | "boundp"
        | "set"
        | "set-default"
        | "default-value"
        | "default-boundp"
        | "make-local-variable"
        | "make-variable-buffer-local"
        | "kill-local-variable"
        | "local-variable-p"
        | "local-variable-if-set-p"
        | "add-to-list"
        | "add-to-history"
        | "add-to-ordered-list"
        | "makunbound"
        | "special-variable-p"
        | "custom-variable-p"
        | "customize-set-variable"
        | "customize-save-variable"
        | "customize-variable"
        | "make-obsolete-variable"
        | "set-default-toplevel-value"
        | "default-toplevel-value"
        | "indirect-variable"
        | "run-hooks"
        | "run-hook-with-args"
        | "run-hook-with-args-until-success"
        | "run-hook-with-args-until-failure"
        | "run-hook-wrapped"
        | "run-mode-hooks"
        | "add-variable-watcher"
        | "remove-variable-watcher"
        | "custom-reevaluate-setting"
            if at == 0 || matches!(head, "run-hooks" | "run-mode-hooks") =>
        {
            Some(Variable)
        }
        "defvaralias" | "define-obsolete-variable-alias" if at < 2 => Some(Variable),
        "buffer-local-value" if at == 0 => Some(Variable),
        "require" | "featurep" | "eval-after-load" | "with-eval-after-load" | "unload-feature"
            if at == 0 =>
        {
            Some(Feature)
        }
        "make-instance" if at == 0 => Some(Type),
        "cl-typep" | "object-of-class-p" | "cl-check-type" | "same-class-p" if at == 1 => {
            Some(Type)
        }
        "child-of-class-p"
        | "eieio-oref-default"
        | "find-class"
        | "cl-find-class"
        | "eieio-class-children" => Some(Type),
        "facep"
        | "face-attribute"
        | "set-face-attribute"
        | "face-foreground"
        | "face-background"
        | "face-remap-add-relative"
        | "copy-face"
        | "make-face"
        | "face-spec-set"
        | "define-obsolete-face-alias"
        | "set-face-foreground"
        | "set-face-background"
            if at < 2 =>
        {
            Some(Face)
        }
        _ => None,
    }
}

/// Whether a parameter or keyword of this name takes a function.
pub(super) fn takes(name: &str) -> bool {
    let last = name.rsplit(['-', ':']).next().unwrap_or(name);
    matches!(
        last,
        "function" | "func" | "fun" | "fn" | "pred" | "predicate" | "command" | "callback"
    )
}

/// Macros of Emacs and of well known libraries that define a function: `(MACRO NAME ARGS ..)`
pub(super) fn defines(head: &str) -> bool {
    matches!(
        head,
        "defun"
            | "defsubst"
            | "defmacro"
            | "cl-defun"
            | "cl-defsubst"
            | "cl-defmacro"
            | "define-inline"
            | "iter-defun"
            | "cl-iter-defun"
            | "defun*"
            | "defmacro*"
            | "ert-deftest"
            | "cl-defgeneric"
            | "defgeneric"
            | "cl-defmethod"
            | "defmethod"
            | "transient-define-prefix"
            | "transient-define-suffix"
            | "transient-define-infix"
            | "transient-define-argument"
    )
}

/// Words of `cl-loop` that are no names.
pub(super) const LOOP: &str = " for as with repeat while until always never thereis collect \
    collecting append appending nconc nconcing concat vconcat count counting sum summing \
    maximize maximizing minimize minimizing into if when unless else end and do doing initially \
    finally return named in on from to upto below downto above downfrom upfrom by = then across \
    being the each of using in-ref across-ref elements element symbols symbol buffers buffer \
    windows window frames frame hash-keys hash-key hash-values hash-value key-codes key-code \
    key-bindings key-binding key-seqs key-seq overlays overlay extents extent intervals interval \
    index ";
