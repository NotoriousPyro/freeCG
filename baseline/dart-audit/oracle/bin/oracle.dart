// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// What the Dart analyzer says every name in a checkout refers to, for
// ../dotnet-audit/audit.py, which describes the rows.
//
// dart run bin/oracle.dart ROOT OUT.json PACKAGE_DIRECTORY...
//
// Run `dart pub get` in the packages first. `call` rows have the position of the
// called name. An `import` row targets the first character of the library file.
import 'dart:convert';
import 'dart:io';

import 'package:analyzer/dart/analysis/analysis_context_collection.dart';
import 'package:analyzer/dart/analysis/results.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/token.dart';
import 'package:analyzer/dart/ast/visitor.dart';
import 'package:analyzer/dart/element/element.dart';
import 'package:analyzer/source/line_info.dart';

late final String root;

String? local(String path) {
  path = path.replaceAll('\\', '/');
  return path.startsWith('$root/') ? path.substring(root.length + 1) : null;
}

Future<void> main(List<String> args) async {
  root = Directory(args[0]).absolute.uri.normalizePath().toFilePath().replaceAll('\\', '/').replaceAll(RegExp(r'/$'), '');
  final result = <String, Object>{};
  for (final package in args.skip(2)) {
    final path = File('$root/$package').absolute.uri.normalizePath().toFilePath();
    final collection = AnalysisContextCollection(includedPaths: [path.replaceAll(RegExp(r'[\\/]$'), '')]);
    var errors = 0;
    for (final context in collection.contexts) {
      for (final file in context.contextRoot.analyzedFiles().toList()) {
        final name = local(file);
        if (name == null || !file.endsWith('.dart') || result.containsKey(name)) continue;
        final unit = await context.currentSession.getResolvedUnit(file);
        if (unit is! ResolvedUnitResult) continue;
        errors += unit.diagnostics.where((d) => d.severity.name == 'ERROR').length;
        final names = Names(unit.lineInfo);
        unit.unit.accept(names);
        result[name] = names.rows;
      }
    }
    stderr.writeln('$package: ${result.length} files so far, $errors errors');
  }
  File(args[1]).writeAsStringSync(jsonEncode(result));
  exit(0);
}

List<Object>? place(Element? element) {
  if (element is PropertyAccessorElement && element.isSynthetic) element = element.variable;
  if (element is ConstructorElement && element.isSynthetic) element = element.enclosingElement;
  final fragment = element?.baseElement.firstFragment;
  final offset = fragment?.nameOffset ?? (element is ConstructorElement ? fragment?.offset : null);
  final source = fragment?.libraryFragment;
  if (offset == null || source == null) return null;
  final path = local(source.source.fullName);
  if (path == null) return null;
  final at = source.lineInfo.getLocation(offset);
  return [path, at.lineNumber, at.columnNumber - 1];
}

class Names extends RecursiveAstVisitor<void> {
  Names(this.lines);
  final LineInfo lines;
  final rows = <Object>[];

  void add(String kind, int offset, String name, Element? element, [List<Object>? other]) {
    if (element == null) return;
    final at = lines.getLocation(offset);
    final target = place(element);
    rows.add([kind, at.lineNumber, at.columnNumber - 1, name, [?target, ?other], '${element.kind.displayName} ${element.displayName}']);
  }

  void name(Token token, Element? element) => add('id', token.offset, token.lexeme, element);

  @override
  void visitSimpleIdentifier(SimpleIdentifier node) {
    if (!node.inDeclarationContext()) {
      final parent = node.parent;
      // The name of a constructor call has the constructor as its target.
      var element = node.element;
      if (parent is ConstructorName) element = parent.element;
      if (element == null && parent is AssignmentExpression) element = parent.writeElement ?? parent.readElement;
      if (element == null && node.inSetterContext()) {
        final whole = node.thisOrAncestorOfType<AssignmentExpression>();
        element = whole?.writeElement;
      }
      name(node.token, element);
    }
    super.visitSimpleIdentifier(node);
  }

  @override
  void visitNamedType(NamedType node) {
    name(node.name, node.element);
    // `Foo(1)` creates a Foo: the unnamed constructor has no node of its own.
    super.visitNamedType(node);
  }

  @override
  void visitPatternAssignment(PatternAssignment node) => super.visitPatternAssignment(node);

  @override
  void visitImportDirective(ImportDirective node) {
    library(node, node.libraryImport?.importedLibrary);
    super.visitImportDirective(node);
  }

  @override
  void visitExportDirective(ExportDirective node) {
    library(node, node.libraryExport?.exportedLibrary);
    super.visitExportDirective(node);
  }

  void library(UriBasedDirective node, LibraryElement? target) {
    if (target == null) return;
    final path = local(target.firstFragment.source.fullName);
    final at = lines.getLocation(node.offset);
    rows.add(['import', at.lineNumber, at.columnNumber - 1, node.uri.stringValue ?? '', [if (path != null) [path, 1, 0]], 'library ${target.uri}']);
  }
}
