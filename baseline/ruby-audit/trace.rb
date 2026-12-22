# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# Loaded with `ruby -r` in front of a test suite. Records which method each line of
# the project calls, and at exit what each constant in the loaded files denotes.
# Writes JSON lines to $AUDIT_OUT/<pid>.jsonl:
#   ["call", file, line, name, [file, line, name] or null, declarations it overrides]
#   ["const", file, byte offset, name, [[file, line, name]...] or null]
require "json"
require "prism"

module FreecgAudit
  ROOT = File.expand_path(ENV.fetch("AUDIT_ROOT")).downcase + "/"
  SEEN = {}
  METHOD = Kernel.instance_method(:method)
  CLASS = Kernel.instance_method(:class)
  NEW = Class.instance_method(:new)

  def self.inside(path)
    return unless path
    full = File.expand_path(path)
    full[ROOT.size..] if full.downcase.start_with?(ROOT)
  end

  PATHS = Hash.new { |known, path| known[path] = inside(path) || false }

  def self.place(method)
    file, line = method.source_location
    [file && (PATHS[file] || nil), line, method.name.to_s]
  end

  def self.call(tp)
    return TRACE.disable if Process.clock_gettime(Process::CLOCK_MONOTONIC) > STOP
    # Methods written in C have no frame of their own yet.
    frame = caller_locations(tp.event == :c_call ? 2 : 3, 1)&.first
    name = tp.callee_id
    return if tp.path.include?("rspec/mocks")
    # `initialize` runs below `new`, which has no line of its own.
    return if name == :initialize && tp.event == :call
    file = frame && PATHS[frame.path] or return
    key = [file, frame.lineno, name, tp.path, tp.lineno, tp.defined_class]
    if tp.event == :c_call
      key = [file, frame.lineno, name, name == :new ? tp.self : nil]
    end
    return if SEEN.key?(key)
    SEEN[key] = true
    target = above = nil
    if tp.event == :call
      above = []
      begin
        method = METHOD.bind_call(tp.self, tp.method_id)
        method = method.super_method while method && method.owner != tp.defined_class
        while (method = method&.super_method)
          above << place(method) if method.source_location
        end
      rescue NameError
        nil
      end
      target = [PATHS[tp.path] || nil, tp.lineno, tp.method_id.to_s]
    elsif name == :new && Class === tp.self
      ROWS << ["new", file, frame.lineno, tp.self]
      return
    end
    ROWS << ["call", file, frame.lineno, name.to_s, target, above]
  end

  ROWS = []

  # Resolves constants the way Ruby does, with the modules around them.
  class Constants < Prism::Visitor
    attr_reader :uses, :modules

    def initialize(declared)
      @nesting = []
      @declared = declared
      @uses = []
    end

    def value(node)
      case node
      when Prism::ConstantReadNode
        @nesting.reverse_each { |m| return m.const_get(node.name, false) if m.const_defined?(node.name, false) }
        (@nesting.last || Object).const_get(node.name)
      when Prism::ConstantPathNode
        node.parent ? value(node.parent).const_get(node.name) : Object.const_get(node.name)
      else raise NameError
      end
    end

    def look(node)
      found = value(node)
      @uses << [node.is_a?(Prism::ConstantPathNode) ? node.name_loc.start_offset : node.location.start_offset, node.name.to_s, found, owner(node)]
    rescue Exception
      nil
    end

    # Place of the assignment for a constant that is no module.
    def owner(node)
      if node.is_a?(Prism::ConstantPathNode)
        return (node.parent ? value(node.parent) : Object).const_source_location(node.name)
      end
      @nesting.reverse_each { |m| return m.const_source_location(node.name, false) if m.const_defined?(node.name, false) }
      (@nesting.last || Object).const_source_location(node.name)
    rescue Exception
      nil
    end

    def visit_constant_read_node(node) = look(node)

    def visit_constant_path_node(node)
      look(node)
      visit(node.parent) if node.parent
    end

    def enter(node)
      found = value(node.constant_path)
      raise NameError unless Module === found
      @declared[found] << [node.location.start_line, node.constant_path.name.to_s]
      look(node.constant_path)
      visit(node.superclass) if node.respond_to?(:superclass) && node.superclass
      @nesting.push(found)
      visit(node.body)
      @nesting.pop
    rescue NameError
      nil
    end

    def visit_class_node(node) = enter(node)
    def visit_module_node(node) = enter(node)
    def visit_singleton_class_node(node) = visit(node.body)
  end

  def self.finish
    out = File.open(File.join(ENV.fetch("AUDIT_OUT"), "#{$$}.jsonl"), "w")
    files = ($LOADED_FEATURES + [$0] + ENV.fetch("AUDIT_FILES", "").split(";")).filter_map { |f| PATHS[f] && File.expand_path(f) }.uniq
    declared = Hash.new { |h, k| h[k] = [] }.compare_by_identity
    uses = files.select { |f| File.file?(f) }.map do |file|
      places = Hash.new { |h, k| h[k] = [] }.compare_by_identity
      walk = Constants.new(places)
      Prism.parse_file(file).value.accept(walk)
      places.each { |m, rows| declared[m].concat(rows.map { |row| [PATHS[file], *row] }) }
      [PATHS[file], walk.uses]
    end
    targets = lambda do |found, name, at|
      own = [at && at[0] && (PATHS[at[0]] || nil), at && at[1], name]
      # An alias of a module can lead to the assignment or to the module.
      Module === found && declared.key?(found) ? declared[found] | (own[0] ? [own] : []) : [own]
    end
    uses.each do |file, list|
      list.each { |offset, name, found, at| out.puts JSON.generate(["const", file, offset, name, targets.(found, name, at)]) }
    end
    ROWS.each do |row|
      if row[0] == "new"
        name = Module.instance_method(:name).bind_call(row[3])
        at = name && (Object.const_source_location(name) rescue nil)
        bases = row[3].ancestors.drop(1).grep(Class).flat_map { |c| declared.key?(c) ? declared[c] : [] }
        out.puts JSON.generate([*row[0, 3], name.to_s.split("::").last.to_s, targets.(row[3], name.to_s.split("::").last.to_s, at), bases])
      else
        out.puts JSON.generate(row)
      end
    end
    out.close
  end

  # The rest of a long test runs without the trace.
  STOP = Process.clock_gettime(Process::CLOCK_MONOTONIC) + ENV.fetch("AUDIT_SECONDS", "25").to_i
  TRACE = TracePoint.new(:call, :c_call) { |tp| call(tp) }
  at_exit do
    TRACE.disable
    finish
  end
  TRACE.enable
end
