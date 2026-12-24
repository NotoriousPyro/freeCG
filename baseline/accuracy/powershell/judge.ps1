# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# What PowerShell says about the names in the scripts of a project, one JSON row each:
#     [path, line, column, name, [[path, line], ...], note]
#
#     pwsh -NoProfile -File judge.ps1 REPO OUT.jsonl GLOB...
#
# The parser of PowerShell finds the names. The files that GLOB matches are dot sourced in
# order, as the module of the project does, and Get-Command says what a command name means
# there. A function that is declared around a call, or that the script dot sources itself,
# comes first. The type inference of PowerShell gives the type of a receiver.
# Run it only in a container, because it runs the code of the project.
param([string]$Root, [string]$Out, [Parameter(ValueFromRemainingArguments)][string[]]$Load)
$Root = (Resolve-Path $Root).Path
$rows = [Collections.Generic.List[string]]::new()
$sma = [System.Management.Automation.Language.Parser]
$script:files = [ordered]@{}
$script:classes = @{}
$script:own = @{}

function Get-Short($path) { if ("$path".StartsWith("$Root/")) { "$path".Substring($Root.Length + 1) } }
function Add-Row($file, $extent, $name, $targets, $note = '') {
    $at = $extent.StartScriptPosition
    $rows.Add((ConvertTo-Json -Compress -Depth 5 @($file, $at.LineNumber, ($at.ColumnNumber - 1), $name, @($targets), $note)))
}
foreach ($path in [IO.Directory]::EnumerateFiles($Root, '*', 'AllDirectories')) {
    if ($path -match '\.(ps1|psm1|psd1)$' -and $path -notmatch '/\.git/') {
        $tokens = $errors = $null
        $text = [IO.File]::ReadAllText($path)
        $files[(Get-Short $path)] = @{ text = $text; ast = $sma::ParseInput($text, $path, [ref]$tokens, [ref]$errors) }
    }
}
$typeText = [Text.StringBuilder]::new()
foreach ($file in $files.Keys) {
    $own[$file] = @{}
    foreach ($node in $files[$file].ast.FindAll({ $args[0] -is [Management.Automation.Language.TypeDefinitionAst] }, $true)) {
        if (-not $classes[$node.Name]) { $classes[$node.Name] = [Collections.ArrayList]::new() }
        $null = $classes[$node.Name].Add(@($file, $node))
        if ($classes[$node.Name].Count -eq 1) { $null = $typeText.AppendLine($node.Extent.Text) }
    }
    foreach ($node in $files[$file].ast.FindAll({ $args[0] -is [Management.Automation.Language.FunctionDefinitionAst] -and $args[0].Parent -isnot [Management.Automation.Language.FunctionMemberAst] }, $true)) {
        $name = $node.Name -replace '^\w+:'
        $own[$file][$name] = @($own[$file][$name]) + $node -ne $null
    }
}

# Load the project as its module does.
foreach ($glob in $Load) {
    foreach ($item in (Get-ChildItem -Path (Join-Path $Root $glob) -File | Sort-Object FullName)) {
        try { . $item.FullName *> $null } catch { [Console]::Error.WriteLine("$item $_") }
    }
}
$ErrorActionPreference = 'Continue'

$script:asked = @{}
# [known, targets]
function Get-Meaning([string]$name) {
    if (-not $asked.ContainsKey($name)) {
        $found = try { Microsoft.PowerShell.Core\Get-Command -Name ([WildcardPattern]::Escape($name)) -ErrorAction Ignore | Select-Object -First 1 } catch { $null }
        for ($i = 0; $i -lt 5 -and $found.CommandType -eq 'Alias'; $i++) { $found = $found.ResolvedCommand }
        $asked[$name] = if (-not $found) { @($false, @()) }
        elseif ($found.ScriptBlock -and (Get-Short $found.ScriptBlock.File)) { @($true, @(, @((Get-Short $found.ScriptBlock.File), $found.ScriptBlock.StartPosition.StartLine))) }
        elseif ($found.ScriptBlock -and $found.CommandType -eq 'Function' -and -not $found.Module -and $PSCommandPath -eq $found.ScriptBlock.File) { @($false, @()) }
        else { @($true, @()) }
    }
    , $asked[$name]
}

# The scripts that a file dot sources by a path that can be computed without its variables.
$paths = 'join-path', 'split-path', 'resolve-path'
function Get-Target($file, $ast) {
    $folder = Split-Path (Join-Path $Root $file)
    $bad = $ast.FindAll({
            $n = $args[0]
            ($n -is [Management.Automation.Language.VariableExpressionAst] -and $n.VariablePath.UserPath -ne 'PSScriptRoot') -or
            ($n -is [Management.Automation.Language.CommandAst] -and $n.GetCommandName() -notin $paths) -or
            $n -is [Management.Automation.Language.InvokeMemberExpressionAst] }, $true)
    if ($bad) { return }
    $text = $ast.Extent.Text
    if ($ast -is [Management.Automation.Language.StringConstantExpressionAst]) { $text = "'" + $ast.Value + "'" }
    elseif ($ast -is [Management.Automation.Language.ExpandableStringExpressionAst] -and $text -notmatch '^"') { $text = "`"$text`"" }
    try { $value = & ([scriptblock]::Create($text.Replace('$PSScriptRoot', '$folder').Replace('${PSScriptRoot}', '$folder'))) } catch { return }
    $value = "$value".Replace('\', '/')
    if (-not $value.StartsWith('/')) { $value = "$folder/$value" }
    if (Test-Path -LiteralPath $value -PathType Leaf) { Get-Short (Resolve-Path -LiteralPath $value).Path }
}

$flags = [Reflection.BindingFlags]'Static,Instance,Public,NonPublic'
$infer = [psobject].Assembly.GetType('System.Management.Automation.AstTypeInference').GetMethods($flags) | Where-Object { $_.Name -eq 'InferTypeOf' -and $_.GetParameters()[1].ParameterType.Name -eq 'TypeInferenceContext' }
$context = [psobject].Assembly.GetType('System.Management.Automation.TypeInferenceContext')
$around = $context.GetProperty('CurrentTypeDefinitionAst', $flags)
$context = [Activator]::CreateInstance($context, $true)
function Get-Class([string]$name, $file) {
    $all = $classes[($name -replace '\[\]$')]
    if (-not $all) { return }
    $near = @($all | Where-Object { $_[0] -eq $file })
    if ($near) { return , $near[0] }
    if ($all.Count -eq 1) { return , $all[0] }
}
function Get-Member2($class, [string]$name, $count, $file) {
    for ($i = 0; $i -lt 8 -and $class; $i++) {
        $all = @($class[1].Members | Where-Object { $_.Name -eq $name })
        if ($null -ne $count) {
            $all = @($all | Where-Object { $_ -is [Management.Automation.Language.FunctionMemberAst] })
            if ($all.Count -gt 1) { $all = @($all | Where-Object { $_.Parameters.Count -eq $count }) }
        }
        if ($all) { return $all | ForEach-Object { , @($class[0], $_.Extent.StartLineNumber) } }
        $class = $class[1].BaseTypes | ForEach-Object { , (Get-Class $_.TypeName.Name $file) } | Select-Object -First 1
    }
}
function Get-Visible($file, $name, $ast) {
    # Functions of the file that are declared in a block around the call, or in a set up block of a test.
    $all = $own[$file][$name]
    if (-not $all) { return }
    $scopes = [Collections.Generic.HashSet[object]]::new()
    for ($up = $ast; $up; $up = $up.Parent) { $null = $scopes.Add($up) }
    $fit = foreach ($f in $all) {
        $up = $f.Parent
        while ($up -and $up -isnot [Management.Automation.Language.ScriptBlockAst]) { $up = $up.Parent }
        if ($up.Parent -is [Management.Automation.Language.ScriptBlockExpressionAst] -and $up.Parent.Parent -is [Management.Automation.Language.CommandAst] -and
            $up.Parent.Parent.GetCommandName() -in 'BeforeAll', 'BeforeEach', 'BeforeDiscovery', 'InModuleScope') {
            $up = $up.Parent.Parent
            while ($up -and $up -isnot [Management.Automation.Language.ScriptBlockAst]) { $up = $up.Parent }
        }
        if ($scopes.Contains($up)) { $f }
    }
    $before = @($fit | Where-Object { $_ })
    if ($before.Count -eq 1) { $before[0] } else { 'silent' }
}

foreach ($file in $files.Keys) {
    $entry = $files[$file]
    $sourced = @{}
    $todo = [Collections.Generic.Queue[string]]::new(); $todo.Enqueue($file); $seen = @{ $file = $true }
    while ($todo.Count) {
        $at = $todo.Dequeue()
        foreach ($command in $files[$at].ast.FindAll({ $args[0] -is [Management.Automation.Language.CommandAst] -and $args[0].InvocationOperator -eq 'Dot' }, $true)) {
            $target = Get-Target $at $command.CommandElements[0]
            if ($target -and $files[$target] -and -not $seen[$target]) {
                $seen[$target] = $true; $todo.Enqueue($target)
                foreach ($f in $files[$target].ast.FindAll({ $args[0] -is [Management.Automation.Language.FunctionDefinitionAst] }, $false)) { $sourced[$f.Name -replace '^\w+:'] = @($target, $f.Extent.StartLineNumber) }
            }
        }
    }
    $mean = {
        param($name, $ast)
        $near = Get-Visible $file $name $ast
        if ($near -is [string]) { return @($false, @()) }
        if ($near) { return @($true, @(, @($file, $near.Extent.StartLineNumber))) }
        if ($sourced[$name]) { return @($true, @(, $sourced[$name])) }
        if ($own[$file][$name]) { return @($false, @()) }
        Get-Meaning $name
    }
    foreach ($command in $entry.ast.FindAll({ $args[0] -is [Management.Automation.Language.CommandAst] }, $true)) {
        $first = $command.CommandElements[0]
        $name = $command.GetCommandName()
        $target = if ($command.InvocationOperator -ne 'Unknown' -or $name -match '[\\/]') { Get-Target $file $first }
        if ($target) { Add-Row $file $first.Extent ($target -split '/')[-1] @(, @($target, 1)) 'include'; continue }
        if (-not $name -or $name -match '[\\/]') { continue }
        $meaning = & $mean $name $command
        Add-Row $file $first.Extent $name $meaning[1] $(if (-not $meaning[0]) { 'silent' })
        # Names of commands as arguments.
        if ($name -in 'Mock', 'Should', 'Assert-MockCalled', 'Get-Command', 'Set-Alias', 'New-Alias', 'Export-ModuleMember') {
            foreach ($text in $command.CommandElements | Select-Object -Skip 1) {
                $all = if ($text -is [Management.Automation.Language.ArrayLiteralAst]) { $text.Elements } else { $text }
                foreach ($part in $all | Where-Object { $_ -is [Management.Automation.Language.StringConstantExpressionAst] }) {
                    if ($part.Value -notmatch '^[\w-]+$' -or ($name -eq 'Should' -and $command.Extent.Text -notmatch 'Invoke')) { continue }
                    $meaning = & $mean $part.Value $command
                    if ($meaning[1]) { Add-Row $file $part.Extent $part.Value $meaning[1] }
                }
            }
        }
    }
    $wide = $null
    $visit = {
        param($t, $extent)
        if ($t -is [Management.Automation.Language.ArrayTypeName]) { & $visit $t.ElementType $t.ElementType.Extent }
        elseif ($t -is [Management.Automation.Language.GenericTypeName]) { foreach ($a in $t.GenericArguments) { & $visit $a $a.Extent } }
        elseif ($t.FullName -notmatch '\.') {
            $class = Get-Class $t.Name $file
            if ($class) { Add-Row $file $extent $t.Name @(, @($class[0], $class[1].Extent.StartLineNumber)) }
            elseif (-not $classes[$t.Name] -and $t.GetReflectionType()) { Add-Row $file $extent $t.Name @() }
        }
    }
    foreach ($node in $entry.ast.FindAll({ $args[0] -is [Management.Automation.Language.TypeExpressionAst] -or $args[0] -is [Management.Automation.Language.AttributeBaseAst] }, $true)) { & $visit $node.TypeName $node.TypeName.Extent }
    foreach ($node in $entry.ast.FindAll({ $args[0] -is [Management.Automation.Language.TypeDefinitionAst] }, $true)) { foreach ($t in $node.BaseTypes) { & $visit $t.TypeName $t.TypeName.Extent } }
    if (-not $classes.Count) { continue }
    $member = { $args[0] -is [Management.Automation.Language.InvokeMemberExpressionAst] -or ($args[0] -is [Management.Automation.Language.MemberExpressionAst] -and $args[0].Static) }
    if (-not $entry.ast.Find($member, $true)) { continue }
    # Behind the file stand all classes, so that the parser binds their names.
    $wide = $sma::ParseInput($entry.text + "`n" + $typeText, [ref]$null, [ref]$null)
    foreach ($node in $wide.FindAll($member, $true)) {
        if ($node.Extent.StartOffset -ge $entry.text.Length -or $node.Member -isnot [Management.Automation.Language.StringConstantExpressionAst]) { continue }
        $name = $node.Member.Value
        $types = if ($node.Static -and $node.Expression -is [Management.Automation.Language.TypeExpressionAst]) { $node.Expression.TypeName.FullName }
        else {
            for ($up = $node; $up -and $up -isnot [Management.Automation.Language.TypeDefinitionAst]; $up = $up.Parent) { }
            $around.SetValue($context, $up)
            try { $infer.Invoke($null, @($node.Expression, $context, 0)) | ForEach-Object Name } catch { }
        }
        $types = @($types | Where-Object { $_ } | Select-Object -Unique)
        if (-not $types) { Add-Row $file $node.Member.Extent $name @() 'silent'; continue }
        $count = if ($node -is [Management.Automation.Language.InvokeMemberExpressionAst]) { @($node.Arguments | Where-Object { $_ }).Count }
        $targets = @(); $known = $false
        foreach ($type in $types) {
            $class = Get-Class $type $file
            if (-not $class) { if ($type -notin 'System.Object', 'object') { $known = $true }; continue }
            if ($name -eq 'new') { $targets += , @($class[0], $class[1].Extent.StartLineNumber); $name = $class[1].Name }
            else { foreach ($t in Get-Member2 $class $name $count $file) { $targets += , $t } }
        }
        if ($targets -or $known) { Add-Row $file $node.Member.Extent $name $targets } else { Add-Row $file $node.Member.Extent $name @() 'silent' }
    }
}
foreach ($file in $files.Keys) { $rows.Add((ConvertTo-Json -Compress @($file))) }
[IO.File]::WriteAllLines($Out, $rows)
[Console]::Error.WriteLine("$($rows.Count) rows, $($files.Count) files")
[Environment]::Exit(0)
