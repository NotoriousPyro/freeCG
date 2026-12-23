// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! A small version of baseline/differential.py, which uses real repositories.
mod differential;

use std::{fs, path::PathBuf};

/// Sources of several languages that refer to each other by name, import,
/// inheritance and framework convention.
const FILES: &[(&str, &str)] = &[
    ("web/src/shape.ts", "export interface Shape { area(): number }\nexport class Base {\n  size(): number { return 1; }\n  twice(): number { return this.size() * 2; }\n}\nexport function measure(s: Shape): number {\n  return s.area();\n}\n"),
    ("web/src/circle.ts", "import { Base, Shape, measure } from './shape';\nexport class Circle extends Base implements Shape {\n  area(): number { return this.size(); }\n  report(): number { return measure(this) + this.twice(); }\n}\n"),
    ("web/src/index.ts", "export * from './circle';\nimport { Circle } from './circle';\nexport function start() {\n  const c = new Circle();\n  c.report();\n  return c.area();\n}\n"),
    ("web/src/events.js", "const { start } = require('./index');\nfunction listen(bus) {\n  bus.on('ready', start);\n  bus.emit('ready');\n}\nmodule.exports = { listen };\n"),
    ("py/app/models.py", "class Model:\n    def save(self):\n        return self.check()\n    def check(self):\n        return True\n\nclass User(Model):\n    def check(self):\n        return bool(self.name)\n"),
    ("py/app/views.py", "from .models import User\nfrom app.models import Model\n\ndef create(name):\n    user = User()\n    user.save()\n    return helper(user)\n\ndef helper(item: Model):\n    return item.check()\n"),
    ("go/store/store.go", "package store\n\ntype Reader interface {\n\tRead(key string) string\n}\n\ntype Memory struct {\n\tdata map[string]string\n}\n\nfunc (m *Memory) Read(key string) string {\n\treturn m.data[key]\n}\n\nfunc Open() *Memory {\n\treturn &Memory{}\n}\n"),
    ("go/main.go", "package main\n\nimport \"example.com/go/store\"\n\nfunc load(r store.Reader) string {\n\treturn r.Read(\"a\")\n}\n\nfunc main() {\n\tm := store.Open()\n\tload(m)\n}\n"),
    ("java/src/Animal.java", "package zoo;\npublic abstract class Animal {\n  public abstract String sound();\n  public String speak() { return sound(); }\n}\n"),
    ("java/src/Dog.java", "package zoo;\npublic class Dog extends Animal {\n  public String sound() { return \"w\"; }\n  public static Dog make() { return new Dog(); }\n  void run() { make().speak(); }\n}\n"),
    ("rs/src/lib.rs", "mod inner;\npub use inner::Counter;\npub trait Tick {\n    fn tick(&mut self) -> u32;\n    fn both(&mut self) -> u32 { self.tick() + self.tick() }\n}\npub fn run() -> u32 {\n    let mut c = Counter::new();\n    c.both()\n}\n"),
    ("rs/src/inner.rs", "use crate::Tick;\npub struct Counter { n: u32 }\nimpl Counter {\n    pub fn new() -> Self { Counter { n: 0 } }\n}\nimpl Tick for Counter {\n    fn tick(&mut self) -> u32 { self.n += 1; self.n }\n}\n"),
    ("rb/lib/base.rb", "module Tools\n  class Base\n    def call\n      perform\n    end\n  end\nend\n"),
    ("rb/lib/job.rb", "require_relative 'base'\nmodule Tools\n  class Job < Base\n    def perform\n      log('x')\n    end\n    def log(text)\n      puts text\n    end\n  end\nend\n"),
    ("cs/Service.cs", "namespace App {\n  public interface IClock { int Now(); }\n  public class Clock : IClock { public int Now() { return 1; } }\n  public class Service {\n    private readonly IClock clock;\n    public Service(IClock clock) { this.clock = clock; }\n    public int Run() { return clock.Now(); }\n  }\n}\n"),
    ("c/list.h", "struct list { int size; };\nint list_size(struct list *l);\n"),
    ("c/list.c", "#include \"list.h\"\nstatic int check(struct list *l) { return l != 0; }\nint list_size(struct list *l) {\n  return check(l) ? l->size : 0;\n}\n"),
];

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_edit_gives_the_graph_of_a_fresh_index() {
    let threads: Vec<_> = (1..=3)
        .map(|seed| {
            std::thread::spawn(move || {
                let name = format!("freecg-incremental-{}-{seed}", std::process::id());
                let temp = std::env::temp_dir();
                // On macOS this folder is behind a link, which the cache refuses.
                let temp = match cfg!(windows) {
                    true => temp,
                    false => temp.canonicalize().unwrap(),
                };
                let scratch = Scratch(temp.join(name));
                let repo = scratch.0.join("repo");
                for (path, text) in FILES {
                    let path = repo.join(path);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, text).unwrap();
                }
                differential::git(&repo, &["init", "-q"], None);
                differential::git(&repo, &["add", "-A"], None);
                differential::git(&repo, &["commit", "-qm", "start"], None);
                differential::run(&repo, &scratch.0.join("work"), seed, 25, None)
            })
        })
        .collect();
    for thread in threads {
        if let Err(error) = thread.join().unwrap() {
            panic!("{error}");
        }
    }
}
