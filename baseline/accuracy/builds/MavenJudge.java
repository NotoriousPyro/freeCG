// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// What Maven itself says about the modules of a build. An extension of Maven that runs after
// Maven has read all projects, see maven.sh. Each output line is one fact:
//   module FILE GROUP ARTIFACT VERSION
//   parent FILE FILE-OF-PARENT
//   child FILE LINE FILE-OF-CHILD
//   dep|managed|plugin|pluginManaged FILE LINE GROUP ARTIFACT VERSION FILE-OF-TARGET
//   import FILE LINE GROUP ARTIFACT VERSION FILE-OF-TARGET
//   prop FILE NAME FILE-OF-DECLARATION LINE
// FILE and LINE are where Maven says that the text stands, also when a child inherits it. A
// property is what NAME means in the project of FILE.
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.regex.*;
import org.apache.maven.AbstractMavenLifecycleParticipant;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.model.*;
import org.apache.maven.project.MavenProject;

public class MavenJudge extends AbstractMavenLifecycleParticipant {
    private final Set<String> rows = new LinkedHashSet<>();
    private final Map<String, String> files = new HashMap<>();
    private Path root;

    private void row(Object... parts) {
        StringJoiner out = new StringJoiner("\t");
        for (Object part : parts) out.add(String.valueOf(part));
        rows.add(out.toString());
    }

    private String name(File file) {
        return root.relativize(file.toPath().toAbsolutePath().normalize()).toString();
    }

    private String file(InputLocation at) {
        if (at == null || at.getSource() == null) return null;
        String path = at.getSource().getLocation();
        if (path == null) return null;
        Path file = Paths.get(path).toAbsolutePath().normalize();
        return file.startsWith(root) ? root.relativize(file).toString() : null;
    }

    private void use(String how, InputLocationTracker one, String g, String a, String v) {
        InputLocation at = one.getLocation("artifactId");
        String file = file(at);
        if (file != null) row(how, file, at.getLineNumber(), g, a, v, files.get(g + ":" + a + ":" + v));
    }

    @Override
    public void afterProjectsRead(MavenSession session) {
        root = Paths.get(System.getProperty("judge.root")).toAbsolutePath().normalize();
        for (MavenProject p : session.getProjects()) {
            files.put(p.getGroupId() + ":" + p.getArtifactId() + ":" + p.getVersion(), name(p.getFile()));
        }
        for (MavenProject p : session.getProjects()) {
            String own = name(p.getFile());
            row("module", own, p.getGroupId(), p.getArtifactId(), p.getVersion());
            MavenProject up = p.getParent();
            if (up != null && up.getFile() != null) row("parent", own, name(up.getFile()));
            children(p, p.getOriginalModel().getModules(), p.getOriginalModel());
            for (Profile profile : p.getOriginalModel().getProfiles()) children(p, profile.getModules(), profile);
            for (Dependency d : p.getModel().getDependencies())
                use("dep", d, d.getGroupId(), d.getArtifactId(), d.getVersion());
            if (p.getModel().getDependencyManagement() != null)
                for (Dependency d : p.getModel().getDependencyManagement().getDependencies())
                    use("managed", d, d.getGroupId(), d.getArtifactId(), d.getVersion());
            if (p.getModel().getBuild() != null) {
                for (Plugin d : p.getModel().getBuild().getPlugins())
                    use("plugin", d, d.getGroupId(), d.getArtifactId(), d.getVersion());
                if (p.getModel().getBuild().getPluginManagement() != null)
                    for (Plugin d : p.getModel().getBuild().getPluginManagement().getPlugins())
                        use("pluginManaged", d, d.getGroupId(), d.getArtifactId(), d.getVersion());
            }
            // The effective model has the content of a BOM in place of its import.
            DependencyManagement raw = p.getOriginalModel().getDependencyManagement();
            if (raw != null)
                for (Dependency d : raw.getDependencies())
                    if ("import".equals(d.getScope()))
                        use("import", d, value(p, d.getGroupId()), value(p, d.getArtifactId()), value(p, d.getVersion()));
            Properties all = p.getModel().getProperties();
            InputLocation places = p.getModel().getLocation("properties");
            for (String name : all.stringPropertyNames()) {
                InputLocation at = places == null ? null : places.getLocation(name);
                String file = file(at);
                row("prop", own, name, file, file == null ? 0 : at.getLineNumber());
            }
        }
        try {
            Files.write(Paths.get(System.getProperty("judge.out")), rows, StandardOpenOption.CREATE, StandardOpenOption.APPEND);
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
    }

    private void children(MavenProject p, List<String> names, ModelBase from) {
        InputLocation places = from.getLocation("modules");
        for (int i = 0; i < names.size(); i++) {
            File child = new File(p.getBasedir(), names.get(i));
            if (child.isDirectory()) child = new File(child, "pom.xml");
            InputLocation at = places == null ? null : places.getLocation(i);
            if (child.isFile() && at != null) row("child", name(p.getFile()), at.getLineNumber(), name(child));
        }
    }

    /** The text with the properties of the project in it. */
    private String value(MavenProject p, String text) {
        Matcher m = Pattern.compile("\\$\\{([^}]+)}").matcher(text);
        StringBuffer out = new StringBuffer();
        while (m.find()) {
            String name = m.group(1), found = p.getModel().getProperties().getProperty(name);
            if (name.equals("project.version")) found = p.getVersion();
            if (name.equals("project.groupId")) found = p.getGroupId();
            if (name.equals("project.parent.version")) found = p.getModel().getParent().getVersion();
            if (name.equals("project.parent.groupId")) found = p.getModel().getParent().getGroupId();
            m.appendReplacement(out, Matcher.quoteReplacement(found == null ? m.group() : value(p, found)));
        }
        return m.appendTail(out).toString();
    }
}
