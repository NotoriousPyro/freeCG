// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

using System.IO.Compression;
using System.Text.RegularExpressions;
using System.Xml.Linq;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.VisualBasic;

/// Compiler arguments of a project file that is read as plain XML. No MSBuild target and
/// no code of the project or its packages runs. Packages are only downloaded for their
/// metadata. Conditions are not evaluated, so parts under one are left out, except for
/// references. Code that other tools generate during a build is missing.
class Plain(string cache)
{
    static readonly string[] Modern = ["net10.0", "net9.0", "net8.0", "net7.0", "net6.0", "net5.0", "netcoreapp3.1", "netcoreapp3.0", "netcoreapp2.1", "netcoreapp2.0"];
    static readonly string[] Classic = ["net481", "net48", "net472", "net471", "net47", "net462", "net461", "net46", "net452", "net451", "net45", "net40", "net4", "net35", "net20"];
    static readonly string[] Standard = ["netstandard2.1", "netstandard2.0", "netstandard1.6", "netstandard1.5", "netstandard1.4", "netstandard1.3", "netstandard1.2", "netstandard1.1", "netstandard1.0"];
    static readonly HttpClient http = new();

    public CommandLineArguments Arguments(string path, out string framework, out string name)
    {
        var folder = Path.GetDirectoryName(path);
        var xml = XDocument.Load(path).Root;
        var basic = path.EndsWith(".vbproj");
        var sdk = xml.Attribute("Sdk") != null;
        IEnumerable<XElement> All(string kind) => xml.Descendants().Where(e => e.Name.LocalName == kind);
        bool Free(XElement e) => e.AncestorsAndSelf().All(a => a.Attribute("Condition") == null);
        string Property(string kind, string other = "") => All(kind).Where(Free).Select(e => e.Value.Trim()).LastOrDefault(v => v != "") ?? other;
        IEnumerable<string> Items(string kind, string how = "Include") => All(kind).Select(e => e.Attribute(how)?.Value).Where(v => v != null).SelectMany(v => v.Split(';'));

        name = Property("AssemblyName", Path.GetFileNameWithoutExtension(path)).Replace("$(MSBuildProjectName)", Path.GetFileNameWithoutExtension(path));
        framework = Property("TargetFramework", Property("TargetFrameworks").Split(';').Select(f => f.Trim())
            .OrderBy(f => Array.IndexOf(Modern, f.Split('-')[0]) is >= 0 and int at ? at : 99).First());
        var classic = !sdk || Regex.IsMatch(framework, @"^net\d+$");
        var forms = Property("UseWindowsForms").ToLowerInvariant() == "true";
        var wpf = Property("UseWPF").ToLowerInvariant() == "true";

        var sources = new SortedSet<string>(StringComparer.OrdinalIgnoreCase);
        var extension = basic ? "*.vb" : "*.cs";
        IEnumerable<string> Expand(string item)
        {
            item = item.Replace("$(MSBuildThisFileDirectory)", "").Replace('\\', '/');
            if (item.Contains('$')) return [];
            if (!item.Contains('*')) return [Path.GetFullPath(item, folder)];
            var pattern = new Regex("^" + Regex.Escape(Path.GetFullPath(item.Replace("*", "\u0001"), folder).Replace('\\', '/')).Replace("\u0001\u0001/", "(.*/)?").Replace("\u0001\u0001", ".*").Replace("\u0001", "[^/]*") + "$", RegexOptions.IgnoreCase);
            return Directory.EnumerateFiles(folder, extension, SearchOption.AllDirectories).Where(f => pattern.IsMatch(f.Replace('\\', '/')));
        }
        if (sdk && Property("EnableDefaultCompileItems").ToLowerInvariant() != "false")
            foreach (var file in Directory.EnumerateFiles(folder, extension, SearchOption.AllDirectories))
                if (!Path.GetRelativePath(folder, file).Split('\\', '/').Any(p => p is "bin" or "obj"))
                    sources.Add(file);
        foreach (var item in Items("Compile", "Remove").SelectMany(Expand)) sources.Remove(item);
        foreach (var item in Items("Compile").SelectMany(Expand)) sources.Add(item);

        var references = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        void Refer(IEnumerable<string> files)
        {
            foreach (var file in files) references.TryAdd(Path.GetFileNameWithoutExtension(file), file);
        }
        var order = classic ? Classic.Concat(Standard).ToArray() : Modern.Concat(Standard).ToArray();
        foreach (var other in Items("ProjectReference").Select(p => Path.GetFullPath(p.Replace('\\', '/'), folder)).Where(File.Exists))
        {
            // Compile() puts the compilation of that project in its place.
            var own = XDocument.Load(other).Root.Descendants().FirstOrDefault(e => e.Name.LocalName == "AssemblyName")?.Value;
            Refer([(own ?? Path.GetFileNameWithoutExtension(other)) + ".dll"]);
        }
        foreach (var hint in All("HintPath").Select(h => h.Value.Trim().Replace('\\', '/')))
        {
            var match = Regex.Match(hint, @"packages/(.+?)\.(\d+(?:\.\d+)+[^/]*)/(.*)$");
            var file = Path.GetFullPath(hint, folder);
            if (File.Exists(file)) Refer([file]);
            else if (match.Success && Package(match.Groups[1].Value, match.Groups[2].Value) is string at && File.Exists(Path.Combine(at, match.Groups[3].Value)))
                Refer([Path.Combine(at, match.Groups[3].Value)]);
        }
        if (classic)
        {
            // Only what the project lists, as another library can have a type of the same name.
            var listed = Items("Reference").Select(r => r.Split(',')[0].Trim()).Concat(["mscorlib", "System", "System.Core", "Microsoft.VisualBasic"]);
            if (sdk) listed = listed.Concat(["System.Data", "System.Drawing", "System.IO.Compression.FileSystem", "System.Numerics", "System.Runtime.Serialization", "System.Xml", "System.Xml.Linq"]);
            var wanted = listed.ToHashSet(StringComparer.OrdinalIgnoreCase);
            Refer(Directory.EnumerateFiles(Package("Microsoft.NETFramework.ReferenceAssemblies.net48", "1.0.3"), "*.dll", SearchOption.AllDirectories)
                .Where(f => f.Contains("Facades") || wanted.Contains(Path.GetFileNameWithoutExtension(f)) || (sdk && (forms || wpf) && !Regex.IsMatch(f, "Wrapper|Thunk"))));
        }
        else
        {
            var packs = Path.Combine(Path.GetDirectoryName(typeof(object).Assembly.Location), "../../../packs");
            foreach (var pack in wpf || forms ? ["Microsoft.WindowsDesktop.App.Ref", "Microsoft.NETCore.App.Ref"] : new[] { "Microsoft.NETCore.App.Ref" })
                Refer(Directory.EnumerateFiles(Directory.GetDirectories(Path.Combine(packs, pack)).Max(), "*.dll", SearchOption.AllDirectories).Where(f => !f.Contains("analyzers")));
        }

        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        // Packages of a referenced project count too.
        var projects = new List<string> { path };
        for (var i = 0; i < projects.Count; i++)
            projects.AddRange(XDocument.Load(projects[i]).Descendants().Where(e => e.Name.LocalName == "ProjectReference" && e.Attribute("Include") != null)
                .Select(e => Path.GetFullPath(e.Attribute("Include").Value.Replace('\\', '/'), Path.GetDirectoryName(projects[i]))).Where(p => File.Exists(p) && !projects.Contains(p)));
        var todo = new Queue<(string, string)>(projects.SelectMany(p => XDocument.Load(p).Descendants()).Where(e => e.Name.LocalName == "PackageReference").Where(p => p.Attribute("Include") != null)
            .Select(p => (p.Attribute("Include").Value, p.Attribute("Version")?.Value ?? p.Elements().FirstOrDefault(e => e.Name.LocalName == "Version")?.Value ?? "")));
        while (todo.TryDequeue(out var next))
        {
            if (!seen.Add(next.Item1) || Package(next.Item1, next.Item2) is not string at) continue;
            foreach (var kind in new[] { "ref", "lib" })
                if (Best(Path.Combine(at, kind), order) is string best)
                {
                    Refer(Directory.EnumerateFiles(best, "*.dll"));
                    break;
                }
            foreach (var dependency in Dependencies(at, order)) todo.Enqueue(dependency);
        }
        List<string> arguments = ["/nologo", "/nostdlib", "/target:library", "/nowarn", "/noconfig"];
        arguments.AddRange(references.Values.Select(r => $"/r:{r}"));
        if (!basic)
        {
            arguments.RemoveAll(a => a == "/nowarn");
            arguments.AddRange(["/unsafe", "/langversion:preview", "/define:DEBUG;TRACE"]);
            return CSharpCommandLineParser.Default.Parse(arguments.Concat(sources), folder, null);
        }
        var imports = new List<string>(Items("Import").Concat(Items("Using")).Where(i => !i.Contains('$')));
        if (sdk)
        {
            imports.AddRange(["Microsoft.VisualBasic", "System", "System.Collections", "System.Collections.Generic", "System.Diagnostics", "System.Linq", "System.Xml.Linq", "System.Threading.Tasks"]);
            if (forms) imports.AddRange(["System.Drawing", "System.Windows.Forms"]);
        }
        foreach (var gone in Items("Import", "Remove")) imports.Remove(gone);
        var type = Property("MyType", forms ? "WindowsForms" : sdk ? "Empty" : "Windows");
        var constants = Property("DefineConstants").Replace("$(DefineConstants)", "").Trim(' ', ',', ';').Replace(';', ',');
        arguments.AddRange([
            "/rootnamespace:" + Property("RootNamespace", sdk ? Path.GetFileNameWithoutExtension(path) : ""),
            "/imports:" + string.Join(",", imports.Distinct()),
            $"/define:_MYTYPE=\"{type}\",DEBUG=True,TRACE=True,CONFIG=\"Debug\"" + (classic ? ",NET48=True,NETFRAMEWORK=True" : ",NET=True,NETCOREAPP=True,NET5_0_OR_GREATER=True,NET6_0_OR_GREATER=True") + (constants == "" ? "" : "," + constants),
            "/optionstrict" + (Property("OptionStrict").ToLowerInvariant() == "on" ? "+" : "-"),
            "/optioninfer" + (Property("OptionInfer", "on").ToLowerInvariant() == "on" ? "+" : "-"),
            "/optionexplicit" + (Property("OptionExplicit", "on").ToLowerInvariant() == "on" ? "+" : "-"),
            "/langversion:latest", $"/sdkpath:{folder}"]);
        return VisualBasicCommandLineParser.Default.Parse(arguments.Concat(sources), folder, null);
    }

    /// The directory of a package, after a download from nuget.org if it is not in the cache.
    string Package(string id, string version)
    {
        version = Regex.Match(version, @"\d+(\.\d+)*(-[\w.]+)?").Value.ToLowerInvariant();
        id = id.ToLowerInvariant();
        if (version == "") return null;
        while (version.Count(c => c == '.') < 2) version += ".0";
        if (Regex.IsMatch(version, @"^\d+\.\d+\.\d+\.0$")) version = version[..^2];
        var at = Path.Combine(cache, id, version);
        lock (http)
        {
            if (Directory.Exists(at)) return File.Exists(Path.Combine(at, "missing")) ? null : at;
            var whole = Path.GetFullPath(at) + Path.DirectorySeparatorChar;
            Directory.CreateDirectory(at);
            try
            {
                using var zip = new ZipArchive(new MemoryStream(http.GetByteArrayAsync($"https://api.nuget.org/v3-flatcontainer/{id}/{version}/{id}.{version}.nupkg").Result));
                foreach (var entry in zip.Entries.Where(e => e.Name.EndsWith(".dll") || e.Name.EndsWith(".nuspec")))
                {
                    var file = Path.GetFullPath(Path.Combine(at, Uri.UnescapeDataString(entry.FullName)));
                    if (!file.StartsWith(whole)) continue;
                    Directory.CreateDirectory(Path.GetDirectoryName(file));
                    entry.ExtractToFile(file, true);
                }
                return at;
            }
            catch (AggregateException e)
            {
                Console.Error.WriteLine($"no package {id} {version}: {e.InnerException?.Message}");
                File.WriteAllText(Path.Combine(at, "missing"), "");
                return null;
            }
        }
    }

    static string Best(string folder, string[] order)
    {
        if (!Directory.Exists(folder)) return null;
        var found = Directory.GetDirectories(folder);
        return order.SelectMany(f => found.Where(d => Moniker(Path.GetFileName(d)) == f).OrderByDescending(d => d)).FirstOrDefault()
            ?? (Directory.EnumerateFiles(folder, "*.dll").Any() ? folder : null);
    }

    static string Moniker(string framework)
    {
        framework = framework.ToLowerInvariant().Split('-', '+')[0].Replace(".netframework", "net").Replace(".netstandard", "netstandard").Replace(".netcoreapp", "netcoreapp");
        return Regex.IsMatch(framework, @"^net[1-4]\.") ? framework.Replace(".", "") : framework;
    }

    static IEnumerable<(string, string)> Dependencies(string package, string[] order)
    {
        var file = Directory.EnumerateFiles(package, "*.nuspec").FirstOrDefault();
        if (file == null) return [];
        var xml = XDocument.Load(file).Root;
        var groups = xml.Descendants().Where(e => e.Name.LocalName == "group" && e.Parent.Name.LocalName == "dependencies").ToList();
        var group = order.Select(f => groups.Find(g => Moniker(g.Attribute("targetFramework")?.Value ?? "") == f)).FirstOrDefault(g => g != null)
            ?? groups.Find(g => g.Attribute("targetFramework") == null);
        var from = groups.Count > 0 ? group?.Elements() ?? [] : xml.Descendants();
        return from.Where(e => e.Name.LocalName == "dependency").Select(e => (e.Attribute("id").Value, e.Attribute("version")?.Value ?? ""));
    }
}
