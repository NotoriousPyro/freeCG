// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

import java.lang.reflect.*;
import java.net.URI;
import java.nio.file.*;
import java.util.*;
import java.util.stream.*;

/**
 * Write the signatures in rust/extraction/src/resolve/java/jdk.txt from the running JDK.
 *
 * <p>java Jdk.java &gt; jdk.txt
 *
 * <p>The result is Java syntax without bodies, one type per line below a line for its package.
 * A method that only repeats an inherited one is left out. Names without a package belong to the
 * listed packages.
 */
public class Jdk {
    static final List<String> PACKAGES = List.of("java.lang", "java.lang.annotation", "java.lang.ref", "java.lang.reflect", "java.io",
            "java.math", "java.net", "java.nio", "java.nio.channels", "java.nio.charset", "java.nio.file", "java.nio.file.attribute",
            "java.security", "java.text", "java.time", "java.time.chrono", "java.time.format", "java.time.temporal", "java.util",
            "java.util.concurrent", "java.util.concurrent.atomic", "java.util.concurrent.locks", "java.util.function", "java.util.regex",
            "java.util.stream", "java.util.zip", "java.security.cert", "javax.net.ssl", "javax.annotation.processing", "javax.lang.model",
            "javax.lang.model.element", "javax.lang.model.type",
            "javax.lang.model.util", "javax.tools");
    /** Top-level types by simple name. The loader imports all packages. */
    static final Map<String, List<Class<?>>> known = new HashMap<>();

    static boolean open(int modifiers) {
        return Modifier.isPublic(modifiers) || Modifier.isProtected(modifiers);
    }

    public static void main(String[] args) throws Exception {
        FileSystem fs = FileSystems.getFileSystem(URI.create("jrt:/"));
        StringBuilder out = new StringBuilder();
        Map<String, List<Class<?>>> packages = new LinkedHashMap<>();
        for (String name : PACKAGES) {
            String module = name.matches("javax\\.(annotation|lang|tools).*") ? "java.compiler" : "java.base";
            try (var files = Files.list(fs.getPath("modules/" + module + "/" + name.replace('.', '/')))) {
                for (String file : files.map(f -> f.getFileName().toString()).filter(f -> f.endsWith(".class") && !f.contains("$") && !f.contains("-") && !f.equals("StrictMath.class")).sorted().toList()) {
                    Class<?> type = Class.forName(name + "." + file.substring(0, file.length() - 6), false, ClassLoader.getPlatformClassLoader());
                    if (Modifier.isPublic(type.getModifiers())) {
                        packages.computeIfAbsent(name, k -> new ArrayList<>()).add(type);
                        known.computeIfAbsent(type.getSimpleName(), k -> new ArrayList<>()).add(type);
                    }
                }
            }
        }
        packages.forEach((name, types) -> {
            out.append("package ").append(name).append(";\n");
            for (Class<?> type : types) {
                write(type, out);
                out.append('\n');
            }
        });
        System.out.print("""
            // Copyright 2026 NotoriousPyro
            //
            // Use of this source code is governed by an MIT-style
            // license that can be found in the LICENSE file or at
            // https://opensource.org/licenses/MIT.

            """);
        System.out.print(out);
    }

    static void write(Class<?> type, StringBuilder out) {
        if (Modifier.isStatic(type.getModifiers()) && type.getDeclaringClass() != null) out.append("static ");
        out.append(type.isAnnotation() ? "@interface " : type.isInterface() ? "interface " : "class ").append(type.getSimpleName());
        out.append(parameters(type.getTypeParameters()));
        if (type.isAnnotation()) {
            out.append("{}");
            return;
        }
        Type base = type.getGenericSuperclass();
        if (base != null && base != Object.class) out.append(" extends ").append(name(base));
        String interfaces = Arrays.stream(type.getGenericInterfaces()).map(Jdk::name).collect(Collectors.joining(","));
        if (!interfaces.isEmpty()) out.append(type.isInterface() ? " extends " : " implements ").append(interfaces);
        out.append('{');
        // Fields of one type share a declaration.
        Map<String, String> fields = new LinkedHashMap<>();
        for (Field f : sorted(type.getDeclaredFields()))
            if (open(f.getModifiers()) && !f.isSynthetic())
                fields.merge((Modifier.isStatic(f.getModifiers()) ? "static " : "") + name(f.getGenericType()), f.getName(), (a, b) -> a + "," + b);
        fields.forEach((kind, names) -> out.append(kind).append(' ').append(names).append(';'));
        for (Constructor<?> c : sorted(type.getDeclaredConstructors()))
            if (open(c.getModifiers()) && !c.isSynthetic()) out.append(type.getSimpleName()).append(arguments(c)).append("{}");
        for (Method m : sorted(type.getDeclaredMethods())) {
            if (!open(m.getModifiers()) || m.isSynthetic() || inherited(type, m)) continue;
            boolean isAbstract = Modifier.isAbstract(m.getModifiers());
            if (Modifier.isStatic(m.getModifiers())) out.append("static ");
            // A functional interface has one method that is neither default nor static.
            else if (type.isInterface() && !isAbstract) out.append("default ");
            out.append(parameters(m.getTypeParameters())).append(name(m.getGenericReturnType())).append(' ').append(m.getName()).append(arguments(m)).append(';');
        }
        if (type != Character.class) for (Class<?> c : sorted(type.getDeclaredClasses())) if (open(c.getModifiers())) write(c, out);
        out.append('}');
    }

    static boolean inherited(Class<?> type, Method m) {
        List<Class<?>> supers = new ArrayList<>(List.of(type.getInterfaces()));
        supers.add(type.isInterface() ? Object.class : type.getSuperclass());
        for (Class<?> s : supers) {
            if (s == null || !Modifier.isPublic(s.getModifiers())) continue;
            for (Method o : s.getDeclaredMethods())
                if (o.getName().equals(m.getName()) && open(o.getModifiers()) && !Modifier.isStatic(o.getModifiers())
                        && Modifier.isAbstract(o.getModifiers()) == Modifier.isAbstract(m.getModifiers())
                        && Arrays.equals(o.getParameterTypes(), m.getParameterTypes())
                        && o.getGenericReturnType().equals(m.getGenericReturnType())) return true;
            if (inherited(s, m)) return true;
        }
        return false;
    }

    static <T> List<T> sorted(T[] items) {
        return Arrays.stream(items).sorted(Comparator.comparing(Object::toString)).toList();
    }

    static String arguments(Executable e) {
        Type[] types = e.getGenericParameterTypes();
        List<String> all = new ArrayList<>();
        for (int i = 0; i < types.length; i++) {
            String type = name(types[i]);
            if (e.isVarArgs() && i == types.length - 1) type = type.substring(0, type.length() - 2) + "...";
            all.add(type + " a");
        }
        return "(" + String.join(",", all) + ")";
    }

    static String parameters(TypeVariable<?>[] variables) {
        if (variables.length == 0) return "";
        return Arrays.stream(variables).map(v -> {
            String bounds = Arrays.stream(v.getBounds()).filter(b -> b != Object.class).map(Jdk::name).collect(Collectors.joining("&"));
            return v.getName() + (bounds.isEmpty() ? "" : " extends " + bounds);
        }).collect(Collectors.joining(",", "<", ">"));
    }

    static String name(Type type) {
        return switch (type) {
            case Class<?> c when c.isArray() -> name(c.getComponentType()) + "[]";
            case Class<?> c -> {
                String full = c.getCanonicalName();
                String plain = full.startsWith(c.getPackageName() + ".") ? full.substring(c.getPackageName().length() + 1) : full;
                yield c.isPrimitive() || known.getOrDefault(plain.split("\\.")[0], List.of()).size() == 1 && PACKAGES.contains(c.getPackageName()) ? plain : full;
            }
            case GenericArrayType a -> name(a.getGenericComponentType()) + "[]";
            case ParameterizedType p -> name(p.getRawType()) + Arrays.stream(p.getActualTypeArguments()).map(Jdk::name).collect(Collectors.joining(",", "<", ">"));
            case WildcardType w -> w.getLowerBounds().length > 0 ? "? super " + name(w.getLowerBounds()[0])
                    : w.getUpperBounds()[0] == Object.class ? "?" : "? extends " + name(w.getUpperBounds()[0]);
            default -> type.getTypeName();
        };
    }
}
