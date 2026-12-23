// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::files::Files;
use crate::local::Extractor;
use crate::resolve;

fn files(sources: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let language = match path.rsplit('.').next() {
            Some("lua") => "lua",
            Some("luau") => "luau",
            _ => "json",
        };
        let file = Extractor::Native.extract_for_resolution(path, language, source);
        (path.to_string(), file.unwrap())
    };
    sources.iter().map(read).collect()
}

/// Links as `line -kind-> target:line`, with the file if it is another one.
fn links(files: &Files) -> Vec<String> {
    let find = |id: &str| {
        let nodes = files.values().flat_map(resolve::nodes);
        nodes.into_iter().find(|n| n["id"] == id).unwrap()
    };
    let edges = resolve::resolve(files).edges;
    let mut found: Vec<_> = edges
        .iter()
        .map(|e| {
            let source = find(e["source"].as_str().unwrap());
            let target = find(e["target"].as_str().unwrap());
            let text = |key: &str| target[key].as_str().unwrap().to_owned();
            let own = source["filePath"] == target["filePath"];
            let place = match target["kind"].as_str().unwrap() {
                "file" => text("filePath"),
                _ if own => format!("{}:{}", text("qualifiedName"), target["startLine"]),
                _ => format!(
                    "{} {}:{}",
                    text("filePath"),
                    text("qualifiedName"),
                    target["startLine"]
                ),
            };
            format!("{} {} {place}", e["line"], e["kind"].as_str().unwrap())
        })
        .collect();
    found.sort_by_key(|l| {
        (
            l.split(' ').next().unwrap().parse::<u32>().unwrap(),
            l.clone(),
        )
    });
    found.dedup();
    found
}

fn check(sources: &[(&str, &str)], expected: &[&str]) {
    assert_eq!(links(&files(sources)), expected);
}

#[test]
fn a_local_hides_a_name_only_in_its_block() {
    let source = "local function f() end
local function g(f) f() end
do
  local f = 1
  f()
end
f()
repeat local g = 2 until g()
for f in f() do f() end
h()
";
    check(&[("a.lua", source)], &["7 calls f:1", "9 calls f:1"]);
}

#[test]
fn a_module_is_what_the_file_returns() {
    let main = "local util = require('app.util')
local join = util.path.join
local ok, more = pcall(require, 'app.more')
util.run(join, util.run)
join()
more.go()
util.nothing()
require 'app.util'.run()
require('app.missing')
";
    let util = "local M = {}
M.path = {}
function M.run() end
function M.path.join() return M.run() end
return M
";
    let more = "return { go = function() end }";
    check(
        &[
            ("src/app/main.lua", main),
            ("src/app/util.lua", util),
            ("src/app/more/init.lua", more),
        ],
        &[
            "1 imports src/app/util.lua",
            "2 references src/app/util.lua M.path::join:4",
            "3 imports src/app/more/init.lua",
            "4 calls M::run:3",
            "4 calls src/app/util.lua M::run:3",
            "4 references src/app/util.lua M.path::join:4",
            "5 calls src/app/util.lua M.path::join:4",
            "6 calls src/app/more/init.lua go:1",
            "8 calls src/app/util.lua M::run:3",
            "8 imports src/app/util.lua",
        ],
    );
}

#[test]
fn a_class_inherits_through_its_metatable() {
    let source = "local Base = {}
Base.__index = Base
function Base.new() local self = setmetatable({}, Base); self.log = function() end; return self end
function Base:show() self:hide(); self.log() end
function Base:hide() end
local Child = setmetatable({}, { __index = Base })
Child.__index = Child
function Child.new() return setmetatable(Base.new(), Child) end
function Child:hide() self:show() end
local c = Child.new()
c:show()
c:hide()
c.log()
";
    check(
        &[("a.lua", source)],
        &[
            "4 calls Base::hide:5",
            "4 calls self::log:3",
            "8 calls Base::new:3",
            "9 calls Base::show:4",
            "10 calls Child::new:8",
            "11 calls Base::show:4",
            "12 calls Child::hide:9",
            "13 calls self::log:3",
        ],
    );
}

#[test]
fn a_class_can_be_made_by_extending_another() {
    let widget = "local Widget = {}
function Widget:extend(o)
  o = o or {}
  setmetatable(o, self)
  self.__index = self
  return o
end
function Widget:new(o)
  o = self:extend(o)
  if o.init then o:init() end
  return o
end
function Widget:paint() end
return Widget
";
    let button = "local Widget = require('ui/widget')
local Button = Widget:extend{ text = '', tap = function() end }
function Button:press() self:paint(); self.tap() end
local b = Button:new{}
b:press()
b:paint()
return Button
";
    check(
        &[("lib/ui/widget.lua", widget), ("lib/ui/button.lua", button)],
        &[
            "1 imports lib/ui/widget.lua",
            "2 calls lib/ui/widget.lua Widget::extend:2",
            "3 calls Button::tap:2",
            "3 calls lib/ui/widget.lua Widget::paint:13",
            "4 calls lib/ui/widget.lua Widget::new:8",
            "5 calls Button::press:3",
            "6 calls lib/ui/widget.lua Widget::paint:13",
            "9 calls Widget::extend:2",
        ],
    );
}

#[test]
fn annotations_give_types() {
    let source = "---@class Animal
---@field owner Person
---@field private walk async fun(dog: Dog, by?: Person)
local Animal = {}
function Animal:eat() end
---@class Dog: Animal
local Dog = {}
---@class Person
local Person = {}
function Person:greet() end

---@param dogs Dog[]
---@param by fun(dog: Dog): Person
---@return Dog? first
local function walk(dogs, by)
  for _, dog in ipairs(dogs) do dog:eat() end
  by(dogs[1]):greet()
end
walk({}, function(dog) dog:eat() end):eat()
local x = other() --[[@as Dog]]
x.owner:greet()
---@type table<string, Person>
local all = {}
all.me:greet()
---@alias Walk async fun(dog: Dog)
---@type table<string, Animal>
local more = {}
more.a = { walk = function(self) self:eat() end }
---@param f Walk
function Dog.start(name, f) end
local Kennel = Dog
Kennel.start('', function(d) d:eat() end)
";
    check(
        &[("a.lua", source)],
        &[
            "2 references Person:8",
            "3 references Dog:6",
            "3 references Person:8",
            "6 references Animal:1",
            "12 references Dog:6",
            "13 references Dog:6",
            "13 references Person:8",
            "14 references Dog:6",
            "16 calls Animal::eat:5",
            "17 calls Person::greet:10",
            "19 calls Animal::eat:5",
            "19 calls walk:15",
            "20 references Dog:6",
            "21 calls Person::greet:10",
            "22 references Person:8",
            "24 calls Person::greet:10",
            "25 references Dog:6",
            "26 references Animal:1",
            "28 calls Animal::eat:5",
            "29 references Walk:25",
            "32 calls Animal::eat:5",
            "32 calls Dog::start:30",
        ],
    );
}

#[test]
fn a_type_of_luau_decides_alone() {
    let types = "export type Cell<T> = { value: T, child: Item }
export type Item = { name: string }
return nil
";
    let main = "local Types = require('./types')
type Own = Types.Cell<string> & { extra: Own }
local Class = {}
Class.__index = Class
export type Class = typeof(setmetatable({} :: { item: Types.Item }, Class))
function Class.new(): Class return (nil :: any) :: Class end
function Class.run(self: Class, own: Own) self:stop(); own.value() end
function Class.stop(self: Class) return `{self:run(nil)} {Class.new()}` end
if local c: Class = nil then c:run() elseif const d = Class.new() then d:stop() end
local run = @native function() return if local e = Class.new() then e else nil end
run():stop()
const made = if x then Class.new() else nil
made:run()
";
    check(
        &[("a/types.luau", types), ("a/main.luau", main)],
        &[
            "1 imports a/types.luau",
            "1 references Item:2",
            "2 references Own:2",
            "2 references a/types.luau Cell:1",
            "5 references a/types.luau Item:2",
            "6 references Class:5",
            "7 calls Class::stop:8",
            "7 references Class:5",
            "7 references Own:2",
            "8 calls Class::new:6",
            "8 calls Class::run:7",
            "8 references Class:5",
            "9 calls Class::new:6",
            "9 calls Class::run:7",
            "9 calls Class::stop:8",
            "9 references Class:5",
            "10 calls Class::new:6",
            "11 calls Class::stop:8",
            "11 calls run:10",
            "12 calls Class::new:6",
            "13 calls Class::run:7",
        ],
    );
}

#[test]
fn instances_follow_folders_and_the_project_file() {
    let project = r#"{"name":"game","tree":{"$className":"DataModel",
        "ReplicatedStorage":{"Shared":{"$path":"src/shared"}},
        "ServerScriptService":{"$path":"src/server"}}}"#;
    let main = "local ReplicatedStorage = game:GetService('ReplicatedStorage')
local Shared = ReplicatedStorage:WaitForChild('Shared')
local Net = require(Shared.Net)
local Near = require(script.Parent.Near)
local Up = require(script.Parent.Parent.ReplicatedStorage.Shared.Net.Codec)
Net.send(Near(), Up.pack())
";
    check(
        &[
            ("default.project.json", project),
            ("src/server/main.server.luau", main),
            ("src/server/Near.lua", "return function() end"),
            (
                "src/shared/Net/init.luau",
                "return { send = function() end }",
            ),
            (
                "src/shared/Net/Codec.luau",
                "local C = {}\nfunction C.pack() end\nreturn C",
            ),
        ],
        &[
            "3 imports src/shared/Net/init.luau",
            "4 imports src/server/Near.lua",
            "5 imports src/shared/Net/Codec.luau",
            "6 calls src/shared/Net/Codec.luau C::pack:2",
            "6 calls src/shared/Net/init.luau send:1",
        ],
    );
}

#[test]
fn texts_use_the_aliases_of_the_folder() {
    let init = "require('./near')
require('@self/inner')
require('@pkg/tool')
require('@std/fs')
";
    let empty = "return {}";
    check(
        &[
            (
                ".luaurc",
                "{ // a comment\n \"aliases\": { \"Pkg\": \"./packages\" } }",
            ),
            (
                ".config.luau",
                "return { luau = { aliases = { std = './lib/std' } } }",
            ),
            ("app/main/init.luau", init),
            ("app/near.luau", empty),
            ("app/main/near.luau", empty),
            ("app/main/inner.luau", empty),
            ("packages/tool/init.luau", empty),
            ("lib/std/fs.luau", empty),
        ],
        &[
            "1 imports app/near.luau",
            "2 imports app/main/inner.luau",
            "3 imports packages/tool/init.luau",
            "4 imports lib/std/fs.luau",
        ],
    );
}

#[test]
fn a_global_needs_one_declaration() {
    let use_ = ("use.lua", "one()\ntwo()\nThing.go()\nprint()\n");
    let a = (
        "a.lua",
        "function one() end\nfunction two() end\nThing = {}\nfunction Thing.go() end\n",
    );
    check(
        &[use_, a, ("b.lua", "function two() end\n")],
        &["1 calls a.lua one:1", "3 calls a.lua Thing::go:4"],
    );
}

#[test]
fn a_shared_name_without_a_known_table_has_no_link() {
    let source = "local A, B = {}, {}
function A.go() end
function B.go() end
local function f(x) x.go(); unknown.go(); f(x):go() end
";
    check(&[("a.lua", source)], &["4 calls f:4"]);
}

#[test]
fn an_edit_gives_the_links_of_a_new_index() {
    let main = ("main.lua", "local lib = require('lib')\nlib.go()\n");
    let old = files(&[
        main,
        ("lib.lua", "local M = {}\nfunction M.go() end\nreturn M\n"),
    ]);
    let new = files(&[main, ("lib.lua", "\nreturn { go = function() end }\n")]);
    let first = links(&old);
    assert_eq!(first, ["1 imports lib.lua", "2 calls lib.lua M::go:2"]);
    let mut edited = old.clone();
    edited.insert("lib.lua".into(), new.get("lib.lua").unwrap().clone());
    assert_eq!(
        links(&edited),
        ["1 imports lib.lua", "2 calls lib.lua go:2"]
    );
    assert_eq!(links(&edited), links(&new));
    edited.remove("lib.lua");
    assert!(links(&edited).is_empty());
}

#[test]
fn broken_source_is_refused_or_marked() {
    let source = "local function f() end\nlocal = 5\nf()\n";
    assert!(Extractor::Native
        .extract_for_resolution("a.lua", "lua", source)
        .is_err());
    let file = Extractor::Recovering
        .extract_for_resolution("a.lua", "lua", source)
        .unwrap();
    assert!(file["degraded"].is_string());
    let found = links(&Files::from([("a.lua".to_owned(), file)]));
    assert_eq!(found, ["3 calls f:1"]);
}

#[test]
fn a_file_that_wraps_require_changes_no_other_file() {
    check(
        &[
            (
                "trace.lua",
                "local old = require\nfunction require(name) return old(name) end\n",
            ),
            (
                "shapes.lua",
                "local M = {}\nfunction M.area() end\nreturn M\n",
            ),
            (
                "main.lua",
                "local shapes = require('shapes')\nshapes.area()\n",
            ),
        ],
        &["1 imports shapes.lua", "2 calls shapes.lua M::area:2"],
    );
}

#[test]
fn an_unknown_key_of_a_record_is_no_link() {
    let source = "local t = { label = 'a', press = function() end }
local function go(key)
  local v = t[key]
  v()
end
return go
";
    check(&[("a.lua", source)], &["6 references go:2"]);
}

#[test]
fn a_type_can_name_its_metatable() {
    let source = "local stack = {}
stack.__index = stack
export type Stack<T> = setmetatable<{ items: { T } }, typeof(stack)>
function stack.push<T>(self: Stack<T>, item: T) end
local function make(): Stack<number>
	return setmetatable({ items = {} }, stack)
end
make():push(1)
";
    let found = links(&files(&[("a.luau", source)]));
    assert!(
        found.contains(&"8 calls stack::push:4".to_owned()),
        "{found:?}"
    );
}

#[test]
fn an_ancestor_can_be_the_project_itself() {
    let project = r#"{"name": "Kite", "tree": {"$className": "Folder",
        "Plugin": {"$path": "src"}, "Parts": {"Log": {"$path": "log"}}}}"#;
    let main = "local Kite = script:FindFirstAncestor('Kite')
local Log = require(Kite.Parts.Log)
Log.warn()
";
    check(
        &[
            ("default.project.json", project),
            ("log/init.lua", "return { warn = function() end }\n"),
            ("src/App/init.lua", main),
        ],
        &["2 imports log/init.lua", "3 calls log/init.lua warn:1"],
    );
}

#[test]
fn a_field_can_stand_only_in_the_constructor() {
    let source = "local parts = { tail = function() end }
local Dog = {}
Dog.__index = Dog
function Dog:wag()
  self.tail()
end
local function make(given)
  local self = given
  if not self then
    self = setmetatable({ tail = parts.tail }, Dog)
  end
  return self
end
return make
";
    let found = links(&files(&[("dog.lua", source)]));
    assert!(
        found.contains(&"5 calls parts::tail:1".to_owned()),
        "{found:?}"
    );
}

#[test]
fn a_dotted_name_can_mean_the_init_file_of_a_folder() {
    check(
        &[
            ("use.luau", "local math = require('pkg.math')\n"),
            ("src/pkg/math/init.luau", "return {}\n"),
        ],
        &["1 imports src/pkg/math/init.luau"],
    );
}
