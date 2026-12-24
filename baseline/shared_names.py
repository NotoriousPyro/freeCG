# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Make a project whose files all declare the same few method names, with calls of them.

python baseline/shared_names.py DIR LANGUAGE FILES

LANGUAGE is one of the keys of TEXT. With `=` at its end the classes and functions
share their names too. Index two sizes with `large_project.py measure --phases`: the
time of the phase `resolve` should grow as the number of files does.
"""
import subprocess
import sys
from pathlib import Path

TEXT = {
    'ts': ('ts', '''import {{ Part{a} }} from '../g{ga}/part{a}';
import {{ Part{b} as Other }} from '../g{gb}/part{b}';
export interface Shape{i} {{ run(n: number): number; size(): number }}
export class Part{i} extends Part{a} implements Shape{i} {{
  other: Other = new Other();
  run(n: number): number {{ return this.size() + this.other.run(n); }}
  size(): number {{ return this.other.size() + 1; }}
  get(name: string): Other {{ return this.other; }}
  close(): void {{ this.get('x').run(1); this.other.get('y').size(); }}
}}
export function use{i}(part: Part{a}, any, list: Other[]): number {{
  const made = new Part{i}();
  made.run(1); made.get('a').get('b').close();
  part.run(2); part.size(); any.run(3); any.get('z').size();
  for (const one of list) {{ one.run(4); one.close(); }}
  list.forEach((one) => one.size());
  return made.size() + unknown.size();
}}
'''),
    'java': ('java', '''package p.g{gi};
import p.g{ga}.Part{a};
import p.g{gb}.Part{b};
import java.util.List;
public class Part{i} extends Part{a} {{
  private Part{b} other = new Part{b}();
  public int run(int n) {{ return this.size() + other.run(n); }}
  public int size() {{ return other.size() + 1; }}
  public Part{b} get(String name) {{ return other; }}
  public void close() {{ get("x").run(1); other.get("y").size(); }}
  static int use(Part{a} part, List<Part{b}> list) {{
    Part{i} made = new Part{i}();
    made.run(1); made.get("a").get("b").close();
    part.run(2); part.size(); missing.run(3); missing.get("z").size();
    for (Part{b} one : list) {{ one.run(4); one.close(); }}
    list.forEach(one -> one.size());
    var x = made.get("q"); x.size();
    return made.size();
  }}
}}
'''),
    'cs': ('cs', '''using System.Collections.Generic;
using P.G{ga};
using P.G{gb};
namespace P.G{gi} {{
public class Part{i} : Part{a} {{
  private Part{b} other = new Part{b}();
  public int Run(int n) {{ return this.Size() + other.Run(n); }}
  public int Size() {{ return other.Size() + 1; }}
  public Part{b} Get(string name) {{ return other; }}
  public void Close() {{ Get("x").Run(1); other.Get("y").Size(); }}
  static int Use(Part{a} part, List<Part{b}> list) {{
    var made = new Part{i}();
    made.Run(1); made.Get("a").Get("b").Close();
    part.Run(2); part.Size(); missing.Run(3); missing.Get("z").Size();
    foreach (var one in list) {{ one.Run(4); one.Close(); }}
    list.ForEach(one => one.Size());
    return made.Size();
  }}
}}
}}
'''),
    'py': ('py', '''from g{ga}.part{a} import Part{a}
from g{gb}.part{b} import Part{b} as Other


class Part{i}(Part{a}):
    def __init__(self):
        self.other = Other()

    def run(self, n):
        return self.size() + self.other.run(n)

    def size(self):
        return self.other.size() + 1

    def get(self, name) -> Other:
        return self.other

    def close(self):
        self.get("x").run(1)
        self.other.get("y").size()


def use{i}(part: Part{a}, any, items: list[Other]):
    made = Part{i}()
    made.run(1)
    made.get("a").get("b").close()
    part.run(2)
    part.size()
    any.run(3)
    any.get("z").size()
    for one in items:
        one.run(4)
        one.close()
    return made.size() + unknown.size()
'''),
    'cpp': ('cpp', '''#include "../g{ga}/part{a}.h"
#include "../g{gb}/part{b}.h"
#include "part{i}.h"
int Part{i}::run(int n) {{ return this->size() + other.run(n); }}
int Part{i}::size() {{ return other.size() + 1; }}
Part{b}& Part{i}::get(const char* name) {{ return other; }}
void Part{i}::close() {{ get("x").run(1); other.get("y").size(); }}
int use{i}(Part{a}& part, Part{b}* list) {{
  Part{i} made;
  made.run(1); made.get("a").get("b").close();
  part.run(2); part.size(); missing.run(3); missing.get("z").size();
  list->run(4); list->close();
  auto& x = made.get("q"); x.size();
  return made.size();
}}
'''),
}
HEADER = '''#pragma once
#include "../g{gb}/part{b}.h"
class Part{i} : public Part{a} {{
 public:
  int run(int n);
  int size();
  Part{b}& get(const char* name);
  void close();
  Part{b} other;
}};
'''
TEXT['ts='] = ('ts', '''import {{ Handler as Other, init as first }} from '../g{gb}/part{b}';
export interface Props {{ run(n: number): number; name: string }}
interface State {{ run(n: number): number; size(): number }}
export class Handler {{
  other: Other = new Other(); state: State;
  constructor(private props: Props) {{ init(1); }}
  run(n: number): number {{ return this.props.run(n) + this.state.size(); }}
  size(): number {{ return this.other.size() + 1; }}
  get(name: string): Other {{ return this.other; }}
}}
export function init(n: number, any, props: Props, handler: Handler): number {{
  function helper(x) {{ return x; }}
  const local = new Handler(props); local.run(1); local.get('a').run(2);
  props.run(3); any.run(4); handler.run(5); Handler.run(6); state.size(); helper(first(n)); setup(n); [1].forEach(init);
  document.addEventListener('x', helper); onEvent(render);
  return local.size();
}}
const render = (n) => setup(helper(n));
''')
TEXT['js='] = ('js', '''function init(n) {{ function helper(x) {{ return x; }} helper(n); setup(n); other.run(n); on(setup); return handler.size(); }}
function setup(n) {{ init(n); part{b}(n); missing(n); }}
function part{i}(n) {{ return init(n); }}
class Handler {{ run(n) {{ return this.size() + handler.run(n); }} size() {{ return init(1); }} }}
var handler = new Handler(); handler.run(1); Handler.size();
''')
TEXT['java='] = ('java', '''package p.g{gi}.q{i};
import p.g{gb}.q{b}.Other;
public class Handler {{ int run(int n) {{ return size() + new Other().run(n); }} int size() {{ return 1; }}
  static int init(Handler h, Object o) {{ h.run(1); helper.run(2); return new Handler().size(); }} }}
class Helper {{ int run(int n) {{ return new Handler().run(n); }} }}
''')
TEXT['cs='] = ('cs', '''namespace P.Q{i} {{
public interface IPart {{ int Run(int n); }}
public class Handler : IPart {{ public int Run(int n) {{ return Size() + new Handler().Run(n); }} public int Size() {{ return 1; }}
  static int Init(Handler h, IPart o) {{ h.Run(1); o.Run(3); helper.Run(2); return new P.Q{b}.Handler().Size(); }} }}
public static class Extensions {{ public static int Twice(this Handler h) {{ return h.Run(2); }} public static int Use(Handler h) {{ return h.Twice(); }} }}
}}
''')
TEXT['py='] = ('py', '''from g{gb}.part{b} import Handler as Other, init as first

def init(n, any, handler):
    def helper(x):
        return x
    any.run(1); handler.size(); helper(n); first(n); missing.run(2); setup(n)
    return Handler().run(n)

class Handler:
    def run(self, n):
        return self.size() + Other().run(n) + init(n, 1, 2)
    def size(self):
        return 1
''')
TEXT['go'] = ('go', '''package g{gi}
type Part{i} struct {{ other *Part{b} }}
func (p *Part{i}) Run(n int) int {{ return p.Size() + p.other.Run(n) }}
func (p *Part{i}) Size() int {{ return 1 }}
func (p *Part{i}) Get(name string) *Part{b} {{ return p.other }}
func use{i}(part *Part{b}, any Runner) int {{ made := &Part{i}{{}}; made.Run(1); made.Get("a").Run(2); part.Size(); any.Run(3); return made.Size() }}
''')
TEXT['php'] = ('php', '''<?php
namespace P\\G{gi};
use P\\G{gb}\\Part{b};
class Part{i} {{ private Part{b} $other;
  public function run($n) {{ return $this->size() + $this->other->run($n); }}
  public function size() {{ return 1; }}
  public function get($name): Part{b} {{ return $this->other; }}
  public static function use(Part{b} $part, $any) {{ $made = new Part{i}(); $made->run(1); $made->get('a')->run(2); $part->size(); $any->run(3); return init(1); }} }}
function init($n) {{ return $n; }}
''')
TEXT['ruby'] = ('rb', '''require_relative '../g{gb}/part{b}'
class Part{i}
  def initialize; @other = Part{b}.new; end
  def run(n); size + @other.run(n); end
  def size; 1; end
  def get(name); @other; end
  def self.use(part, any); made = Part{i}.new; made.run(1); made.get('a').run(2); part.size; any.run(3); made.size; end
end
def init(n); Part{i}.use(n, init(n)); end
''')
TEXT['ruby='] = ('rb', '''require_relative '../g{ga}/part{a}'
require_relative '../g{gb}/part{b}'
module App
  LIMIT{i} = {i}
  class Part{i} < Part{a}
    def initialize; @other = Part{b}.new; end
    def run(n); helper(n) + @other.run(LIMIT{i}) + Missing.size; end
    def size; App.setup(1); end
    def self.make; new.run(Part{b}.new.size); end
  end
  def self.setup(n); n; end
end
''')
TEXT['kt'] = ('kt', '''package p.g{gi}
import p.g{gb}.Part{b}
class Part{i}(val other: Part{b}) {{ fun run(n: Int): Int = size() + other.run(n)
  fun size(): Int = 1
  fun get(name: String): Part{b} = other }}
fun use{i}(part: Part{b}, any: Any): Int {{ val made = Part{i}(part); made.run(1); made.get("a").run(2); part.size(); any.run(3); return made.size() }}
''')
TEXT['swift'] = ('swift', '''class Part{i} {{ var other: Part{b}
  init(other: Part{b}) {{ self.other = other }}
  func run(_ n: Int) -> Int {{ return size() + other.run(n) }}
  func size() -> Int {{ return 1 }}
  func get(_ name: String) -> Part{b} {{ return other }} }}
func use{i}(part: Part{b}, any: Any) -> Int {{ let made = Part{i}(other: part); made.run(1); made.get("a").run(2); part.size(); any.run(3); return made.size() }}
''')
TEXT['rs'] = ('rs', '''use crate::g{gb}::part{b}::Part{b};
pub struct Part{i} {{ other: Part{b} }}
impl Part{i} {{ pub fn new(other: Part{b}) -> Self {{ Self {{ other }} }}
  pub fn run(&self, n: usize) -> usize {{ self.size() + self.other.run(n) }}
  pub fn size(&self) -> usize {{ 1 }}
  pub fn get(&self) -> &Part{b} {{ &self.other }} }}
pub fn init(part: Part{b}, any: &dyn Runner) -> usize {{ part.size(); any.run(3); let made = Part{i}::new(part); made.run(1); made.get().run(2); made.size() }}
''')
TEXT['dart'] = ('dart', '''import '../g{gb}/part{b}.dart';
class Part{i} {{ Part{b} other = Part{b}();
  int run(int n) {{ return size() + other.run(n); }}
  int size() {{ return 1; }}
  Part{b} get(String name) {{ return other; }} }}
int use{i}(Part{b} part, dynamic any) {{ var made = Part{i}(); made.run(1); made.get('a').run(2); part.size(); any.run(3); return made.size(); }}
''')


def make(root, language, files):
    ending, text = TEXT[language]
    count = files // 2 if language == 'cpp' else files
    for i in range(count):
        base, other = i // 2, (i * 7 + 3) % count
        names = dict(i=i, a=base, b=other, gi=i // 500, ga=base // 500, gb=other // 500)
        folder = root / f'g{i // 500}'
        folder.mkdir(parents=True, exist_ok=True)
        (folder / f'part{i}.{ending}').write_bytes(text.format(**names).encode())
        if language == 'cpp':
            (folder / f'part{i}.h').write_bytes(HEADER.format(**names).encode())
    for command in (['init', '-q'], ['add', '-A'],
                    ['-c', 'user.name=Example', '-c', 'user.email=example@example.invalid', 'commit', '-qm', 'Example']):
        subprocess.run(['git', '-c', 'core.autocrlf=false', '-c', 'gc.auto=0', *command], cwd=root, check=True)


if __name__ == '__main__':
    make(Path(sys.argv[1]), sys.argv[2], int(sys.argv[3]))
