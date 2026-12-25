#Requires -Version 7.0
<#
.SYNOPSIS
    Checks every `path:line` reference in docs/**/*.md against the working tree.

.DESCRIPTION
    Extracts `path:line`, `path:line-line` and `path:line,col` references (with or without
    backticks) from Markdown under -DocsDir, resolves each path against the repo root and against
    the doc's own directory, and verifies it two cheap ways:

      1. the line number must exist in the target file;
      2. at least one code-shaped identifier from the surrounding sentence (backticked literals,
         snake_case, CamelCase, `a::b`) must appear within +/- -Window lines of it.

    Buckets, in the order a reader should act on them:

      out-of-range        the file is shorter than the reference. Always rot.
      resolved-but-wrong  the line exists but no sentence identifier is anywhere near it. Rot until
                          proved otherwise.
      weak / unverified   the sentence has no code-shaped identifier, or only common words; the tool
                          cannot tell. Reported as a count, not a list.
      unresolved          the path is not in the tree (often an external source such as Qt) or a bare
                          name matches more than one file. Reported as a count; the full list is in
                          the -Report file only.

    **Report-only.** The unresolved bucket is large (about 1,800 on 2026-12-08) because docs cite bare
    file names such as `gpu.rs` or `Main.qml`; a name index cannot prove those wrong, and neither can
    it tell an external Qt source from a moved repo file. Do not gate on unresolved or on weak; the
    actionable gate is out-of-range + resolved-but-wrong.

    Exit code is 0 unless -Strict is given; -Strict exits 1 when out-of-range or resolved-but-wrong
    is non-zero. A full run over docs/ (228 files, ~5,300 references) takes about 9-11 s.

    This is a stale-reference alarm, not a parser: it will not tell you the reference means
    something new, only that the line it names no longer looks like what the sentence talks about.

.PARAMETER Root
    Repository root. Defaults to the parent of tools/.

.PARAMETER DocsDir
    Directory to scan, relative to Root. Default 'docs'.

.PARAMETER Report
    Write a Markdown report to this path. Default: nothing is written.

.PARAMETER WhatIf
    Print the summary and examples only; never write -Report, never exit non-zero.

.PARAMETER Strict
    Exit 1 when out-of-range + resolved-but-wrong > 0. Without it the exit code is always 0.

.PARAMETER Window
    Lines either side of the reference searched for a sentence identifier. Default 3.

.PARAMETER MaxExamples
    Examples printed per bad bucket. Default 10; the report always has all rows.

.PARAMETER Only
    Scan only docs whose repo-relative path contains one of these substrings.

.EXAMPLE
    pwsh -NoProfile -File tools/doc-refs.ps1

.EXAMPLE
    pwsh -NoProfile -File tools/doc-refs.ps1 -Only docs/ARCHITECTURE.md -Window 4

.EXAMPLE
    pwsh -NoProfile -File tools/doc-refs.ps1 -Report $env:TEMP\doc-refs.md -Strict

.NOTES
    Dependency-free PowerShell 7. Reads only; no build, no app. The repo index used to resolve bare
    file names skips lane snapshots under docs/archive/wip/w3*/ and docs/archive/wip/w4*/ and build outputs; a doc in
    those trees still resolves its own copies through the doc-relative step.
#>
[CmdletBinding()]
param(
    [string]$Root = '',
    [string]$DocsDir = 'docs',
    [string]$Report = '',
    [switch]$WhatIf,
    [switch]$Strict,
    [int]$Window = 3,
    [int]$MaxExamples = 10,
    [string[]]$Only = @()
)

$ErrorActionPreference = 'Stop'

if (-not $Root) { $Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path }
$Root = (Resolve-Path -LiteralPath $Root).Path
$DocsPath = Join-Path $Root $DocsDir
if (-not (Test-Path -LiteralPath $DocsPath)) { throw "docs directory not found: $DocsPath" }

$ExtRegex = 'rs|toml|json|jsonl|ps1|psm1|md|qml|cpp|cxx|cc|h|hpp|txt|cfg|yaml|yml|ini|bat|cmd|py|lock|wgsl|hlsl|frag|vert|rc|idl|def|asm'
$RefRegex = [regex]::new(
    '(?<![\w./\\-])(?<path>(?:\.{1,2}/)?(?:[A-Za-z0-9_.\-]+[/\\])*[A-Za-z0-9_.\-]+\.(?:' + $ExtRegex + ')):(?<start>[0-9]{1,6})(?:(?<sep>[-–,])(?<end>[0-9]{1,6}))?')

$script:FileCache = @{}
$script:DocRel = @{}
$script:FileName = @{}
$script:Suffix = @{}
$script:IndexBuilt = $false

$StopWords = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
@(
    'the', 'this', 'that', 'these', 'those', 'with', 'from', 'into', 'over', 'under', 'about',
    'above', 'below', 'after', 'before', 'around', 'within', 'between', 'because', 'since',
    'until', 'unless', 'while', 'where', 'which', 'what', 'when', 'then', 'than', 'only', 'also',
    'still', 'again', 'once', 'twice', 'every', 'never', 'always', 'other', 'both', 'each', 'more',
    'less', 'much', 'many', 'very', 'well', 'same', 'next', 'last', 'first', 'second', 'third',
    'line', 'lines', 'file', 'files', 'path', 'paths', 'page', 'see', 'note', 'test', 'tests',
    'code', 'docs', 'doc', 'read', 'said', 'says', 'used', 'uses', 'use', 'not', 'now', 'one',
    'two', 'three', 'four', 'five', 'six', 'ten', 'and', 'but', 'for', 'nor', 'yet', 'all', 'any',
    'can', 'may', 'will', 'must', 'should', 'would', 'could', 'does', 'did', 'was', 'were', 'are',
    'has', 'have', 'had', 'here', 'there', 'its', 'it''s', 'own', 'out', 'off', 'per', 'via',
    'rust', 'windows', 'nvidia', 'powershell', 'link', 'scene', 'scenes', 'clip', 'clips', 'frame',
    'frames', 'bytes', 'percent', 'true', 'false', 'none', 'some', 'most', 'app', 'tool', 'tools', 'source', 'sources', 'filter', 'filters', 'field', 'fields', 'value', 'values', 'name', 'names', 'label', 'labels', 'button', 'buttons', 'selected', 'visible', 'active', 'enabled', 'color', 'colour', 'width', 'height', 'text', 'image', 'window', 'panel', 'strip', 'row', 'rows', 'item', 'items', 'state', 'size', 'mode', 'index', 'title', 'body', 'header', 'footer', 'menu', 'tab', 'tabs', 'dock', 'docks', 'grid', 'cell', 'cells'
) | ForEach-Object { [void]$StopWords.Add($_) }

function Test-TokenWorth {
    param([string]$Token)
    if ([string]::IsNullOrWhiteSpace($Token)) { return $false }
    $t = $Token.Trim()
    if ($t.Length -lt 3 -or $t.Length -gt 90) { return $false }
    if ($t -match '^[\d\s.,%+\-–—×/x]+$') { return $false }
    if ($t -match '^\d') { return $false }
    if ($t -match '\.(?:' + $ExtRegex + ')$') { return $false }
    if ($t -match '^[^\p{L}\p{N}]+$') { return $false }
    if ($StopWords.Contains($t)) { return $false }
    # Require a shape that identifies code or a literal, not ordinary prose.
    $shaped = ($t -match '_') -or ($t -match '::') -or ($t -cmatch '[a-z][A-Z]') -or
              ($t -cmatch '^[A-Z][a-z]+[A-Z]') -or ($t -match '[\s()\[\]{}=:./\\<>-]')
    return $shaped
}

function Get-RefTokens {
    param([string]$Context, [string]$RefPath, $CodeWords)
    $tokens = [System.Collections.Generic.List[string]]::new()
    $loose = [System.Collections.Generic.List[string]]::new()
    $seen = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $seenLoose = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $refName = [IO.Path]::GetFileName($RefPath)

    foreach ($m in [regex]::Matches($Context, '`([^`]*)`')) {
        $c = $m.Groups[1].Value.Trim()
        if ([string]::IsNullOrWhiteSpace($c)) { continue }
        if ($c -match ':[0-9]') { continue }
        if ($c -match '[/\\]') { continue }
        if ($c -match '\.(?:' + $ExtRegex + ')$') { continue }
        if ($c -eq $refName) { continue }
        if (Test-TokenWorth $c) {
            if ($seen.Add($c)) { $tokens.Add($c) }
        } elseif (($c -match '^[a-z][a-z0-9_]{3,}$') -and -not $StopWords.Contains($c)) {
            # A backticked lowercase word is code in the author's own markup; treat it as strict.
            if ($seen.Add($c)) { $tokens.Add($c) }
        }
    }
    foreach ($m in [regex]::Matches($Context, '(?<![\w`])([A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*)')) {
        $c = $m.Groups[1].Value
        if ($c -eq $refName) { continue }
        if ($c -match '\.(?:' + $ExtRegex + ')$') { continue }
        if (Test-TokenWorth $c) {
            if ($seen.Add($c)) { $tokens.Add($c) }
        } elseif ($c -match '^[a-z][a-z0-9]{3,}$' -and -not $StopWords.Contains($c) -and $CodeWords.Contains($c)) {
            if ($seenLoose.Add($c)) { $loose.Add($c) }
        }
    }
    return @{ Strict = $tokens.ToArray(); Loose = $loose.ToArray() }
}

function Get-FileLines {
    param([string]$RelPath)
    if (-not $script:FileCache.ContainsKey($RelPath)) {
        $full = Join-Path $Root $RelPath
        try { $script:FileCache[$RelPath] = [IO.File]::ReadAllLines($full) }
        catch { $script:FileCache[$RelPath] = @() }
    }
    return , $script:FileCache[$RelPath]
}

function Build-RepoIndex {
    if ($script:IndexBuilt) { return }
    $skipDirs = @('.git', 'target', 'node_modules', 'build', 'dist', 'release', '.vs', '__pycache__')
    $stack = [System.Collections.Generic.Stack[string]]::new()
    $stack.Push($Root)
    while ($stack.Count -gt 0) {
        $dir = $stack.Pop()
        try { $entries = [IO.Directory]::EnumerateFileSystemEntries($dir) } catch { continue }
        foreach ($entry in $entries) {
            $name = [IO.Path]::GetFileName($entry)
            if ([IO.Directory]::Exists($entry)) {
                if ($skipDirs -contains $name) { continue }
                if ($name -like 'build-*' -or $name -like 'dist-*' -or $name -like 'verify-*') { continue }
                $stack.Push($entry)
                continue
            }
            $rel = ([IO.Path]::GetRelativePath($Root, $entry) -replace '\\', '/')
            # Lane snapshots under docs/wip hold copies, not sources; a doc in that tree still
            # resolves its own copies through the doc-relative step.
            if ($rel -like 'docs/archive/wip/w3*' -or $rel -like 'docs/archive/wip/w4*') { continue }
            $leaf = [IO.Path]::GetFileName($rel)
            if (-not $script:FileName.ContainsKey($leaf)) {
                $script:FileName[$leaf] = [System.Collections.Generic.List[string]]::new()
            }
            $script:FileName[$leaf].Add($rel)
            $parts = $rel -split '/'
            for ($n = 2; $n -le [Math]::Min(3, $parts.Count); $n++) {
                $suffix = ($parts[($parts.Count - $n)..($parts.Count - 1)] -join '/')
                if (-not $script:Suffix.ContainsKey($suffix)) {
                    $script:Suffix[$suffix] = [System.Collections.Generic.List[string]]::new()
                }
                if (-not $script:Suffix[$suffix].Contains($rel)) { $script:Suffix[$suffix].Add($rel) }
            }
        }
    }
    $script:IndexBuilt = $true
}

function Resolve-DocRef {
    param([string]$DocRel, [string]$RefPath)
    $norm = ($RefPath -replace '\\', '/')
    if ($norm.StartsWith('./')) { $norm = $norm.Substring(2) }

    if (Test-Path -LiteralPath (Join-Path $Root $norm) -PathType Leaf) {
        return @{ Rel = $norm; How = 'root' }
    }
    $docDir = Split-Path -Parent $DocRel
    if ($docDir) {
        $joined = "$docDir/$norm" -replace '/\./', '/'
        $segments = [System.Collections.Generic.List[string]]::new()
        foreach ($s in ($joined -split '/')) {
            if ($s -eq '' -or $s -eq '.') { continue }
            if ($s -eq '..') { if ($segments.Count) { $segments.RemoveAt($segments.Count - 1) }; continue }
            $segments.Add($s)
        }
        $rel = $segments -join '/'
        if ($rel -and (Test-Path -LiteralPath (Join-Path $Root $rel) -PathType Leaf)) {
            return @{ Rel = $rel; How = 'doc' }
        }
    }

    Build-RepoIndex
    $suffix = ($norm -split '/')[-1]
    $candidates = @()
    if ($norm -match '/' -and $script:Suffix.ContainsKey($norm)) {
        $candidates = @($script:Suffix[$norm])
    }
    if ($candidates.Count -eq 0 -and $script:FileName.ContainsKey($suffix)) {
        $candidates = @($script:FileName[$suffix])
    }
    if ($candidates.Count -eq 0 -and $norm -match '/') {
        $lastTwo = (($norm -split '/') | Select-Object -Last 2) -join '/'
        if ($script:Suffix.ContainsKey($lastTwo)) { $candidates = @($script:Suffix[$lastTwo]) }
    }
    # A bare name that also exists in docs/ is almost always a source copy from a shell or
    # crates/; prefer the non-docs candidate when exactly one exists.
    if ($candidates.Count -gt 1) {
        $nonDocs = @($candidates | Where-Object { $_ -notlike 'docs/*' })
        if ($nonDocs.Count -ge 1) { $candidates = $nonDocs }
    }
    if ($candidates.Count -eq 1) { return @{ Rel = $candidates[0]; How = 'suffix' } }
    if ($candidates.Count -gt 1) {
        return @{ Rel = ''; How = 'ambiguous'; Candidates = $candidates | Select-Object -First 3 }
    }
    return @{ Rel = ''; How = 'missing'; Candidates = @() }
}

function Get-Context {
    param([string[]]$Lines, [int]$LineIndex)
    $line = $Lines[$LineIndex]
    if ($line.TrimStart().StartsWith('|')) { return $line }
    $parts = [System.Collections.Generic.List[string]]::new()
    $parts.Add($line)
    for ($d = 1; $d -le 2; $d++) {
        $j = $LineIndex - $d
        if ($j -lt 0) { break }
        $t = $Lines[$j]
        if ([string]::IsNullOrWhiteSpace($t)) { break }
        $t = $t.TrimStart()
        if ($t.StartsWith('#') -or $t.StartsWith('|') -or $t.StartsWith('```')) { break }
        $parts.Insert(0, $t)
    }
    for ($d = 1; $d -le 2; $d++) {
        $j = $LineIndex + $d
        if ($j -ge $Lines.Count) { break }
        $t = $Lines[$j]
        if ([string]::IsNullOrWhiteSpace($t)) { break }
        $t = $t.TrimStart()
        if ($t.StartsWith('#') -or $t.StartsWith('|') -or $t.StartsWith('```')) { break }
        $parts.Add($t)
    }
    return ($parts -join ' ')
}

function Shorten {
    param([string]$Text, [int]$Max = 120)
    if ($null -eq $Text) { return '' }
    $t = ($Text -replace '\s+', ' ').Trim()
    if ($t.Length -le $Max) { return $t }
    return $t.Substring(0, $Max - 1) + '…'
}

$sw = [Diagnostics.Stopwatch]::StartNew()
$docFiles = @(Get-ChildItem -LiteralPath $DocsPath -Recurse -File -Filter '*.md' | Sort-Object FullName)
if ($Only.Count -gt 0) {
    $docFiles = @($docFiles | Where-Object {
            $rel = ([IO.Path]::GetRelativePath($Root, $_.FullName) -replace '\\', '/')
            @($Only | Where-Object { $rel -like "*$_*" }).Count -gt 0
        })
}

$results = [System.Collections.Generic.List[object]]::new()
$conventions = [ordered]@{}

foreach ($doc in $docFiles) {
    $docRel = ([IO.Path]::GetRelativePath($Root, $doc.FullName) -replace '\\', '/')
    $lines = [IO.File]::ReadAllLines($doc.FullName)
    $codeWords = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($span in [regex]::Matches(($lines -join "`n"), '`([^`]*)`')) {
        $c = $span.Groups[1].Value.Trim()
        if ($c -match '^[a-z][a-z0-9_]{3,}$') { [void]$codeWords.Add($c) }
    }
    $seenKeys = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $conventions[$docRel] = [ordered]@{ root = 0; doc = 0; suffix = 0 }

    for ($i = 0; $i -lt $lines.Count; $i++) {
        $line = $lines[$i]
        $matches = [System.Collections.Generic.List[object]]::new()

        $spans = [regex]::Matches($line, '`([^`]*)`')
        foreach ($span in $spans) {
            foreach ($m in $RefRegex.Matches($span.Groups[1].Value)) {
                $matches.Add([pscustomobject]@{ M = $m; Index = $span.Index + 1 + $m.Index })
            }
        }
        $masked = $line.ToCharArray()
        foreach ($span in $spans) {
            for ($k = $span.Index; $k -lt $span.Index + $span.Length; $k++) { $masked[$k] = ' ' }
        }
        foreach ($m in $RefRegex.Matches((-join $masked))) {
            $matches.Add([pscustomobject]@{ M = $m; Index = $m.Index })
        }
        if ($matches.Count -eq 0) { continue }

        $context = Get-Context -Lines $lines -LineIndex $i

        foreach ($item in $matches) {
            $m = $item.M
            $refPath = $m.Groups['path'].Value -replace '\\', '/'
            $start = [int]$m.Groups['start'].Value
            $end = if ($m.Groups['end'].Success) { [int]$m.Groups['end'].Value } else { $null }
            $endText = if ($null -ne $end) { "$($m.Groups['sep'].Value)$end" } else { '' }
            $refText = "$refPath`:$start$endText"
            $key = "$refPath|$start|$end|$($item.Index)"
            if (-not $seenKeys.Add($key)) { continue }

            $resolved = Resolve-DocRef -DocRel $docRel -RefPath $refPath
            $row = [pscustomobject]@{
                Doc      = $docRel
                DocLine  = $i + 1
                Ref      = $refText
                Path     = $refPath
                Start    = $start
                End      = $end
                Resolved = $resolved.Rel
                How      = $resolved.How
                Total    = 0
                Bucket   = 'OK'
                Reason   = ''
                Tokens   = 0
                TokenSample = ''
                Hit      = ''
                Actual   = ''
            }

            $tokenSet = Get-RefTokens -Context $context -RefPath $refPath -CodeWords $codeWords
            $tokens = @($tokenSet.Strict)
            $loose = @($tokenSet.Loose)
            $row.Tokens = $tokens.Count
            $row.TokenSample = ((@($tokens) | Select-Object -First 10) -join ' | ')

            if ($resolved.How -eq 'root' -or $resolved.How -eq 'doc' -or $resolved.How -eq 'suffix') {
                $conventions[$docRel][$resolved.How]++
                $target = Get-FileLines -RelPath $resolved.Rel
                $row.Total = $target.Count
                $limit = if ($null -ne $end) { $end } else { $start }
                if ($start -lt 1 -or $limit -gt $target.Count) {
                    $row.Bucket = 'out-of-range'
                    $row.Reason = 'file has {0} line(s)' -f $target.Count
                    $row.Actual = "EOF at $($target.Count)"
                } elseif ($tokens.Count -eq 0) {
                    # No code-shaped identifier in the sentence: the tool cannot judge this one.
                    $row.Bucket = 'weak'
                    $row.Reason = if ($loose.Count -gt 0) { 'only common words in the sentence' } else { 'no identifier in the sentence' }
                } else {
                    $from = [Math]::Max(1, $start - $Window)
                    $to = [Math]::Min($target.Count, $limit + $Window)
                    $windowText = ($target[($from - 1)..($to - 1)] -join "`n")
                    $hit = ''
                    foreach ($t in $tokens) {
                        if ($windowText.Contains($t)) { $hit = $t; break }
                    }
                    if ($hit) {
                        $row.Hit = $hit
                    } else {
                        $row.Bucket = 'wrong'
                        $near = 0
                        $nearTok = ''
                        $targetText = $target -join "`n"
                        foreach ($t in $tokens) {
                            $at = $targetText.IndexOf($t, [StringComparison]::Ordinal)
                            if ($at -ge 0) { $near = ($targetText.Substring(0, $at).Split("`n").Count); $nearTok = $t; break }
                        }
                        $row.Reason = if ($near -gt 0) { 'no sentence identifier in lines {0}-{1}; nearest {2} at line {3}' -f $from, $to, $nearTok, $near } else { 'no sentence identifier in lines {0}-{1}; token not in the file' -f $from, $to }
                        $row.Actual = Shorten $target[$start - 1]
                    }
                }
            } else {
                $row.Bucket = 'unresolved'
                if ($resolved.How -eq 'ambiguous') {
                    $row.Reason = 'ambiguous path ({0} candidates)' -f @($resolved.Candidates).Count
                    $row.Actual = ($resolved.Candidates -join ' | ')
                } else {
                    $row.Reason = 'path not found'
                    $row.Actual = '(no such file)'
                }
            }

            $results.Add($row)
        }
    }
}

$sw.Stop()

$ok = @($results | Where-Object Bucket -EQ 'OK')
$oor = @($results | Where-Object Bucket -EQ 'out-of-range')
$wrong = @($results | Where-Object Bucket -EQ 'wrong')
$weak = @($results | Where-Object Bucket -EQ 'weak')
$weakNoId = @($weak | Where-Object { $_.Reason -eq 'no identifier in the sentence' })
$unresolved = @($results | Where-Object Bucket -EQ 'unresolved')
$noPath = @($unresolved | Where-Object { $_.Reason -eq 'path not found' })
$ambig = @($unresolved | Where-Object { $_.Reason -like 'ambiguous*' })

Write-Host ''
Write-Host ('doc-refs: {0} reference(s) in {1} doc(s) - {2:N2} s' -f $results.Count, $docFiles.Count, $sw.Elapsed.TotalSeconds)
Write-Host ('  OK                    {0,5}   (an identifier from the sentence is at the line)' -f $ok.Count)
Write-Host ('  out-of-range          {0,5}   (file shorter than the reference - always rot)' -f $oor.Count)
Write-Host ('  resolved-but-wrong    {0,5}   (line exists, sentence identifier is not near it)' -f $wrong.Count)
Write-Host ('  weak / unverified     {0,5}   (count only: {1} no identifier, {2} only common words)' -f $weak.Count, $weakNoId.Count, ($weak.Count - $weakNoId.Count))
Write-Host ('  unresolved            {0,5}   (count only: {1} path not found, {2} ambiguous)' -f $unresolved.Count, $noPath.Count, $ambig.Count)
$rootN = 0; $docN = 0; $suffixN = 0
foreach ($docRel in $conventions.Keys) { $rootN += $conventions[$docRel].root; $docN += $conventions[$docRel].doc; $suffixN += $conventions[$docRel].suffix }
Write-Host ('  paths: {0} root-relative, {1} doc-relative, {2} resolved by name (per-doc table in -Report)' -f $rootN, $docN, $suffixN)

foreach ($bucket in @('out-of-range', 'wrong')) {
    $bad = @($results | Where-Object Bucket -EQ $bucket)
    if ($bad.Count -eq 0) { continue }
    Write-Host ''
    Write-Host ("{0} ({1}):" -f $bucket, $bad.Count)
    $bad | Select-Object -First $MaxExamples | ForEach-Object {
        Write-Host ('  {0}:{1}  {2}' -f $_.Doc, $_.DocLine, $_.Ref)
        Write-Host ('      -> {0}  [{1}]  {2}' -f $(if ($_.Resolved) { $_.Resolved } else { $_.Path }), $_.Reason, $_.Actual)
        if ($_.Bucket -eq 'wrong' -and $_.TokenSample) { Write-Host ('      tokens: {0}' -f $_.TokenSample) }
    }
    if ($bad.Count -gt $MaxExamples) { Write-Host ('  ... {0} more (see -Report)' -f ($bad.Count - $MaxExamples)) }
}

$worstDocs = @($results | Where-Object { $_.Bucket -eq 'out-of-range' -or $_.Bucket -eq 'wrong' } |
        Group-Object Doc | Sort-Object Count -Descending | Select-Object -First 10)
if ($worstDocs.Count -gt 0) {
    Write-Host ''
    Write-Host 'worst docs (out-of-range + resolved-but-wrong):'
    foreach ($g in $worstDocs) { Write-Host ('  {0,5}  {1}' -f $g.Count, $g.Name) }
}

if ($Report -and -not $WhatIf) {
    $sb = [System.Text.StringBuilder]::new()
    [void]$sb.AppendLine('# doc-refs report')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine(('Generated {0:yyyy-MM-dd HH:mm:ss} from `{1}`.' -f (Get-Date), $DocsDir))
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine(('- refs: **{0}** in {1} docs ({2:N2} s)' -f $results.Count, $docFiles.Count, $sw.Elapsed.TotalSeconds))
    [void]$sb.AppendLine(('- OK: **{0}** (an identifier from the sentence is at the line)' -f $ok.Count))
    [void]$sb.AppendLine(('- out-of-range: **{0}**' -f $oor.Count))
    [void]$sb.AppendLine(('- resolved-but-wrong: **{0}**' -f $wrong.Count))
    [void]$sb.AppendLine(('- weak / unverified: **{0}** ({1} no identifier, {2} only common words; count only)' -f $weak.Count, $weakNoId.Count, ($weak.Count - $weakNoId.Count)))
    [void]$sb.AppendLine(('- unresolved: **{0}** ({1} path not found, {2} ambiguous; count only)' -f $unresolved.Count, $noPath.Count, $ambig.Count))
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('## Per-doc path convention')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('| doc | refs | root-relative | doc-relative | resolved by name |')
    [void]$sb.AppendLine('|---|---:|---:|---:|---:|')
    foreach ($docRel in $conventions.Keys) {
        $c = $conventions[$docRel]
        $n = @($results | Where-Object Doc -EQ $docRel).Count
        if ($n -eq 0) { continue }
        [void]$sb.AppendLine(('| `{0}` | {1} | {2} | {3} | {4} |' -f $docRel, $n, $c.root, $c.doc, $c.suffix))
    }
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('## out-of-range')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('| doc | ref | resolved | why | at that line |')
    [void]$sb.AppendLine('|---|---|---|---|---|')
    foreach ($r in $oor) {
        [void]$sb.AppendLine(('| `{0}:{1}` | `{2}` | `{3}` | {4} | {5} |' -f $r.Doc, $r.DocLine, $r.Ref, $r.Resolved, $r.Reason, (Shorten $r.Actual 90)))
    }
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('## resolved-but-wrong')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('| doc | ref | resolved | why | at that line |')
    [void]$sb.AppendLine('|---|---|---|---|---|')
    foreach ($r in $wrong) {
        [void]$sb.AppendLine(('| `{0}:{1}` | `{2}` | `{3}` | {4} | {5} |' -f $r.Doc, $r.DocLine, $r.Ref, $(if ($r.Resolved) { $r.Resolved } else { '-' }), $r.Reason, (Shorten $r.Actual 90)))
    }
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('## unresolved (cannot verify)')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('| doc | ref | why | what the resolver saw |')
    [void]$sb.AppendLine('|---|---|---|---|')
    foreach ($r in $unresolved) {
        [void]$sb.AppendLine(('| `{0}:{1}` | `{2}` | {3} | {4} |' -f $r.Doc, $r.DocLine, $r.Ref, $r.Reason, (Shorten $r.Actual 90)))
    }
    $dir = Split-Path -Parent $Report
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [IO.File]::WriteAllText($Report, $sb.ToString(), [Text.UTF8Encoding]::new($false))
    Write-Host ''
    Write-Host ("report: {0}" -f $Report)
}

$badCount = $oor.Count + $wrong.Count
if ($Strict -and $badCount -gt 0 -and -not $WhatIf) {
    Write-Host ''
    Write-Host ("FAIL: {0} reference(s) need attention" -f $badCount)
    exit 1
}
exit 0
