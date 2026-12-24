// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::uses::tests::{all, index};
use crate::value::Value;

fn links(source: &str) -> Vec<String> {
    all(&[("A.vb", source)], "A.vb")
}

/// Links of the lines from `first` on.
fn after(source: &str, first: usize) -> Vec<String> {
    let mut found = links(source);
    let line = |l: &String| l.split(' ').next().and_then(|n| n.parse::<usize>().ok());
    found.retain(|l| line(l).is_some_and(|n| n >= first));
    found.sort_by_key(|l| line(l));
    found
}

#[test]
fn names_match_in_any_case_and_types_decide_members() {
    let source = "\
Class Disk
  Sub Save()
  End Sub
End Class
Class Letter
  Sub Save()
  End Sub
End Class
Class Main
  Private box As New LETTER
  Sub Run(d As disk, other As Object, gone As Missing)
    D.save()
    Me.Box.Save()
    BOX.SAVE
    other.Save()
    gone.Save()
    Dim x = If(d, Nothing)
    x.Save()
    unknown.Save()
  End Sub
End Class
";
    assert_eq!(
        after(source, 11),
        [
            "11 Run > A.vb:Disk",
            "12 Run > A.vb:Disk::Save",
            "13 Run > A.vb:Letter::Save",
            "14 Run > A.vb:Letter::Save",
            "18 Run > A.vb:Disk::Save",
        ]
    );
}

#[test]
fn projects_give_a_root_namespace_and_imports() {
    let project = "<Project>
  <PropertyGroup><RootNamespace>Shop</RootNamespace></PropertyGroup>
  <ItemGroup><Import Include=\"Shop.Tools\" /></ItemGroup>
</Project>
";
    let tools = "\
Namespace Tools
  Public Module Text
    Function Clean() As String
    End Function
  End Module
End Namespace
Namespace Global.Other
  Public Module Far
    Function Hidden() As String
    End Function
  End Module
End Namespace
";
    let main = "\
Imports T = Shop.Tools.Text
Class Main
  Sub Run()
    Clean()
    Shop.Tools.Text.Clean()
    Tools.Clean()
    T.Clean()
    Hidden()
    Global.Other.Hidden()
  End Sub
End Class
";
    let sources = |project| {
        [
            ("a/A.vbproj", project),
            ("a/Tools.vb", tools),
            ("a/Main.vb", main),
        ]
    };
    let calls = |project| {
        let mut found = all(&sources(project), "a/Main.vb");
        found.retain(|l| l.contains("Clean") || l.contains("Hidden"));
        found
    };
    assert_eq!(
        calls(project),
        [
            "4 Run > a/Tools.vb:Tools::Text::Clean",
            "5 Run > a/Tools.vb:Tools::Text::Clean",
            "6 Run > a/Tools.vb:Tools::Text::Clean",
            "7 Run > a/Tools.vb:Tools::Text::Clean",
            "9 Run > a/Tools.vb:Tools::Far::Hidden",
        ]
    );
    // Without them, neither the import nor the full names are known.
    assert_eq!(
        calls("<Project><PropertyGroup><RootNamespace>X</RootNamespace></PropertyGroup></Project>"),
        [
            "6 Run > a/Tools.vb:Tools::Text::Clean",
            "9 Run > a/Tools.vb:Tools::Far::Hidden",
        ]
    );
}

#[test]
fn overloads_follow_the_arguments() {
    let source = "\
Class Page
End Class
Module Log
  Sub Add(a As String)
  End Sub
  Sub Add(a As Page)
  End Sub
  Sub Add(a As String, Optional b As Integer = 0, Optional c As Integer = 0)
  End Sub
  Function Names() As List(Of Page)
  End Function
  Sub Show(p As Page)
  End Sub
  Sub Run(gone As Missing)
    Add(\"x\" & 1)
    Add(New Page)
    Add(\"x\", c:=2)
    Add(Names(0))
    Add(gone.Any)
    Add(NameOf(Run))
  End Sub
End Module
";
    let mut found = links(source);
    found.retain(|l| l.contains("::Add") || l.contains("::Names"));
    // Both have the same qualified name, so their lines tell them apart.
    let files = index(&[("A.vb", source)]);
    let line_of =
        |id: &Value| super::nodes(&files["A.vb"]).find(|n| n["id"] == *id)?["startLine"].as_u64();
    let edges = super::super::resolve(&files).edges;
    let calls = edges.iter().filter(|e| e["kind"] == "calls");
    let mut lines: Vec<_> = calls
        .filter_map(|e| Some((e["line"].as_u64()?, line_of(&e["target"])?)))
        .collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [(15, 4), (16, 6), (17, 8), (18, 6), (18, 10), (20, 4)]
    );
}

#[test]
fn a_function_without_parentheses_and_its_result() {
    let source = "\
Class Node
  Function Parent() As Node
  End Function
  Function Depth() As Integer
    Depth = 1
    Dim up = Parent.Parent
    Return Depth + Depth()
  End Function
End Class
";
    assert_eq!(
        after(source, 5),
        ["6 Depth > A.vb:Node::Parent", "7 Depth > A.vb:Node::Depth",]
    );
}

#[test]
fn a_variable_can_be_named_like_its_type() {
    let source = "\
Enum State
  Off
End Enum
Class Tool
  Shared Sub Make()
  End Sub
  Sub Work()
  End Sub
End Class
Module Main
  Property Tool As Tool
  Sub Run(state As State)
    Dim off = state = State.Off
    Tool.Make()
    Tool.Work()
  End Sub
End Module
";
    assert_eq!(
        after(source, 12),
        [
            "12 Run > A.vb:State",
            "13 Run > A.vb:State",
            "14 Run > A.vb:Tool",
            "14 Run > A.vb:Tool::Make",
            "15 Run > A.vb:Tool::Work",
        ]
    );
}

#[test]
fn inherited_members_constructors_and_interfaces() {
    let source = "\
Interface IShape
  Sub Draw()
End Interface
MustInherit Class Base
  Sub New(x As Integer)
  End Sub
  Sub Clear()
  End Sub
End Class
Class Circle
  Inherits Base
  Implements IShape
  Sub New()
    MyBase.New(1)
  End Sub
  Sub Paint() Implements IShape.Draw
    MyBase.Clear()
    Dim s As IShape = New Circle
    s.Draw()
  End Sub
End Class
";
    assert_eq!(
        after(source, 14),
        [
            "14 New > A.vb:Base",
            "16 Paint > A.vb:IShape",
            "16 Paint > A.vb:IShape::Draw",
            "17 Paint > A.vb:Base::Clear",
            "18 Paint > A.vb:Circle",
            "18 Paint > A.vb:IShape",
            "19 Paint > A.vb:IShape::Draw",
        ]
    );
}

#[test]
fn blocks_lambdas_queries_and_handlers() {
    let source = "\
Class Item
  Event Changed()
  Sub Go()
  End Sub
End Class
Module Main
  Sub Tick()
  End Sub
  Sub Run(list As List(Of Item))
    With list(0)
      .Go()
    End With
    For Each i In list
      i.Go()
    Next
    list.ForEach(Sub(x) x.Go())
    Dim q = From y In list Where y IsNot Nothing Select y
    q.First().Go()
    AddHandler list(0).Changed, AddressOf Tick
    Using u As New Item()
      u.Go()
    End Using
    Dim many(3) As Item
    many(1).Go()
    i.Go()
  End Sub
End Module
";
    let go = |line: usize| format!("{line} Run > A.vb:Item::Go");
    let mut wanted: Vec<_> = [11, 14, 16, 18, 21, 24].map(go).into();
    wanted.insert(4, "19 Run > A.vb:Main::Tick".into());
    wanted.insert(5, "20 Run > A.vb:Item".into());
    wanted.insert(7, "23 Run > A.vb:Item".into());
    assert_eq!(after(source, 10), wanted);
}

#[test]
fn extension_methods_need_a_matching_receiver() {
    let source = "\
Class Page
  Sub Test()
    Twice()
  End Sub
End Class
Module Extensions
  <Extension()>
  Function Trimmed(text As String) As String
  End Function
  <Extension>
  Sub Twice(p As Page)
  End Sub
  Sub Run(s As String, p As Page, box As TextBox)
    s.Trimmed().Trimmed
    p.Twice()
    p.Trimmed()
    box.Trimmed()
    Trimmed(s)
  End Sub
End Module
";
    let mut found = links(source);
    found.retain(|l| l.contains("Trimmed") || l.contains("Twice"));
    assert_eq!(
        found,
        [
            "11 Twice > A.vb:Page",
            "14 Run > A.vb:Extensions::Trimmed",
            "15 Run > A.vb:Extensions::Twice",
            "18 Run > A.vb:Extensions::Trimmed",
            "3 Test > A.vb:Extensions::Twice",
        ]
    );
}

#[test]
fn parts_of_a_class_and_the_form_itself() {
    let sources = [
        (
            "Main.vb",
            "Class Main\n  Sub Run()\n    Build()\n    Main.Build()\n  End Sub\nEnd Class\n",
        ),
        (
            "Main.Designer.vb",
            "Partial Class Main\n  Sub Build()\n  End Sub\nEnd Class\n",
        ),
    ];
    let mut found = all(&sources, "Main.vb");
    found.retain(|l| l.contains("Build"));
    assert_eq!(
        found,
        [
            "3 Run > Main.Designer.vb:Main::Build",
            "4 Run > Main.Designer.vb:Main::Build",
        ]
    );
}

#[test]
fn imports_bind_to_the_statement_and_to_nothing_but_types() {
    let sources = [
        (
            "Main.vb",
            "Imports App.Logging\nImports System\nClass Main\nEnd Class\n",
        ),
        (
            "Log.vb",
            "Class Folder\n  Shared Property System As String\nEnd Class\n",
        ),
    ];
    let files = index(&sources);
    let edges = super::super::resolve(&files).edges;
    let found: Vec<_> = edges.iter().filter(|e| e["kind"] == "imports").collect();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["line"], 1);
}

#[test]
fn long_expressions_end() {
    let sum = vec!["F(1)"; 5_000].join(" + ");
    let source = format!(
        "Module M\nFunction F(x As Integer) As Integer\nReturn {sum}\nEnd Function\nEnd Module\n"
    );
    assert_eq!(links(&source), ["3 F > A.vb:M::F"]);
}

#[test]
fn constants_link_to_the_declarations_that_use_them_in_the_same_file() {
    let main = "\
Class Main
  Private Const Limit As Integer = 3, Other As Integer = LIMIT + 1
  Shared ReadOnly Names As String() = {\"a\"}
  ReadOnly Own As Integer = Limit
  Sub Run(d As Main)
    Dim x = limit + Me.Limit
    Dim y = Names
    ' An element of it is not linked.
    Hides(Names(0).Length)
    Dim z = Own + Far.Edge
  End Sub
  Sub Hides(limit As Integer)
    Dim names = limit
    Dim y = names
  End Sub
  Sub Foreign(limit As Far)
    Dim z = Far.Limit
  End Sub
End Class
Module Tools
  ReadOnly Kept As Integer = 1
  Function Count() As Integer
    Return Kept
  End Function
End Module
";
    let far = "\
Class Far
  Public Const Edge As Integer = 1
  Public Const Limit As Integer = 1
End Class
";
    let files = index(&[("Main.vb", main), ("Far.vb", far)]);
    let result = super::super::resolve(&files);
    let mut edges = result.edges.iter().filter(|e| e["line"].is_null());
    assert!(edges.all(|e| e["kind"] == "references" && e["metadata"]["valueRef"] == true));
    let found = super::super::uses::tests::links(&files, "Main.vb");
    let found: Vec<_> = found.iter().filter(|l| l.starts_with("null")).collect();
    assert_eq!(
        found,
        [
            "null Count > Main.vb:Tools::Kept",
            "null Other > Main.vb:Main::Limit",
            "null Own > Main.vb:Main::Limit",
            "null Run > Main.vb:Main::Limit",
            "null Run > Main.vb:Main::Names",
        ]
    );
}
