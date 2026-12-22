// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// What Roslyn says every name in a checkout refers to, for audit.py.
//
// oracle ROOT OUT.json PROJECT...
// oracle --plain CACHE ROOT OUT.json PROJECT...
//
// Restore the projects first. With --plain nothing of the project runs and nothing has to
// be restored: Plain.cs reads the project files itself and puts packages in CACHE. Rows are [kind, line, column, name, definitions,
// symbol] with one-based lines and UTF-16 columns. `call` rows sit at the start of
// an invocation or object creation, `id` rows at the name itself and `import` rows
// at the using directive. A definition is the position of a declared name in ROOT.
// It is empty for symbols of other assemblies. Unbound names have no row.
using System.Diagnostics;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.VisualBasic;
using VB = Microsoft.CodeAnalysis.VisualBasic.Syntax;

var plain = args[0] == "--plain" ? new Plain(Path.GetFullPath(args[1])) : null;
if (plain != null) args = args[2..];
return Oracle.Run(plain, Path.GetFullPath(args[0]), args[1], args[2..]);

static class Oracle
{
    static string root;
    static readonly SortedDictionary<string, Dictionary<string, Row>> files = new(StringComparer.Ordinal);

    class Row
    {
        public string Kind, Name, Symbol;
        public int Line, Column;
        public SortedSet<(string, int, int)> Definitions = [];
    }

    class Project
    {
        public string Path, Framework, Name, Error;
        public CommandLineArguments Arguments;
        public Compilation Compilation;
    }

    static List<Project> projects;

    public static int Run(Plain plain, string directory, string output, string[] paths)
    {
        root = directory;
        projects = paths.Select(p => new Project { Path = System.IO.Path.GetFullPath(p) }).ToList();
        Parallel.ForEach(projects, new ParallelOptions { MaxDegreeOfParallelism = 6 }, p => Load(plain, p));
        foreach (var project in projects)
        {
            if (project.Arguments == null)
            {
                Console.Error.WriteLine($"{project.Path}: not loaded {project.Error}");
                continue;
            }
            var compilation = Compile(project);
            var errors = compilation.GetDiagnostics().Where(d => d.Severity == DiagnosticSeverity.Error).ToList();
            Console.Error.WriteLine($"{project.Name} {project.Framework}: {compilation.SyntaxTrees.Count()} files, {errors.Count} errors {string.Join(" ", errors.GroupBy(d => d.Id).OrderByDescending(g => g.Count()).Take(3).Select(g => g.Key + "x" + g.Count()))}");
            if (Environment.GetEnvironmentVariable("ORACLE_ERRORS") != null)
                foreach (var group in errors.GroupBy(d => d.GetMessage()).OrderByDescending(g => g.Count()).Take(12)) Console.Error.WriteLine($"  {group.Count()} {group.First()}");
            Parallel.ForEach(compilation.SyntaxTrees, tree => Read(tree, compilation.GetSemanticModel(tree)));
        }
        var result = files.ToDictionary(f => f.Key, f => f.Value.Values
            .OrderBy(r => (r.Line, r.Column, r.Kind, r.Name))
            .Select(r => new object[] { r.Kind, r.Line, r.Column, r.Name,
                r.Definitions.Select(d => new object[] { d.Item1, d.Item2, d.Item3 }), r.Symbol }));
        File.WriteAllText(output, JsonSerializer.Serialize(result));
        return 0;
    }

    static JsonElement Build(string path, params string[] arguments)
    {
        var start = new ProcessStartInfo("dotnet") { RedirectStandardOutput = true, RedirectStandardError = true };
        foreach (var a in (string[])["msbuild", path, "-nologo", "-nodeReuse:false", .. arguments]) start.ArgumentList.Add(a);
        using var process = System.Diagnostics.Process.Start(start);
        process.ErrorDataReceived += (_, _) => { };
        process.BeginErrorReadLine();
        var text = process.StandardOutput.ReadToEnd();
        var json = text.IndexOf('{');
        return json < 0 ? throw new Exception(text) : JsonDocument.Parse(text[json..(text.LastIndexOf('}') + 1)]).RootElement;
    }

    /// The compiler arguments of a design-time build for the newest framework.
    static void Load(Plain plain, Project project)
    {
        try
        {
            if (plain != null)
            {
                project.Arguments = plain.Arguments(project.Path, out project.Framework, out project.Name);
                return;
            }
            var found = Build(project.Path, "-getProperty:TargetFramework", "-getProperty:TargetFrameworks").GetProperty("Properties");
            var one = found.GetProperty("TargetFramework").GetString();
            var all = one != "" ? [one] : found.GetProperty("TargetFrameworks").GetString().Split(';', StringSplitOptions.RemoveEmptyEntries);
            project.Framework = all.Select(f => f.Trim()).OrderByDescending(f => Regex.Match(f, @"^net(\d+)\.") is { Success: true } m ? int.Parse(m.Groups[1].Value) : 0).First();
            var built = Build(project.Path, "-t:Compile", "-p:TargetFramework=" + project.Framework, "-p:DesignTimeBuild=true",
                "-p:BuildProjectReferences=false", "-p:SkipCompilerExecution=true", "-p:ProvideCommandLineArgs=true",
                "-p:BuildingInsideVisualStudio=true", "-getItem:CscCommandLineArgs", "-getItem:VbcCommandLineArgs", "-getProperty:AssemblyName");
            project.Name = built.GetProperty("Properties").GetProperty("AssemblyName").GetString();
            var folder = System.IO.Path.GetDirectoryName(project.Path);
            foreach (var kind in new[] { "CscCommandLineArgs", "VbcCommandLineArgs" })
            {
                var arguments = built.GetProperty("Items").GetProperty(kind).EnumerateArray().Select(i => i.GetProperty("Identity").GetString()).ToList();
                if (arguments.Count > 0)
                    project.Arguments = kind[0] == 'C' ? CSharpCommandLineParser.Default.Parse(arguments, folder, null)
                        : VisualBasicCommandLineParser.Default.Parse(arguments, folder, null);
            }
        }
        catch (Exception e)
        {
            project.Error = e.Message.Trim();
        }
    }

    static Compilation Compile(Project project)
    {
        if (project.Compilation != null) return project.Compilation;
        var a = project.Arguments;
        var trees = a.SourceFiles.Where(f => File.Exists(f.Path)).AsParallel().AsOrdered().Select(f =>
        {
            var text = Microsoft.CodeAnalysis.Text.SourceText.From(File.ReadAllText(f.Path));
            return a is CSharpCommandLineArguments ? CSharpSyntaxTree.ParseText(text, (CSharpParseOptions)a.ParseOptions, f.Path)
                : VisualBasicSyntaxTree.ParseText(text, (VisualBasicParseOptions)a.ParseOptions, f.Path);
        }).ToList();
        var references = new List<MetadataReference>();
        foreach (var r in a.MetadataReferences)
        {
            var name = System.IO.Path.GetFileNameWithoutExtension(r.Reference);
            var other = projects.Find(p => p.Name == name && p.Arguments != null && p != project);
            if (other != null && other.Arguments.GetType() == a.GetType()) references.Add(Compile(other).ToMetadataReference(r.Properties.Aliases));
            else if (other != null)
            {
                // A project in the other language is only visible as metadata, see Declared().
                using var image = new MemoryStream();
                var made = Compile(other).Emit(image, options: new(metadataOnly: true));
                if (made.Success) references.Add(MetadataReference.CreateFromImage(image.ToArray()));
                else Console.Error.WriteLine($"{project.Name}: no metadata of {name}, {made.Diagnostics.First(d => d.Severity == DiagnosticSeverity.Error)}");
            }
            else if (File.Exists(r.Reference)) references.Add(MetadataReference.CreateFromFile(r.Reference, r.Properties));
        }
        // Friend assemblies need the real key.
        var options = a.CompilationOptions.WithStrongNameProvider(new DesktopStrongNameProvider(a.KeyFileSearchPaths));
        return project.Compilation = a is CSharpCommandLineArguments
            ? CSharpCompilation.Create(project.Name, trees, references, (CSharpCompilationOptions)options)
            : VisualBasicCompilation.Create(project.Name, trees, references, (VisualBasicCompilationOptions)options);
    }

    /// Files as the disk spells them. A project can use other letter cases.
    static readonly Lazy<Dictionary<string, string>> spelled = new(() => Directory
        .EnumerateFiles(root, "*", SearchOption.AllDirectories).Where(f => f.EndsWith(".vb") || f.EndsWith(".cs"))
        .Select(f => System.IO.Path.GetRelativePath(root, f).Replace('\\', '/'))
        .GroupBy(f => f, StringComparer.OrdinalIgnoreCase).ToDictionary(g => g.Key, g => g.First(), StringComparer.OrdinalIgnoreCase));

    /// Path inside the checkout, or null for generated and foreign files.
    static string Local(string path)
    {
        if (path == "") return null;
        var local = System.IO.Path.GetRelativePath(root, path).Replace('\\', '/');
        return local.StartsWith("..") || System.IO.Path.IsPathRooted(local) || local.Split('/').Contains("obj") ? null : spelled.Value.GetValueOrDefault(local, local);
    }

    static (string, int, int)? Place(SyntaxTree tree, int position)
    {
        var at = tree.GetLineSpan(new(position, 0)).StartLinePosition;
        return Local(tree.FilePath) is string path ? (path, at.Line + 1, at.Character) : null;
    }

    static ISymbol Original(ISymbol s) => s switch
    {
        IMethodSymbol { ReducedFrom: IMethodSymbol m } => m.OriginalDefinition,
        IAliasSymbol a => Original(a.Target),
        // `Main.Show()` of VB.NET, where `Main` is a form, and `My.Application`.
        IPropertySymbol { ContainingType.Name: "MyForms" or "MyProject" } p => p.Type.OriginalDefinition,
        _ => s?.OriginalDefinition,
    };

    /// The source symbol behind one that was read from the metadata of another project here.
    static ISymbol Declared(ISymbol symbol)
    {
        if (symbol.ContainingAssembly is not { } own || symbol.Locations.Any(l => l.IsInSource)) return symbol;
        var project = projects.Find(p => p.Compilation != null && p.Name == own.Name);
        return project != null && DocumentationCommentId.CreateDeclarationId(symbol) is string id
            ? DocumentationCommentId.GetFirstSymbolForDeclarationId(id, project.Compilation) ?? symbol : symbol;
    }

    static IEnumerable<(string, int, int)> Definitions(ISymbol symbol)
    {
        symbol = Declared(symbol);
        IEnumerable<ISymbol> parts = symbol is IMethodSymbol m
            ? [m, m.PartialDefinitionPart, m.PartialImplementationPart] : [symbol];
        foreach (var part in parts.Where(p => p != null))
        {
            if (part.IsImplicitlyDeclared) continue;
            var places = part is INamespaceSymbol
                ? part.DeclaringSyntaxReferences.Select(r => (r.SyntaxTree, r.GetSyntax()))
                    .Select(r => (r.SyntaxTree, r.Item2 switch
                    {
                        BaseNamespaceDeclarationSyntax n => n.Name.SpanStart,
                        VB.NamespaceBlockSyntax n => n.NamespaceStatement.Name.SpanStart,
                        VB.NamespaceStatementSyntax n => n.Name.SpanStart,
                        _ => r.Item2.SpanStart,
                    }))
                : part.Locations.Where(l => l.IsInSource).Select(l => (l.SourceTree, l.SourceSpan.Start));
            foreach (var (tree, start) in places)
                if (Place(tree, start) is (string, int, int) place) yield return place;
        }
    }

    static void Read(SyntaxTree tree, SemanticModel model)
    {
        if (Local(tree.FilePath) is not string path) return;
        var rows = new Dictionary<string, Row>();
        void Add(string kind, int position, string name, ISymbol symbol)
        {
            symbol = Original(symbol);
            if (symbol == null || Place(tree, position) is not (_, int line, int column)) return;
            var key = $"{kind} {line} {column} {name}";
            if (!rows.TryGetValue(key, out var row))
                rows[key] = row = new() { Kind = kind, Line = line, Column = column, Name = name, Symbol = $"{symbol.Kind} {symbol.ToDisplayString()}" };
            row.Definitions.UnionWith(Definitions(symbol));
        }
        // The delegate behind `handler(x)` is found through its name.
        ISymbol Called(SyntaxNode call, SyntaxNode name)
        {
            var symbol = model.GetSymbolInfo(call).Symbol;
            return symbol is null or IMethodSymbol { MethodKind: MethodKind.DelegateInvoke } ? model.GetSymbolInfo(name).Symbol ?? symbol : symbol;
        }
        foreach (var node in tree.GetRoot().DescendantNodes())
        {
            switch (node)
            {
                case InvocationExpressionSyntax call:
                    ExpressionSyntax f = call.Expression;
                    while (f is ParenthesizedExpressionSyntax inner) f = inner.Expression;
                    var name = f switch
                    {
                        MemberAccessExpressionSyntax m => m.Name,
                        MemberBindingExpressionSyntax m => m.Name,
                        SimpleNameSyntax s => s,
                        _ => null,
                    };
                    if (name != null) Add("call", call.SpanStart, name.Identifier.ValueText, Called(call, name));
                    // `a?.b()` is one conditional access. The site is the inner invocation.
                    break;
                case ObjectCreationExpressionSyntax made:
                    var type = made.Type is QualifiedNameSyntax q ? q.Right : made.Type as SimpleNameSyntax;
                    if (type != null) Add("new", made.SpanStart, type.Identifier.ValueText, model.GetSymbolInfo(type).Symbol);
                    break;
                case UsingDirectiveSyntax u when u.NamespaceOrType != null:
                    Add("import", u.SpanStart, u.NamespaceOrType.ToString(), model.GetSymbolInfo(u.NamespaceOrType).Symbol);
                    break;
                case VB.InvocationExpressionSyntax call:
                    var callee = call.Expression is VB.MemberAccessExpressionSyntax v ? v.Name : call.Expression as VB.SimpleNameSyntax;
                    if (callee != null) Add("call", call.SpanStart, callee.Identifier.ValueText, Called(call, callee));
                    break;
                case VB.ObjectCreationExpressionSyntax made:
                    var created = made.Type is VB.QualifiedNameSyntax vq ? vq.Right : made.Type as VB.SimpleNameSyntax;
                    if (created != null) Add("new", made.SpanStart, created.Identifier.ValueText, model.GetSymbolInfo(created).Symbol);
                    break;
                case VB.SimpleImportsClauseSyntax i:
                    Add("import", i.Parent.SpanStart, i.Name.ToString(), model.GetSymbolInfo(i.Name).Symbol);
                    break;
            }
            if (node is SimpleNameSyntax or VB.SimpleNameSyntax)
            {
                var token = node is SimpleNameSyntax c ? c.Identifier : ((VB.SimpleNameSyntax)node).Identifier;
                var symbol = model.GetSymbolInfo(node).Symbol;
                if (symbol is IMethodSymbol { MethodKind: MethodKind.Constructor }) symbol = symbol.ContainingType;
                Add("id", token.SpanStart, token.ValueText, symbol);
            }
        }
        lock (files)
        {
            if (!files.TryGetValue(path, out var all)) files[path] = rows;
            else foreach (var (key, row) in rows)
                if (all.TryGetValue(key, out var known)) known.Definitions.UnionWith(row.Definitions);
                else all[key] = row;
        }
    }
}
