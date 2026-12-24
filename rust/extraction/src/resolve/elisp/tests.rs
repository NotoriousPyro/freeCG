// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{files::Files, local::Extractor, resolve};

fn files(sources: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let file = Extractor::Recovering.extract_for_resolution(path, "elisp", source);
        (path.to_string(), file.unwrap())
    };
    sources.iter().map(read).collect()
}

/// Links as `source -kind-> target`, by the qualified names and lines of both.
fn links(files: &Files) -> Vec<String> {
    let name = |id: &str| {
        let nodes = files.values().flat_map(resolve::nodes);
        let node = nodes.into_iter().find(|n| n["id"] == id).unwrap();
        let text = |key: &str| node[key].as_str().unwrap().to_owned();
        match node["kind"].as_str().unwrap() {
            "file" => text("qualifiedName"),
            _ => format!("{}#{}", text("filePath"), text("qualifiedName")),
        }
    };
    let edges = resolve::resolve(files).edges;
    let mut found: Vec<_> = edges
        .iter()
        .map(|e| {
            let end = |key: &str| name(e[key].as_str().unwrap());
            format!(
                "{} -{}-> {}",
                end("source"),
                e["kind"].as_str().unwrap(),
                end("target")
            )
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

fn check(sources: &[(&str, &str)], expected: &[&str]) {
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    let found = links(&files(sources));
    let missing: Vec<_> = expected
        .iter()
        .filter(|e| !found.iter().any(|f| f == *e))
        .collect();
    let more: Vec<_> = found
        .iter()
        .filter(|f| !expected.contains(&f.as_str()))
        .collect();
    assert!(
        missing.is_empty() && more.is_empty(),
        "{missing:?} {more:?}"
    );
}

const LIB: (&str, &str) = (
    "lisp/pkg-lib.el",
    r#";;; pkg-lib.el --- Parts  -*- lexical-binding: t -*-
(defgroup pkg nil "All of it.")
(defcustom pkg-size 3
  "How large; it's \"3\" (or more)."
  :type 'integer
  :group 'pkg)
(defvar-local pkg-state nil)
(defface pkg-title '((t :inherit bold)) "Face." :group 'pkg)
(defun pkg-run (command &optional more)
  "Run COMMAND."
  (list ?\( ?\" ?\; ?\C-x command more))
(defmacro pkg-with (size &rest body)
  (declare (indent 1) (debug (form body)))
  `(let ((pkg-size ,size)) (pkg-run nil) ,@body))
(defmacro pkg-data (&rest data) (list 'quote data))
(defalias 'pkg-go #'pkg-run)
(provide 'pkg-lib)
"#,
);

#[test]
fn names_come_from_required_files() {
    let sources = [
        LIB,
        (
            "lisp/pkg.el",
            r##"(require 'pkg-lib)
(require 'cl-lib)
(declare-function pkg-far "pkg-far" (x))
(defvar pkg-map (let ((map (make-sparse-keymap))) (define-key map "k" 'pkg-start) map))
(defun pkg-start (pkg-size)
  "Call (pkg-stop)."
  (interactive (list (pkg-go 1)))
  ;; (pkg-stop)
  (mapcar #'pkg-stop (list pkg-size))
  (cl-flet ((pkg-run (x) (pkg-go x))) (pkg-run 1) #'pkg-run)
  '(pkg-stop) `(pkg-stop ,(pkg-far 1)))
(defun pkg-stop (x)
  (let ((pkg-state x) (other 1)) (setq other pkg-state))
  (pkg-with pkg-size (pkg-run #'pkg-start))
  (pkg-data (pkg-start) pkg-state)
  (propertize "x" 'face 'pkg-title)
  (pcase x (`(a . ,(pred pkg-start)) (pkg-run 'pkg-start)) ('pkg-stop 1)))
(define-minor-mode pkg-mode "Mode." :group 'pkg
  (if pkg-mode (add-hook 'post-command-hook 'pkg-stop)
    (pkg-stop 1)))
"##,
        ),
        ("lisp/pkg-far.el", "(defun pkg-far (x) x)\n"),
        ("other/far.el", "(defun pkg-far (x) x)\n"),
    ];
    let pkg = [
        "pkg.el -imports-> lisp/pkg-lib.el",
        "pkg.el -references-> lisp/pkg-far.el#pkg-far",
        "pkg.el#pkg-map -references-> lisp/pkg.el#pkg-start",
        "pkg.el#pkg-mode -calls-> lisp/pkg.el#pkg-stop",
        "pkg.el#pkg-mode -references-> lisp/pkg-lib.el#pkg",
        "pkg.el#pkg-mode -references-> lisp/pkg.el#pkg-mode",
        "pkg.el#pkg-mode -references-> lisp/pkg.el#pkg-stop",
        "pkg.el#pkg-start -calls-> lisp/pkg-far.el#pkg-far",
        "pkg.el#pkg-start -calls-> lisp/pkg-lib.el#pkg-go",
        "pkg.el#pkg-start -references-> lisp/pkg.el#pkg-stop",
        "pkg.el#pkg-stop -calls-> lisp/pkg-lib.el#pkg-run",
        "pkg.el#pkg-stop -calls-> lisp/pkg-lib.el#pkg-with",
        "pkg.el#pkg-stop -calls-> lisp/pkg-lib.el#pkg-data",
        "pkg.el#pkg-stop -calls-> lisp/pkg.el#pkg-start",
        "pkg.el#pkg-stop -references-> lisp/pkg-lib.el#pkg-size",
        "pkg.el#pkg-stop -references-> lisp/pkg-lib.el#pkg-state",
        "pkg.el#pkg-stop -references-> lisp/pkg-lib.el#pkg-title",
        "pkg.el#pkg-stop -references-> lisp/pkg.el#pkg-start",
    ];
    let pkg = pkg.map(|row| format!("lisp/{row}"));
    let mut expected = vec![
        "lisp/pkg-lib.el#pkg-go -references-> lisp/pkg-lib.el#pkg-run",
        "lisp/pkg-lib.el#pkg-size -references-> lisp/pkg-lib.el#pkg",
        "lisp/pkg-lib.el#pkg-title -references-> lisp/pkg-lib.el#pkg",
        "lisp/pkg-lib.el#pkg-with -calls-> lisp/pkg-lib.el#pkg-run",
        "lisp/pkg-lib.el#pkg-with -references-> lisp/pkg-lib.el#pkg-size",
    ];
    expected.extend(pkg.iter().map(String::as_str));
    check(&sources, &expected);
}

#[test]
fn types_have_functions() {
    let sources = [(
        "shape.el",
        r#"
(cl-defstruct (shape (:constructor shape-new) (:copier nil)) "Doc." (size 1) name)
(cl-defstruct (circle (:include shape) (:conc-name circle/)) round)
(defclass thing (eieio-named) ((part :initarg :part :accessor thing-part)))
(defclass box (thing) ())
(cl-defgeneric show (x) "Show X.")
(cl-defmethod show ((x box)) (thing-part x))
(cl-defmethod show :around ((x thing)) (cl-call-next-method))
(ert-deftest shape-test ()
  (should (shape-p (shape-new)))
  (setf (shape-size (make-circle)) (circle/round nil))
  (show (box)) (make-instance 'thing) (copy-shape 1) (oref x part))
"#,
    )];
    check(
        &sources,
        &[
            "shape.el#circle -extends-> shape.el#shape",
            "shape.el#box -extends-> shape.el#thing",
            "shape.el#box.show -implements-> shape.el#show",
            "shape.el#box.show -references-> shape.el#box",
            "shape.el#box.show -calls-> shape.el#thing-part",
            "shape.el#thing.show -implements-> shape.el#show",
            "shape.el#thing.show -references-> shape.el#thing",
            "shape.el#shape-test -calls-> shape.el#shape-p",
            "shape.el#shape-test -calls-> shape.el#shape-new",
            "shape.el#shape-test -calls-> shape.el#shape-size",
            "shape.el#shape-test -calls-> shape.el#make-circle",
            "shape.el#shape-test -calls-> shape.el#circle/round",
            "shape.el#shape-test -calls-> shape.el#show",
            "shape.el#shape-test -instantiates-> shape.el#box",
            "shape.el#shape-test -references-> shape.el#thing",
        ],
    );
}

#[test]
fn a_name_in_two_files_needs_a_require() {
    let sources = [
        (
            "a.el",
            "(defun a-go () 1)\n(defun car-x () 1)\n(provide 'a)\n",
        ),
        ("old/a.el", "(defun a-go () 1)\n(provide 'a-old)\n"),
        ("b.el", "(a-go)\n(car-x)\n"),
        ("c.el", "(require 'a-old)\n(a-go)\n"),
    ];
    check(
        &sources,
        &["c.el -imports-> old/a.el", "c.el -calls-> old/a.el#a-go"],
    );
}

#[test]
fn a_broken_form_hides_no_other() {
    let sources = [(
        "a.el",
        "(defun a-one ()\n  (list 1)\n\n(defun a-two () (a-one)))\n\n(defun a-three () (a-two))\n(message \"no end",
    )];
    check(
        &sources,
        &[
            "a.el#a-two -calls-> a.el#a-one",
            "a.el#a-three -calls-> a.el#a-two",
        ],
    );
    let deep = format!(
        "(defun a () {}(b){})",
        "(x ".repeat(100_000),
        ")".repeat(100_000)
    );
    let text = format!("{deep}\n(defun b () (a))");
    check(&[("a.el", &text)], &["a.el#b -calls-> a.el#a"]);
    let quotes = "'".repeat(100_000);
    for text in [
        "(", ")", "'", "#", "?", "?\\", "\"", "#@9", "\\", ",@", "[)", "(defun", "(defun)", &quotes,
    ] {
        files(&[("a.el", text)]);
        files(&[("a.el", &format!("(defun a () {text}"))]);
    }
}

#[test]
fn an_edit_moves_a_link() {
    let sources = [
        ("a.el", "(defun a-go () 1)\n(provide 'a)\n"),
        ("b.el", "(defun a-go () 2)\n(provide 'b)\n"),
        ("c.el", "(require 'a)\n(a-go)\n"),
    ];
    let mut all = files(&sources);
    let expected = ["c.el -calls-> a.el#a-go", "c.el -imports-> a.el"];
    assert_eq!(links(&all), expected);
    let edited = files(&[("c.el", "(require 'b)\n(a-go)\n")]);
    all.remove("c.el");
    let file = edited.shared("c.el").cloned();
    all.change([("c.el".to_owned(), file)]);
    let expected = ["c.el -calls-> b.el#a-go", "c.el -imports-> b.el"];
    assert_eq!(links(&all), expected);
}

#[test]
fn stand_ins_and_methods_of_a_library_are_not_meant() {
    let sources = [(
        "a.el",
        r#"
(unless (fboundp 'string-new) (defun string-new (x) x))
(unless (fboundp 'a-new) (defun a-new (x) x))
(cl-defmethod seq-other ((x a)) x)
(defun a-all () (string-new 1) (a-new 1) (seq-other 1))
"#,
    )];
    check(
        &sources,
        &[
            "a.el -references-> a.el#a-new",
            "a.el#a-all -calls-> a.el#a-new",
        ],
    );
}

#[test]
fn a_macro_says_which_arguments_are_code() {
    let sources = [(
        "a.el",
        r#"
(defun a-one () 1)
(defmacro a-case (form &rest clauses) (declare (debug (form &rest (sexp body)))) (list form clauses))
(defmacro a-text (name &rest body) `(let ((,name 1)) ,@body))
(defun a-first () (a-case 1 (a-one 2)))
(defun a-second () (a-case (a-one) (?x 2)))
(defun a-third () (a-case 1 ((b c) (a-one)) (?x "y" (a-one))))
(defun a-fourth () (a-text (a-one) 2))
(defun a-fifth () (a-text x (a-one)))
"#,
    )];
    check(
        &sources,
        &[
            "a.el#a-first -calls-> a.el#a-case",
            "a.el#a-second -calls-> a.el#a-case",
            "a.el#a-second -calls-> a.el#a-one",
            "a.el#a-third -calls-> a.el#a-case",
            "a.el#a-third -calls-> a.el#a-one",
            "a.el#a-fourth -calls-> a.el#a-text",
            "a.el#a-fifth -calls-> a.el#a-text",
            "a.el#a-fifth -calls-> a.el#a-one",
        ],
    );
}
