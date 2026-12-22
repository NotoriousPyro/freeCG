// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Command oracle prints what every name of a Go checkout denotes, from go/types.
//
//	go run . CHECKOUT > OUT.jsonl
//
// Each module of the checkout is loaded with its tests for Linux, Windows and
// macOS. A row is [kind, file, line, column, name, targets]. Columns count bytes
// from zero. `call` rows start at the call and `lit` rows at the composite
// literal, `id` rows at the name. A target is [file, line, column, name] or the
// import path of a package outside the checkout. There is none if the checkout
// holds that package too, but the importer uses a released version of it.
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"go/ast"
	"go/token"
	"go/types"
	"io/fs"
	"os"
	pathpkg "path"
	"path/filepath"
	"strings"

	"golang.org/x/mod/modfile"
	"golang.org/x/tools/go/packages"
)

func main() {
	root, err := filepath.Abs(os.Args[1])
	if err != nil {
		panic(err)
	}
	var modules []string
	filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
		if err == nil && d.Name() == "go.mod" {
			modules = append(modules, filepath.Dir(path))
		}
		return nil
	})
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	own := map[string]bool{}
	for _, module := range modules {
		data, _ := os.ReadFile(filepath.Join(module, "go.mod"))
		own[modfile.ModulePath(data)] = true
	}
	seen := map[string]bool{}
	for _, system := range []string{"linux", "windows", "darwin"} {
		for _, module := range modules {
			load(root, module, system, own, func(row []any) {
				line, _ := json.Marshal(row)
				if !seen[string(line)] {
					seen[string(line)] = true
					fmt.Fprintf(out, "%s\n", line)
				}
			})
		}
	}
}

func load(root, module, system string, own map[string]bool, emit func([]any)) {
	set := token.NewFileSet()
	found, err := packages.Load(&packages.Config{
		Mode: packages.NeedName | packages.NeedFiles | packages.NeedSyntax | packages.NeedTypes |
			packages.NeedTypesInfo | packages.NeedImports | packages.NeedDeps,
		Dir: module, Fset: set, Tests: true,
		Env: append(os.Environ(), "GOOS="+system, "GOARCH=amd64", "CGO_ENABLED=0", "GOWORK=off"),
	}, "./...")
	if err != nil {
		fmt.Fprintln(os.Stderr, module, err)
		return
	}
	place := func(pos token.Pos) (string, int, int, bool) {
		p := set.Position(pos)
		rel, err := filepath.Rel(root, p.Filename)
		if err != nil || strings.HasPrefix(rel, "..") {
			return "", 0, 0, false
		}
		return filepath.ToSlash(rel), p.Line, p.Column - 1, true
	}
	for _, pkg := range found {
		for _, e := range pkg.Errors {
			fmt.Fprintln(os.Stderr, system, e)
		}
		row := func(kind string, at token.Pos, id *ast.Ident) {
			object := pkg.TypesInfo.Uses[id]
			if object == nil {
				return
			}
			switch o := object.(type) {
			case *types.Func:
				object = o.Origin()
			case *types.Var:
				object = o.Origin()
			}
			file, line, column, ok := place(at)
			if !ok {
				return
			}
			targets := []any{"builtin"}
			if object.Pkg() != nil {
				targets[0] = object.Pkg().Path()
				for path := object.Pkg().Path(); path != "."; path = pathpkg.Dir(path) {
					if own[path] {
						targets = []any{}
						break
					}
				}
			}
			if f, l, c, ok := place(object.Pos()); ok && object.Pos().IsValid() {
				targets = []any{[]any{f, l, c, object.Name()}}
			}
			emit([]any{kind, file, line, column, id.Name, targets})
		}
		for _, file := range pkg.Syntax {
			ast.Inspect(file, func(n ast.Node) bool {
				switch n := n.(type) {
				case *ast.CallExpr:
					if id := last(n.Fun); id != nil {
						row("call", n.Pos(), id)
					}
				case *ast.CompositeLit:
					if id := last(n.Type); id != nil {
						row("lit", n.Pos(), id)
					}
				case *ast.Ident:
					row("id", n.Pos(), n)
				}
				return true
			})
		}
	}
}

// last is the name that a callee or type expression ends with.
func last(e ast.Expr) *ast.Ident {
	switch e := e.(type) {
	case *ast.Ident:
		return e
	case *ast.SelectorExpr:
		return e.Sel
	case *ast.IndexExpr:
		return last(e.X)
	case *ast.IndexListExpr:
		return last(e.X)
	case *ast.ParenExpr:
		return last(e.X)
	case *ast.StarExpr:
		return last(e.X)
	}
	return nil
}
