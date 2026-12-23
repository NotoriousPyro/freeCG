# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# Writes what the Elixir compiler (1.20) resolves in a project, one JSON list per line.
# judge.sh runs it, and `neutral.py elixir` reads the result.
#
#     ["module", file, line, module]
#     ["def" | "type" | "callback", file, line, module, name, arity]
#     ["behaviour", module, behaviour]
#     ["type_use" | event, file, line, column, module, name, arity]
#
# The events are those of a compilation tracer. A name that a macro made has no column.
defmodule FreeCG.Judge do
  @table :freecg_judge

  def start do
    owner = self()

    spawn(fn ->
      :ets.new(@table, [:named_table, :public, :set, write_concurrency: true])
      send(owner, :ready)
      Process.sleep(:infinity)
    end)

    receive do: (:ready -> :ok)
    Code.put_compiler_option(:parser_options, columns: true)
  end

  def trace({:on_module, bytecode, _}, env) do
    module(bytecode, env)
  end

  def trace({kind, meta, module, name, arity}, env)
      when kind in [:remote_function, :remote_macro, :imported_function, :imported_macro] and
             is_atom(module) and is_atom(name) do
    use(kind, meta, module, name, arity, env)
  end

  def trace({kind, meta, name, arity}, env) when kind in [:local_function, :local_macro] do
    use(kind, meta, env.module, name, arity, env)
  end

  def trace({:struct_expansion, meta, module, _keys}, env), do: use(:struct, meta, module, nil, nil, env)
  def trace({:alias_reference, meta, module}, env), do: use(:alias_reference, meta, module, nil, nil, env)

  def trace({kind, meta, module, _opts}, env) when kind in [:import, :require],
    do: use(kind, meta, module, nil, nil, env)

  def trace({:alias, meta, module, _as, _opts}, env), do: use(:alias, meta, module, nil, nil, env)
  def trace(_event, _env), do: :ok

  defp use(kind, meta, module, name, arity, env) do
    if is_binary(env.file) and is_atom(module) do
      put([kind, env.file, meta[:line], meta[:column], module, name, arity])
    end

    :ok
  end

  defp module(bytecode, env) do
    with {:ok, {module, [debug_info: {:debug_info_v1, _, {:elixir_v1, map, forms}}]}} <-
           :beam_lib.chunks(bytecode, [:debug_info]) do
      put([:module, env.file, line(map.anno), module])

      for {{name, arity}, _kind, meta, _clauses} <- map.definitions do
        put([:def, env.file, meta[:line], module, name, arity])
      end

      for {key, behaviour} <- map.attributes, key in [:behaviour, :behavior] do
        put([:behaviour, module, behaviour])
      end

      for form <- forms, do: form(form, module, env.file)
    end

    :ok
  end

  defp form({:attribute, at, kind, {name, body, args}}, module, file)
       when kind in [:type, :opaque, :typep, :nominal] do
    put([:type, file, line(at), module, name, length(args)])
    types(body, module, file)
  end

  defp form({:attribute, at, kind, {{name, arity}, body}}, module, file)
       when kind in [:callback, :macrocallback] do
    {name, arity} = plain(name, arity)
    put([:callback, file, line(at), module, name, arity])
    types(body, module, file)
  end

  defp form({:attribute, _, :spec, {_, body}}, module, file), do: types(body, module, file)
  defp form(_, _, _), do: :ok

  defp plain(name, arity) do
    case Atom.to_string(name) do
      "MACRO-" <> name -> {name, arity - 1}
      name -> {name, arity}
    end
  end

  defp types({:remote_type, at, [{:atom, _, other}, {:atom, _, name}, args]}, module, file) do
    put([:type_use, file, line(at), column(at), other, name, length(args)])
    types(args, module, file)
  end

  defp types({:user_type, at, name, args}, module, file) do
    put([:type_use, file, line(at), column(at), module, name, length(args)])
    types(args, module, file)
  end

  defp types(list, module, file) when is_list(list), do: Enum.each(list, &types(&1, module, file))
  defp types(tuple, module, file) when is_tuple(tuple), do: types(Tuple.to_list(tuple), module, file)
  defp types(_, _, _), do: :ok

  defp line(at), do: :erl_anno.line(at)
  defp column(at), do: if(:erl_anno.column(at) != :undefined, do: :erl_anno.column(at))
  defp put(row), do: :ets.insert(@table, {row})

  def dump(out, root) do
    rows =
      for {row} <- :ets.tab2list(@table),
          file = if(hd(row) == :behaviour, do: "", else: Enum.at(row, 1)),
          hd(row) == :behaviour or String.starts_with?(file, root <> "/"),
          not String.starts_with?(file, root <> "/deps/") do
        [json(row, root), ?\n]
      end

    File.write!(out, Enum.sort_by(rows, &IO.iodata_to_binary/1), [:append])
  end

  defp json(row, root) do
    [?[, row |> Enum.map(&value(&1, root)) |> Enum.intersperse(?,), ?]]
  end

  defp value(nil, _), do: "null"
  defp value(n, _) when is_integer(n), do: Integer.to_string(n)
  defp value(atom, root) when is_atom(atom), do: value(Atom.to_string(atom), root)

  defp value(text, root) do
    text = String.replace_prefix(text, root <> "/", "")
    text = String.replace_prefix(text, "Elixir.", "")
    text = for <<c::utf8 <- text>>, into: "", do: char(c)
    [?", text, ?"]
  end

  defp char(c) when c in [?", ?\\], do: <<?\\, c>>
  defp char(c) when c < 32, do: " "
  defp char(c), do: <<c::utf8>>
end

FreeCG.Judge.start()

root = System.fetch_env!("JUDGE_ROOT")
out = System.fetch_env!("JUDGE_OUT")

System.at_exit(fn _ -> FreeCG.Judge.dump(out, root) end)

# Compile the tests as well, but run none.
defmodule FreeCG.Judge.Tests do
  def compile do
    ExUnit.start(autorun: false)
    # Without a database it does not start, which most tests do not need to compile.
    Application.ensure_all_started(Mix.Project.config()[:app])
    Code.put_compiler_option(:tracers, [FreeCG.Judge])
    Code.put_compiler_option(:parser_options, columns: true)
    helper = Path.expand("test/test_helper.exs")
    if File.exists?(helper), do: one(helper)
    for file <- Path.wildcard(Path.expand("test/**/*_test.exs")), do: one(file)
  end

  defp one(file) do
    # A test file can bring down the process that compiles it.
    {pid, monitor} = spawn_monitor(fn -> Code.require_file(file) end)

    receive do
      {:DOWN, ^monitor, _, _, :normal} -> :ok
      {:DOWN, ^monitor, _, _, reason} -> skipped(file, Exception.format_exit(reason))
    after
      60_000 ->
        Process.exit(pid, :kill)
        skipped(file, "took too long")
    end
  end

  defp skipped(file, reason) do
    IO.puts(:stderr, "judge skipped #{file}: #{String.slice(reason, 0, 300)}")
  end
end
