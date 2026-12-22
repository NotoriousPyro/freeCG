// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

import com.sun.source.tree.*;
import com.sun.source.util.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import javax.lang.model.element.*;
import javax.lang.model.type.*;
import javax.tools.*;

/**
 * Print what javac binds every name to, one tab-separated line per use.
 *
 * <p>java JavaOracle.java ROOT CLASSPATH SOURCES... &gt; oracle.tsv
 *
 * <p>SOURCES are files or directories below ROOT. No class file is written and no annotation
 * processor runs. A use line holds
 *
 * <pre>file, kind, start line, start column, name, target file, target name offset, target name, known</pre>
 *
 * Kinds are call, new, ref, type and import. The start is that of the whole call or type, as the
 * extractor reports it. Lines count from one, columns are UTF-16 units and offsets are characters.
 * The target file is empty for a declaration outside ROOT or without a source name. `known` is 0
 * if javac could not bind the name, for instance because a dependency is missing.
 */
public class JavaOracle {
    static Trees trees;
    static SourcePositions positions;
    static Path root;
    static PrintWriter out;
    static final Map<Element, String> targets = new HashMap<>();

    public static void main(String[] args) throws Exception {
        root = Path.of(args[0]).toRealPath();
        List<Path> files = new ArrayList<>();
        for (int i = 2; i < args.length; i++) {
            try (var walk = Files.walk(root.resolve(args[i]))) {
                walk.filter(p -> p.toString().endsWith(".java") && !p.endsWith("module-info.java")).forEach(files::add);
            }
        }
        out = new PrintWriter(new OutputStreamWriter(new BufferedOutputStream(new FileOutputStream(FileDescriptor.out)), StandardCharsets.UTF_8));
        JavaCompiler compiler = ToolProvider.getSystemJavaCompiler();
        StandardJavaFileManager manager = compiler.getStandardFileManager(null, null, StandardCharsets.UTF_8);
        int[] errors = {0};
        Map<String, Integer> kinds = new TreeMap<>();
        JavacTask task = (JavacTask) compiler.getTask(new PrintWriter(System.err), manager, d -> {
            if (d.getKind() == Diagnostic.Kind.ERROR) {
                errors[0]++;
                kinds.merge(d.getCode(), 1, Integer::sum);
            }
        }, List.of("-proc:none", "-Xmaxerrs", "100000", "-implicit:none", "-cp", args[1]), null, manager.getJavaFileObjectsFromPaths(files));
        trees = Trees.instance(task);
        positions = trees.getSourcePositions();
        List<CompilationUnitTree> units = new ArrayList<>();
        task.parse().forEach(units::add);
        task.analyze();
        for (CompilationUnitTree unit : units) new Uses(unit).scan(unit, null);
        out.flush();
        System.err.println(files.size() + " files, " + errors[0] + " errors " + kinds);
    }

    static String relative(CompilationUnitTree unit) {
        return root.relativize(Path.of(unit.getSourceFile().toUri())).toString().replace('\\', '/');
    }

    static String source(CompilationUnitTree unit) {
        try {
            return unit.getSourceFile().getCharContent(true).toString();
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
    }

    /** File, offset of the declared name and the name. Empty outside the sources. */
    static String target(Element element) {
        String known = targets.get(element);
        if (known == null) targets.put(element, known = locate(element));
        return known;
    }

    static String locate(Element e) {
        TreePath path = trees.getPath(e);
        // Default constructors and record accessors have no declaration of their own.
        if (path == null || positions.getStartPosition(path.getCompilationUnit(), path.getLeaf()) < 0
                || e.getKind() == ElementKind.CONSTRUCTOR) {
            Element owner = e.getEnclosingElement();
            if (e.getKind() != ElementKind.CONSTRUCTOR) return "\t\t";
            return target(owner);
        }
        CompilationUnitTree unit = path.getCompilationUnit();
        Tree leaf = path.getLeaf();
        String name = e.getSimpleName().toString();
        String text = source(unit);
        int from = (int) positions.getStartPosition(unit, leaf);
        // The name follows modifiers, type parameters and the type.
        List<Tree> before = new ArrayList<>();
        if (leaf instanceof MethodTree m) {
            before.add(m.getModifiers());
            before.addAll(m.getTypeParameters());
            if (m.getReturnType() != null) before.add(m.getReturnType());
        } else if (leaf instanceof VariableTree v) {
            before.add(v.getModifiers());
            if (v.getType() != null) before.add(v.getType());
        } else if (leaf instanceof ClassTree c) {
            before.add(c.getModifiers());
        }
        for (Tree t : before) {
            int end = (int) positions.getEndPosition(unit, t);
            if (end > from) from = end;
        }
        var match = java.util.regex.Pattern.compile("(?<![\\w$])" + java.util.regex.Pattern.quote(name) + "(?![\\w$])").matcher(text);
        if (name.isEmpty() || !match.find(from)) return "\t\t";
        return relative(unit) + "\t" + match.start() + "\t" + name;
    }

    static class Uses extends TreePathScanner<Void, Void> {
        final CompilationUnitTree unit;
        final String path, text;
        final LineMap lines;

        Uses(CompilationUnitTree unit) {
            this.unit = unit;
            path = relative(unit);
            text = source(unit);
            lines = unit.getLineMap();
        }

        void use(String kind, long start, String name, Element element) {
            if (start < 0) return;
            long line = lines.getLineNumber(start);
            boolean known = element != null && element.asType().getKind() != TypeKind.ERROR;
            String to = known ? target(element) : "\t\t";
            out.println(path + "\t" + kind + "\t" + line + "\t" + (start - lines.getStartPosition(line)) + "\t"
                    + name + "\t" + to + "\t" + (known ? 1 : 0));
        }

        long start(Tree tree) {
            return positions.getStartPosition(unit, tree);
        }

        @Override public Void visitMethodInvocation(MethodInvocationTree node, Void v) {
            ExpressionTree f = node.getMethodSelect();
            Element element = trees.getElement(new TreePath(getCurrentPath(), f));
            if (element != null && !(element instanceof ExecutableElement)) element = null;
            if (f instanceof MemberSelectTree m) use("call", start(node), m.getIdentifier().toString(), element);
            else if (f instanceof IdentifierTree i && !i.getName().contentEquals("this") && !i.getName().contentEquals("super"))
                use("call", start(node), i.getName().toString(), element);
            return super.visitMethodInvocation(node, v);
        }

        @Override public Void visitNewClass(NewClassTree node, Void v) {
            Tree type = node.getIdentifier();
            Element element = trees.getElement(new TreePath(getCurrentPath(), type));
            use("new", start(node), simple(type), element);
            return super.visitNewClass(node, v);
        }

        static String simple(Tree type) {
            while (true) {
                if (type instanceof ParameterizedTypeTree p) type = p.getType();
                else if (type instanceof AnnotatedTypeTree a) type = a.getUnderlyingType();
                else break;
            }
            return type instanceof MemberSelectTree m ? m.getIdentifier().toString() : type.toString();
        }

        @Override public Void visitMemberReference(MemberReferenceTree node, Void v) {
            Element element = trees.getElement(getCurrentPath());
            // The extractor reports the name after the double colon.
            String name = node.getName().toString();
            int end = (int) positions.getEndPosition(unit, node);
            use("ref", end - name.length(), name, element);
            return super.visitMemberReference(node, v);
        }

        @Override public Void visitIdentifier(IdentifierTree node, Void v) {
            Element element = trees.getElement(getCurrentPath());
            // Fields and variables count too: the extractor takes capitals for types.
            if (element == null || !(element instanceof ExecutableElement) && element.getKind() != ElementKind.PACKAGE)
                use("type", start(node), node.getName().toString(), element);
            return super.visitIdentifier(node, v);
        }

        @Override public Void visitMemberSelect(MemberSelectTree node, Void v) {
            Element element = trees.getElement(getCurrentPath());
            if (element != null && (element.getKind().isClass() || element.getKind().isInterface())) {
                String name = node.getIdentifier().toString();
                use("type", start(node), name, element);
                int end = (int) positions.getEndPosition(unit, node);
                use("type", end - name.length(), name, element);
            }
            return super.visitMemberSelect(node, v);
        }

        @Override public Void visitAnnotation(AnnotationTree node, Void v) {
            Tree type = node.getAnnotationType();
            use("annotation", start(node), simple(type), trees.getElement(new TreePath(getCurrentPath(), type)));
            return super.visitAnnotation(node, v);
        }

        @Override public Void visitImport(ImportTree node, Void v) {
            MemberSelectTree name = (MemberSelectTree) node.getQualifiedIdentifier();
            TreePath path = new TreePath(getCurrentPath(), name);
            String last = name.getIdentifier().toString();
            if (last.equals("*")) return null;
            if (!node.isStatic()) {
                use("import", start(node), last, trees.getElement(path));
                return null;
            }
            Element owner = trees.getElement(new TreePath(path, name.getExpression()));
            Set<Element> found = new LinkedHashSet<>();
            if (owner instanceof TypeElement type) members(type, last, found);
            if (found.isEmpty()) use("import", start(node), last, null);
            for (Element e : found) use("import", start(node), last, e);
            return null;
        }

        static void members(TypeElement type, String name, Set<Element> found) {
            for (Element e : type.getEnclosedElements())
                if (e.getSimpleName().contentEquals(name) && e.getModifiers().contains(Modifier.STATIC)) found.add(e);
            List<TypeMirror> supers = new ArrayList<>(type.getInterfaces());
            supers.add(type.getSuperclass());
            for (TypeMirror s : supers)
                if (s instanceof DeclaredType d && d.asElement() instanceof TypeElement t) members(t, name, found);
        }
    }
}
