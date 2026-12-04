# Ferrous UI visual snapshots.
#
# Capture a labelled set of shell screenshots and diff two sets pixel by pixel,
# so a UI refresh can be reviewed screen by screen instead of by memory.
#
#   capture:  copies a directory of --verify PNGs into
#             target\ui-snapshots\<label>\ and writes manifest.json (file name,
#             width, height, SHA-256, timestamp, git commit).
#   compare:  writes target\ui-snapshots\diff-<a>-<b>\ with a side-by-side
#             composite per screen, an amplified per-pixel difference image and
#             summary.csv/summary.txt. It exits non-zero when a pair is missing
#             or a screen changed beyond -Threshold.
#
# Capture (the Qt shell's evidence mode writes these screenshots first):
#   pwsh -File tools\ui-snapshot.ps1 -Label before -From ui-qt\build\verify
#   pwsh -File tools\ui-snapshot.ps1 -Label after  -From ui-qt\build\verify -Force
#
# Compare:
#   pwsh -File tools\ui-snapshot.ps1 -Compare before after
#   pwsh -File tools\ui-snapshot.ps1 -Compare before after -Threshold 0.5
#   pwsh -File tools\ui-snapshot.ps1 -Compare before after -Mask "0,0,320,40"
#   pwsh -File tools\ui-snapshot.ps1 -Compare before before       # identical
#   pwsh -File tools\ui-snapshot.ps1 -Compare before after -Force # replace diff
#
# -Mask (alias -IgnoreRegion) takes x,y,w,h or "name:x,y,w,h" and applies to
# every screen. Separate several rectangles with ";" (a rectangle itself uses
# commas) or pass a PowerShell array. It only affects the compare; the stored
# snapshots and the composite are untouched. No region is masked by default:
# the --verify
# screenshots are static evidence with no live clock/fps, so every pixel is
# compared. Mask a region only when a live element makes the comparison noisy,
# and say which region and why in the review (the diff paints it dark purple
# with a magenta outline).
#
# Verdicts:
#   identical      no pixel differs
#   colour         pixels differ but the edge map is stable: same geometry,
#                  different palette/contrast
#   layout         the changed region moved/split, the edge map shifted, or the
#                  images have different dimensions
#   missing/extra  the file exists in only one snapshot
#
# Exit codes:
#   0  every pair is identical or within -Threshold
#   1  setup/usage error (bad label/directory, unreadable image, output exists)
#   2  one or more screens changed beyond -Threshold
#   3  one or more pairs are missing/extra (no verdict can be trusted)
#
# Limits: this compares pixels, not intent. A deliberate redesign must be
# reviewed screen by screen; a change under -Threshold passes silently, and
# behaviour/accessibility can regress with identical pixels. See
# docs\VALIDATION.md ("Visual snapshots").

#Requires -Version 7.0

[CmdletBinding()]
param(
    # Capture: snapshot name. Letters, digits, dot, dash and underscore only.
    [string]$Label = "",

    # Capture: directory of screenshots (normally a --verify folder). Read-only.
    [string]$From = "",

    # Compare: switch plus two positional references (labels or directories),
    # in order: -Compare <before> <after>.
    [switch]$Compare,

    [Parameter(Position = 0)]
    [string]$Before = "",

    [Parameter(Position = 1)]
    [string]$After = "",

    # Compare: a screen fails when more than this percentage of pixels changed.
    [ValidateRange(0.0, 100.0)]
    [double]$Threshold = 0.5,

    # Compare: rectangles to ignore, as x,y,w,h (or "name:x,y,w,h").
    [Alias("IgnoreRegion")]
    [string[]]$Mask = @(),

    # Compare: multiply each channel delta by this so a small change is visible.
    [ValidateRange(1, 16)]
    [int]$Amplify = 4,

    # Replace an existing snapshot/diff directory under target\ui-snapshots.
    [switch]$Force
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$SnapshotRoot = Join-Path $RepoRoot "target\ui-snapshots"
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$ImageExtensions = @(".png", ".jpg", ".jpeg", ".bmp", ".gif")
$script:ExitStatus = 0

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Get-FullPath([string]$Path, [string]$Base = "") {
    if ([System.IO.Path]::IsPathRooted($Path)) {
        return [System.IO.Path]::GetFullPath($Path)
    }
    if (-not $Base) { $Base = (Get-Location).Path }
    return [System.IO.Path]::GetFullPath((Join-Path $Base $Path))
}

function Test-InSnapshotRoot([string]$Path) {
    $full = (Get-FullPath $Path).TrimEnd([System.IO.Path]::DirectorySeparatorChar)
    $root = (Get-FullPath $SnapshotRoot).TrimEnd([System.IO.Path]::DirectorySeparatorChar)
    return ($full.Equals($root, [System.StringComparison]::OrdinalIgnoreCase) -or
        $full.StartsWith($root + [System.IO.Path]::DirectorySeparatorChar,
            [System.StringComparison]::OrdinalIgnoreCase))
}

# Only ever delete inside target\ui-snapshots, never the root itself.
function Reset-SnapshotDir([string]$Path) {
    $full = Get-FullPath $Path
    if (-not (Test-InSnapshotRoot $full)) {
        throw "refusing to delete a directory outside target\ui-snapshots: $full"
    }
    if ($full.TrimEnd([System.IO.Path]::DirectorySeparatorChar).Equals(
            (Get-FullPath $SnapshotRoot).TrimEnd([System.IO.Path]::DirectorySeparatorChar),
            [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "refusing to delete the snapshots root: $full"
    }
    if (Test-Path -LiteralPath $full) {
        Remove-Item -LiteralPath $full -Recurse -Force
    }
    New-Item -ItemType Directory -Path $full -Force | Out-Null
    return $full
}

function Get-GitValue([string]$Arguments, [string]$Fallback = "unknown") {
    try {
        $value = & git -C $RepoRoot ($Arguments -split '\s+') 2>$null
        if ($LASTEXITCODE -eq 0 -and $value) { return ([string]$value).Trim() }
    } catch { }
    return $Fallback
}

function Get-SafeName([string]$Text, [string]$Fallback = "snapshot") {
    $safe = ($Text -replace '[^A-Za-z0-9._-]', '-').Trim('.', '-')
    if (-not $safe) { return $Fallback }
    return $safe
}

function Get-NaturalKey([string]$Text) {
    return [regex]::Replace($Text, '\d+', {
        param($match)
        return $match.Value.PadLeft(12, '0')
    })
}

function Get-TextHash([string]$Text) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($Text)
        return (([System.BitConverter]::ToString($sha.ComputeHash($bytes)) -replace '-', '').Substring(0, 8).ToLowerInvariant())
    } finally { $sha.Dispose() }
}

function Get-ImageFiles([string]$Directory) {
    return @(Get-ChildItem -LiteralPath $Directory -File -Force -ErrorAction Stop |
        Where-Object { $ImageExtensions -contains $_.Extension.ToLowerInvariant() } |
        Sort-Object { Get-NaturalKey $_.Name })
}

function Write-JsonFile([string]$Path, $Value, [int]$Depth = 100) {
    [System.IO.File]::WriteAllText($Path, ($Value | ConvertTo-Json -Depth $Depth), $Utf8NoBom)
}

function Resolve-SnapshotRef([string]$Reference) {
    if (-not $Reference) { throw "empty snapshot reference" }
    $direct = Get-FullPath $Reference
    if (Test-Path -LiteralPath $direct -PathType Container) { return $direct }
    $byLabel = Get-FullPath (Join-Path $SnapshotRoot $Reference)
    if (Test-Path -LiteralPath $byLabel -PathType Container) { return $byLabel }
    $byRepo = Get-FullPath $Reference $RepoRoot
    if (Test-Path -LiteralPath $byRepo -PathType Container) { return $byRepo }
    throw "snapshot not found: '$Reference' (looked at $direct, $byLabel and $byRepo)"
}

# x,y,w,h or "name:x,y,w,h". The name is only for the summary line.
function Convert-Mask([string]$Text, [int]$Index) {
    $name = ""
    $numbers = $Text
    $colon = $Text.IndexOf(':')
    if ($colon -ge 0) {
        $name = $Text.Substring(0, $colon).Trim()
        $numbers = $Text.Substring($colon + 1)
    }
    $parts = @($numbers -split ',' | ForEach-Object { $_.Trim() })
    if ($parts.Count -ne 4) {
        throw "invalid -Mask '$Text': use x,y,w,h or name:x,y,w,h"
    }
    $values = @()
    foreach ($part in $parts) {
        $value = 0
        if (-not [int]::TryParse($part, [Globalization.NumberStyles]::Integer, $inv, [ref]$value)) {
            throw "invalid -Mask '$Text': '$part' is not an integer"
        }
        $values += $value
    }
    if ($values[2] -le 0 -or $values[3] -le 0) {
        throw "invalid -Mask '$Text': width and height must be positive"
    }
    if (-not $name) { $name = "mask$($Index + 1)" }
    return [pscustomobject]@{
        Name   = $name
        X      = $values[0]
        Y      = $values[1]
        Width  = $values[2]
        Height = $values[3]
        Text   = ("{0}: {1},{2},{3},{4}" -f $name, $values[0], $values[1], $values[2], $values[3])
    }
}

# ---------------------------------------------------------------------------
# System.Drawing helper. LockBits + C# keeps a 1456x899 pair in the tens of
# milliseconds; a per-pixel PowerShell loop would take minutes for a full set.
# ---------------------------------------------------------------------------
try {
    Add-Type -AssemblyName System.Drawing -ErrorAction Stop
} catch {
    throw "System.Drawing is unavailable in this PowerShell: $($_.Exception.Message)"
}

$drawingDir = Split-Path -Parent ([System.Drawing.Bitmap].Assembly.Location)
$drawingRefs = @(
    Get-ChildItem -LiteralPath $drawingDir -Filter "System.Drawing*.dll" -File -ErrorAction SilentlyContinue |
        ForEach-Object { $_.FullName }
    Get-ChildItem -LiteralPath $drawingDir -Filter "System.Private.Windows*.dll" -File -ErrorAction SilentlyContinue |
        ForEach-Object { $_.FullName }
)

$drawingSource = @'
using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

public static class FerrousUiSnapshotImage
{
    public sealed class DiffStats
    {
        public int BeforeWidth;
        public int BeforeHeight;
        public int AfterWidth;
        public int AfterHeight;
        public int Width;
        public int Height;
        public long ChangedPixels;
        public long ComparedPixels;
        public double ChangedPct;
        public double MeanDelta;
        public double ChangedMeanDelta;
        public int MaxDelta;
        public double EdgeOverlap;
        public int ChangedComponents;
        public long LargestComponent;
        public double LargestFill;
        public bool SizeMismatch;
        public string Verdict;
    }

    public static int[] GetSize(string path)
    {
        using (var image = Image.FromFile(path))
        {
            return new int[] { image.Width, image.Height };
        }
    }

    private static Bitmap Load32(string path)
    {
        using (var source = new Bitmap(path))
        {
            if (source.PixelFormat == PixelFormat.Format32bppArgb)
            {
                return (Bitmap)source.Clone();
            }
            var copy = new Bitmap(source.Width, source.Height, PixelFormat.Format32bppArgb);
            using (var graphics = Graphics.FromImage(copy))
            {
                graphics.CompositingMode = CompositingMode.SourceCopy;
                graphics.InterpolationMode = InterpolationMode.NearestNeighbor;
                graphics.PixelOffsetMode = PixelOffsetMode.Half;
                graphics.DrawImage(source, new Rectangle(0, 0, source.Width, source.Height));
            }
            return copy;
        }
    }

    private static byte[] ReadPixels(Bitmap bitmap, out int stride)
    {
        var rect = new Rectangle(0, 0, bitmap.Width, bitmap.Height);
        var data = bitmap.LockBits(rect, ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
        try
        {
            stride = data.Stride;
            var bytes = new byte[stride * bitmap.Height];
            Marshal.Copy(data.Scan0, bytes, 0, bytes.Length);
            return bytes;
        }
        finally
        {
            bitmap.UnlockBits(data);
        }
    }

    // A 1-bit edge map: did this pixel differ from its right/bottom neighbour
    // by more than 24 levels of luma? Positions, not magnitudes, so a palette
    // change keeps the map and a moved widget does not.
    private static byte[] BuildEdgeMap(byte[] pixels, int width, int height, int stride)
    {
        var edges = new byte[width * height];
        for (int y = 0; y < height - 1; y++)
        {
            int row = y * stride;
            int next = row + stride;
            for (int x = 0; x < width - 1; x++)
            {
                int i = row + x * 4;
                int j = next + x * 4;
                int luma = (pixels[i + 2] * 77 + pixels[i + 1] * 150 + pixels[i] * 29) >> 8;
                int right = (pixels[i + 6] * 77 + pixels[i + 5] * 150 + pixels[i + 4] * 29) >> 8;
                int down = (pixels[j + 2] * 77 + pixels[j + 1] * 150 + pixels[j] * 29) >> 8;
                int delta = Math.Max(Math.Abs(right - luma), Math.Abs(down - luma));
                edges[y * width + x] = delta > 24 ? (byte)1 : (byte)0;
            }
        }
        return edges;
    }

    public static DiffStats Compare(
        string beforePath,
        string afterPath,
        string compositePath,
        string diffPath,
        Rectangle[] masks,
        int amplify,
        string beforeLabel,
        string afterLabel)
    {
        using (var before = Load32(beforePath))
        using (var after = Load32(afterPath))
        {
            int beforeWidth = before.Width;
            int beforeHeight = before.Height;
            int afterWidth = after.Width;
            int afterHeight = after.Height;
            int width = Math.Max(beforeWidth, afterWidth);
            int height = Math.Max(beforeHeight, afterHeight);

            int beforeStride;
            int afterStride;
            byte[] beforePixels = ReadPixels(before, out beforeStride);
            byte[] afterPixels = ReadPixels(after, out afterStride);
            byte[] beforeEdges = BuildEdgeMap(beforePixels, beforeWidth, beforeHeight, beforeStride);
            byte[] afterEdges = BuildEdgeMap(afterPixels, afterWidth, afterHeight, afterStride);

            bool[] masked = new bool[width * height];
            long compared = (long)width * height;
            if (masks != null)
            {
                foreach (Rectangle mask in masks)
                {
                    int left = Math.Max(0, mask.Left);
                    int top = Math.Max(0, mask.Top);
                    int right = Math.Min(width, mask.Right);
                    int bottom = Math.Min(height, mask.Bottom);
                    for (int y = top; y < bottom; y++)
                    {
                        int row = y * width;
                        for (int x = left; x < right; x++)
                        {
                            if (!masked[row + x])
                            {
                                masked[row + x] = true;
                                compared--;
                            }
                        }
                    }
                }
            }

            int outputStride = width * 4;
            byte[] output = new byte[outputStride * height];
            bool[] changedMask = new bool[width * height];
            long changed = 0;
            long deltaSum = 0;
            long changedDeltaSum = 0;
            long edgeUnion = 0;
            long edgeIntersection = 0;
            int maxDelta = 0;

            for (int y = 0; y < height; y++)
            {
                bool hasBeforeRow = y < beforeHeight;
                bool hasAfterRow = y < afterHeight;
                int beforeRow = y * beforeStride;
                int afterRow = y * afterStride;
                int outputRow = y * outputStride;

                for (int x = 0; x < width; x++)
                {
                    int outputIndex = outputRow + x * 4;
                    if (masked[y * width + x])
                    {
                        // Dark purple: ignored, with a magenta outline drawn later.
                        output[outputIndex] = 24;
                        output[outputIndex + 1] = 0;
                        output[outputIndex + 2] = 24;
                        output[outputIndex + 3] = 255;
                        continue;
                    }

                    bool hasBefore = hasBeforeRow && x < beforeWidth;
                    bool hasAfter = hasAfterRow && x < afterWidth;
                    if (!hasBefore || !hasAfter)
                    {
                        // A size change is a layout change over the missing area.
                        changed++;
                        changedMask[y * width + x] = true;
                        deltaSum += 255;
                        changedDeltaSum += 255;
                        edgeUnion++;
                        if (maxDelta < 255) { maxDelta = 255; }
                        output[outputIndex] = 255;       // B
                        output[outputIndex + 1] = 0;     // G
                        output[outputIndex + 2] = 0;     // R
                        output[outputIndex + 3] = 255;
                        continue;
                    }

                    int beforeIndex = beforeRow + x * 4;
                    int afterIndex = afterRow + x * 4;
                    int db = Math.Abs(beforePixels[beforeIndex] - afterPixels[afterIndex]);
                    int dg = Math.Abs(beforePixels[beforeIndex + 1] - afterPixels[afterIndex + 1]);
                    int dr = Math.Abs(beforePixels[beforeIndex + 2] - afterPixels[afterIndex + 2]);
                    int delta = Math.Max(dr, Math.Max(dg, db));

                    if (delta > 0)
                    {
                        changed++;
                        changedMask[y * width + x] = true;
                        deltaSum += delta;
                        changedDeltaSum += delta;
                        if (delta > maxDelta) { maxDelta = delta; }
                    }

                    bool beforeEdge = beforeEdges[y * beforeWidth + x] != 0;
                    bool afterEdge = afterEdges[y * afterWidth + x] != 0;
                    if (beforeEdge || afterEdge)
                    {
                        edgeUnion++;
                        if (beforeEdge && afterEdge) { edgeIntersection++; }
                    }
                    output[outputIndex] = (byte)Math.Min(255, db * amplify);
                    output[outputIndex + 1] = (byte)Math.Min(255, dg * amplify);
                    output[outputIndex + 2] = (byte)Math.Min(255, dr * amplify);
                    output[outputIndex + 3] = 255;
                }
            }

            // Connected changed regions separate a moved element (old + new area)
            // from one recoloured patch (one solid region).
            int changedComponents = 0;
            long largestComponent = 0;
            double largestFill = 0.0;
            if (changed > 0)
            {
                int[] stack = new int[(int)changed];
                int largestMinX = 0, largestMinY = 0, largestMaxX = 0, largestMaxY = 0;
                for (int start = 0; start < changedMask.Length; start++)
                {
                    if (!changedMask[start]) { continue; }
                    changedComponents++;
                    int top = 0;
                    stack[top++] = start;
                    changedMask[start] = false;
                    long count = 0;
                    int minX = width, minY = height, maxX = -1, maxY = -1;
                    while (top > 0)
                    {
                        int index = stack[--top];
                        count++;
                        int x = index % width;
                        int y = index / width;
                        if (x < minX) { minX = x; }
                        if (x > maxX) { maxX = x; }
                        if (y < minY) { minY = y; }
                        if (y > maxY) { maxY = y; }
                        if (x > 0 && changedMask[index - 1])
                        {
                            changedMask[index - 1] = false;
                            stack[top++] = index - 1;
                        }
                        if (x + 1 < width && changedMask[index + 1])
                        {
                            changedMask[index + 1] = false;
                            stack[top++] = index + 1;
                        }
                        if (y > 0 && changedMask[index - width])
                        {
                            changedMask[index - width] = false;
                            stack[top++] = index - width;
                        }
                        if (y + 1 < height && changedMask[index + width])
                        {
                            changedMask[index + width] = false;
                            stack[top++] = index + width;
                        }
                    }
                    if (count > largestComponent)
                    {
                        largestComponent = count;
                        largestMinX = minX;
                        largestMinY = minY;
                        largestMaxX = maxX;
                        largestMaxY = maxY;
                    }
                }
                if (largestComponent > 0)
                {
                    long box = (long)(largestMaxX - largestMinX + 1) * (largestMaxY - largestMinY + 1);
                    largestFill = box > 0 ? (double)largestComponent / box : 0.0;
                }
            }

            var stats = new DiffStats
            {
                BeforeWidth = beforeWidth,
                BeforeHeight = beforeHeight,
                AfterWidth = afterWidth,
                AfterHeight = afterHeight,
                Width = width,
                Height = height,
                ChangedPixels = changed,
                ComparedPixels = compared,
                MaxDelta = maxDelta,
                ChangedComponents = changedComponents,
                LargestComponent = largestComponent,
                LargestFill = largestFill,
                SizeMismatch = beforeWidth != afterWidth || beforeHeight != afterHeight
            };
            stats.ChangedPct = compared > 0 ? (double)changed * 100.0 / compared : 0.0;
            stats.MeanDelta = compared > 0 ? (double)deltaSum / compared : 0.0;
            stats.ChangedMeanDelta = changed > 0 ? (double)changedDeltaSum / changed : 0.0;
            stats.EdgeOverlap = edgeUnion > 0 ? (double)edgeIntersection / edgeUnion : 1.0;

            if (changed == 0) { stats.Verdict = "identical"; }
            else if (stats.SizeMismatch) { stats.Verdict = "layout"; }
            else if (stats.ChangedComponents > 1 && stats.LargestComponent >= changed * 0.30) { stats.Verdict = "layout"; }
            else if (stats.ChangedComponents == 1 && stats.LargestFill >= 0.50) { stats.Verdict = "colour"; }
            else if (stats.EdgeOverlap >= 0.90) { stats.Verdict = "colour"; }
            else { stats.Verdict = "layout"; }

            using (var diff = new Bitmap(width, height, PixelFormat.Format32bppArgb))
            {
                var rect = new Rectangle(0, 0, width, height);
                var data = diff.LockBits(rect, ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
                try
                {
                    // Copy row by row so a padded destination stride cannot skew it.
                    for (int y = 0; y < height; y++)
                    {
                        Marshal.Copy(output, y * outputStride, IntPtr.Add(data.Scan0, y * data.Stride), outputStride);
                    }
                }
                finally
                {
                    diff.UnlockBits(data);
                }
                if (masks != null && masks.Length > 0)
                {
                    using (var graphics = Graphics.FromImage(diff))
                    using (var pen = new Pen(Color.Magenta, 1f))
                    {
                        foreach (Rectangle mask in masks)
                        {
                            graphics.DrawRectangle(pen, mask);
                        }
                    }
                }
                diff.Save(diffPath, ImageFormat.Png);
            }

            WriteComposite(before, after, compositePath, beforeLabel, afterLabel);
            return stats;
        }
    }

    private static void WriteComposite(
        Bitmap before,
        Bitmap after,
        string path,
        string beforeLabel,
        string afterLabel)
    {
        const int labelHeight = 28;
        const int gap = 12;
        int width = before.Width + gap + after.Width;
        int height = labelHeight + Math.Max(before.Height, after.Height);
        using (var canvas = new Bitmap(width, height, PixelFormat.Format32bppArgb))
        using (var graphics = Graphics.FromImage(canvas))
        {
            graphics.Clear(Color.FromArgb(255, 28, 28, 32));
            graphics.InterpolationMode = InterpolationMode.NearestNeighbor;
            graphics.PixelOffsetMode = PixelOffsetMode.Half;
            graphics.DrawImage(before, 0, labelHeight, before.Width, before.Height);
            graphics.DrawImage(after, before.Width + gap, labelHeight, after.Width, after.Height);
            try
            {
                using (var font = new Font("Segoe UI", 12f, FontStyle.Regular, GraphicsUnit.Pixel))
                using (var brush = new SolidBrush(Color.FromArgb(255, 220, 220, 225)))
                {
                    graphics.DrawString(beforeLabel, font, brush, 8f, 7f);
                    graphics.DrawString(afterLabel, font, brush, before.Width + gap + 8f, 7f);
                }
            }
            catch
            {
                // A missing font must not stop the evidence; the images still line up.
            }
            canvas.Save(path, ImageFormat.Png);
        }
    }
}
'@

if (-not ("FerrousUiSnapshotImage" -as [type])) {
    Add-Type -TypeDefinition $drawingSource -Language CSharp -ReferencedAssemblies $drawingRefs -ErrorAction Stop
}

# ---------------------------------------------------------------------------
# Capture.
# ---------------------------------------------------------------------------
function Invoke-Capture {
    if (-not $Label) { throw "capture needs -Label <name> and -From <screenshot folder>" }
    if (-not $From) { throw "capture needs -From <screenshot folder> (for example ui-qt\build\verify)" }
    if ($Label -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$') {
        throw "invalid -Label '$Label': use 1-64 letters, digits, dot, dash or underscore, starting with a letter or digit"
    }

    $source = Get-FullPath $From $RepoRoot
    if (-not (Test-Path -LiteralPath $source -PathType Container)) {
        throw "screenshot folder not found: $source"
    }
    $destination = Get-FullPath (Join-Path $SnapshotRoot $Label)
    if ($source.TrimEnd([System.IO.Path]::DirectorySeparatorChar).Equals(
            $destination.TrimEnd([System.IO.Path]::DirectorySeparatorChar),
            [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "source and destination are the same folder: $source"
    }
    if (Test-Path -LiteralPath $destination) {
        if (-not $Force) { throw "snapshot '$Label' already exists: $destination (pass -Force to replace it)" }
        [void](Reset-SnapshotDir $destination)
    } else {
        New-Item -ItemType Directory -Path $destination -Force | Out-Null
    }

    $images = @(Get-ImageFiles $source)
    if ($images.Count -eq 0) { throw "no screenshot images in $source" }

    $capturedAt = (Get-Date).ToUniversalTime()
    $gitCommit = Get-GitValue "rev-parse --short HEAD"
    $gitBranch = Get-GitValue "rev-parse --abbrev-ref HEAD"
    $files = [System.Collections.Generic.List[object]]::new()
    $totalBytes = [long]0

    foreach ($image in $images) {
        $target = Join-Path $destination $image.Name
        Copy-Item -LiteralPath $image.FullName -Destination $target -Force
        $size = [FerrousUiSnapshotImage]::GetSize($target)
        $copy = Get-Item -LiteralPath $target
        $hash = (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash
        $totalBytes += $copy.Length
        $files.Add([ordered]@{
            name              = $copy.Name
            width             = [int]$size[0]
            height            = [int]$size[1]
            sha256            = $hash
            bytes             = $copy.Length
            timestamp         = $capturedAt.ToString("o")
            sourceModifiedUtc = $image.LastWriteTimeUtc.ToString("o")
        })
    }

    $nonImages = @(Get-ChildItem -LiteralPath $source -File -Force -ErrorAction SilentlyContinue |
        Where-Object { $ImageExtensions -notcontains $_.Extension.ToLowerInvariant() })
    if ($nonImages.Count -gt 0) {
        Write-Host ("note: ignored {0} non-image file(s) in the source folder" -f $nonImages.Count)
    }

    $manifest = [ordered]@{
        format        = "ferrous.ui-snapshot/1"
        label         = $Label
        source        = $source
        capturedAtUtc = $capturedAt.ToString("o")
        gitCommit     = $gitCommit
        gitBranch     = $gitBranch
        host          = $env:COMPUTERNAME
        imageCount    = $files.Count
        totalBytes    = $totalBytes
        files         = @($files)
    }
    $manifestPath = Join-Path $destination "manifest.json"
    Write-JsonFile $manifestPath $manifest

    Write-Step ("snapshot '{0}' captured" -f $Label)
    Write-Host ("source:   {0}" -f $source)
    Write-Host ("target:   {0}" -f $destination)
    Write-Host ("images:   {0} ({1:N1} MiB)" -f $files.Count, ($totalBytes / 1MB))
    Write-Host ("git:      {0} ({1})" -f $gitCommit, $gitBranch)
    Write-Host ("manifest: {0}" -f $manifestPath)
    $script:ExitStatus = 0
}

# ---------------------------------------------------------------------------
# Compare.
# ---------------------------------------------------------------------------
function Invoke-Compare {
    if (-not $Before -or -not $After) {
        throw "compare needs exactly two references: -Compare <before> <after>"
    }
    $beforePath = Resolve-SnapshotRef $Before
    $afterPath = Resolve-SnapshotRef $After
    $beforeName = Get-SafeName (Split-Path -Leaf $beforePath) "before"
    $afterName = Get-SafeName (Split-Path -Leaf $afterPath) "after"
    if ($beforeName -eq $afterName -and -not $beforePath.Equals($afterPath, [System.StringComparison]::OrdinalIgnoreCase)) {
        # Two different folders with the same leaf name must not share a diff folder.
        $afterName = "$afterName-$(Get-TextHash $afterPath)"
    }
    $diffName = "diff-$beforeName-$afterName"
    $diffPath = Get-FullPath (Join-Path $SnapshotRoot $diffName)

    if (Test-Path -LiteralPath $diffPath) {
        if (-not $Force) { throw "diff '$diffName' already exists: $diffPath (pass -Force to replace it)" }
        [void](Reset-SnapshotDir $diffPath)
    } else {
        New-Item -ItemType Directory -Path $diffPath -Force | Out-Null
    }

    $maskSpecs = [System.Collections.Generic.List[string]]::new()
    foreach ($entry in $Mask) {
        foreach ($piece in ($entry -split ';')) {
            $trimmed = $piece.Trim()
            if ($trimmed) { $maskSpecs.Add($trimmed) }
        }
    }
    $masks = [System.Collections.Generic.List[object]]::new()
    for ($i = 0; $i -lt $maskSpecs.Count; $i++) { $masks.Add((Convert-Mask $maskSpecs[$i] $i)) }
    $rectangles = [System.Drawing.Rectangle[]]@(
        $masks | ForEach-Object {
            [System.Drawing.Rectangle]::new($_.X, $_.Y, $_.Width, $_.Height)
        }
    )

    $beforeImages = @(Get-ImageFiles $beforePath)
    $afterImages = @(Get-ImageFiles $afterPath)
    if ($beforeImages.Count -eq 0 -and $afterImages.Count -eq 0) {
        throw "no screenshot images in either folder"
    }
    $beforeMap = @{}
    foreach ($image in $beforeImages) { $beforeMap[$image.Name.ToLowerInvariant()] = $image.FullName }
    $afterMap = @{}
    foreach ($image in $afterImages) { $afterMap[$image.Name.ToLowerInvariant()] = $image.FullName }
    $keys = [System.Collections.Generic.List[string]]::new()
    foreach ($key in $beforeMap.Keys) { if (-not $keys.Contains($key)) { $keys.Add($key) } }
    foreach ($key in $afterMap.Keys) { if (-not $keys.Contains($key)) { $keys.Add($key) } }

    $rows = [System.Collections.Generic.List[object]]::new()
    $missing = 0
    $exceeded = 0
    $verdictCounts = @{}
    $gitCommit = Get-GitValue "rev-parse --short HEAD"
    $gitBranch = Get-GitValue "rev-parse --abbrev-ref HEAD"

    Write-Step ("comparing '{0}' -> '{1}'" -f $beforeName, $afterName)
    foreach ($key in @($keys | Sort-Object { Get-NaturalKey $_ })) {
        $beforeFile = if ($beforeMap.ContainsKey($key)) { $beforeMap[$key] } else { $null }
        $afterFile = if ($afterMap.ContainsKey($key)) { $afterMap[$key] } else { $null }
        $displayName = if ($afterFile) { Split-Path -Leaf $afterFile } else { Split-Path -Leaf $beforeFile }
        $safeName = Get-SafeName $displayName "screen"

        if (-not $beforeFile -or -not $afterFile) {
            $missing++
            $beforeSizeText = "-"
            $afterSizeText = "-"
            if ($beforeFile) {
                $size = [FerrousUiSnapshotImage]::GetSize($beforeFile)
                $beforeSizeText = "{0}x{1}" -f $size[0], $size[1]
            }
            if ($afterFile) {
                $size = [FerrousUiSnapshotImage]::GetSize($afterFile)
                $afterSizeText = "{0}x{1}" -f $size[0], $size[1]
            }
            $missingNote = if (-not $beforeFile) { "missing from before" } else { "missing from after" }
            $row = [pscustomobject]@{
                Screen            = $displayName
                BeforeSize        = $beforeSizeText
                AfterSize         = $afterSizeText
                ChangedPixels     = "-"
                ChangedPct        = "-"
                MeanDelta         = "-"
                ChangedMeanDelta  = "-"
                MaxDelta          = "-"
                EdgeOverlap       = "-"
                ChangedComponents = "-"
                LargestFill       = "-"
                Verdict           = "missing/extra"
                Note              = $missingNote
            }
            $rows.Add($row)
            $verdictCounts["missing/extra"] = 1 + [int]$verdictCounts["missing/extra"]
            continue
        }

        $compositePath = Join-Path $diffPath ("composite-{0}" -f $safeName)
        $differencePath = Join-Path $diffPath ("diff-{0}" -f $safeName)
        $beforeLabel = "before {0}: {1}" -f (Split-Path -Leaf $beforePath), $displayName
        $afterLabel = "after {0}: {1}" -f (Split-Path -Leaf $afterPath), $displayName
        try {
            $stats = [FerrousUiSnapshotImage]::Compare(
                $beforeFile, $afterFile, $compositePath, $differencePath,
                $rectangles, $Amplify, $beforeLabel, $afterLabel)
        } catch {
            $missing++
            $rows.Add([pscustomobject]@{
                Screen            = $displayName
                BeforeSize        = "-"
                AfterSize         = "-"
                ChangedPixels     = "-"
                ChangedPct        = "-"
                MeanDelta         = "-"
                ChangedMeanDelta  = "-"
                MaxDelta          = "-"
                EdgeOverlap       = "-"
                ChangedComponents = "-"
                LargestFill       = "-"
                Verdict           = "missing/extra"
                Note              = ("unreadable: {0}" -f $_.Exception.Message)
            })
            $verdictCounts["missing/extra"] = 1 + [int]$verdictCounts["missing/extra"]
            continue
        }

        $verdict = [string]$stats.Verdict
        $verdictCounts[$verdict] = 1 + [int]$verdictCounts[$verdict]
        $changedPct = [double]$stats.ChangedPct
        if ($changedPct -gt $Threshold) { $exceeded++ }
        $note = ""
        if ($stats.SizeMismatch) {
            $note = "dimensions differ: {0}x{1} vs {2}x{3}" -f $stats.BeforeWidth, $stats.BeforeHeight, $stats.AfterWidth, $stats.AfterHeight
        } elseif ($verdict -eq "identical") {
            $note = ""
        } elseif ($changedPct -gt $Threshold) {
            $note = "over threshold"
        }
        $rows.Add([pscustomobject]@{
            Screen            = $displayName
            BeforeSize        = ("{0}x{1}" -f $stats.BeforeWidth, $stats.BeforeHeight)
            AfterSize         = ("{0}x{1}" -f $stats.AfterWidth, $stats.AfterHeight)
            ChangedPixels     = [long]$stats.ChangedPixels
            ChangedPct        = [Math]::Round($changedPct, 4)
            MeanDelta         = [Math]::Round([double]$stats.MeanDelta, 4)
            ChangedMeanDelta  = [Math]::Round([double]$stats.ChangedMeanDelta, 4)
            MaxDelta          = [int]$stats.MaxDelta
            EdgeOverlap       = [Math]::Round([double]$stats.EdgeOverlap, 4)
            ChangedComponents = [int]$stats.ChangedComponents
            LargestFill       = [Math]::Round([double]$stats.LargestFill, 4)
            Verdict           = $verdict
            Note              = $note
        })
    }

    $maskText = if ($masks.Count -eq 0) {
        "none (every pixel compared)"
    } else {
        ($masks | ForEach-Object Text) -join "; "
    }
    $verdictSummary = ($verdictCounts.Keys | Sort-Object | ForEach-Object {
        "{0} {1}" -f $_, $verdictCounts[$_]
    }) -join ", "

    $summaryLines = [System.Collections.Generic.List[string]]::new()
    $summaryLines.Add("Ferrous UI snapshot diff")
    $summaryLines.Add("")
    $summaryLines.Add(("before:    {0}" -f $beforePath))
    $summaryLines.Add(("after:     {0}" -f $afterPath))
    $summaryLines.Add(("git:       {0} ({1})" -f $gitCommit, $gitBranch))
    $summaryLines.Add(("threshold: {0}% of compared pixels" -f $Threshold))
    $summaryLines.Add(("amplify:   {0}x per channel delta" -f $Amplify))
    $summaryLines.Add(("masks:     {0}" -f $maskText))
    $summaryLines.Add(("pairs:     {0} ({1})" -f $rows.Count, $verdictSummary))
    $consoleHeader = @($summaryLines)
    $summaryLines.Add("")
    $tableColumns = @(
        "Screen", "BeforeSize", "AfterSize", "ChangedPixels",
        @{ Label = "ChangedPct"; Expression = { if ($_.ChangedPct -is [double]) { "{0:F4}" -f $_.ChangedPct } else { $_.ChangedPct } } },
        @{ Label = "MeanDelta"; Expression = { if ($_.MeanDelta -is [double]) { "{0:F4}" -f $_.MeanDelta } else { $_.MeanDelta } } },
        "Verdict", "Note"
    )
    $table = $rows | Format-Table $tableColumns -AutoSize | Out-String -Width 260
    $summaryLines.Add($table.TrimEnd())
    $summaryLines.Add("")
    if ($missing -gt 0) {
        $summaryLines.Add("RESULT: FAIL - missing/extra pairs (no verdict can be trusted)")
    } elseif ($exceeded -gt 0) {
        $summaryLines.Add(("RESULT: REVIEW - {0} screen(s) changed beyond {1}%" -f $exceeded, $Threshold))
    } else {
        $summaryLines.Add("RESULT: PASS - every pair is identical or within the threshold")
    }

    $text = ($summaryLines -join [Environment]::NewLine) + [Environment]::NewLine
    # The full table lives in summary.txt; the console shows the header and only
    # the rows that need a person (a 155-row identical run should stay readable).
    $changedRows = @($rows | Where-Object { $_.Verdict -ne "identical" })
    Write-Host (($consoleHeader -join [Environment]::NewLine))
    Write-Host ""
    if ($changedRows.Count -eq 0) {
        Write-Host ("all {0} pair(s) are pixel-identical" -f $rows.Count)
    } else {
        Write-Host ($changedRows | Format-Table $tableColumns -AutoSize |
            Out-String -Width 260).TrimEnd()
    }
    Write-Host ""
    Write-Host $summaryLines[$summaryLines.Count - 1]
    $summaryPath = Join-Path $diffPath "summary.txt"
    [System.IO.File]::WriteAllText($summaryPath, $text, $Utf8NoBom)

    $csvPath = Join-Path $diffPath "summary.csv"
    $rows | Export-Csv -LiteralPath $csvPath -Encoding utf8

    Write-Host ("diff:      {0}" -f $diffPath)
    Write-Host ("summary:   {0}" -f $summaryPath)
    Write-Host ("csv:       {0}" -f $csvPath)

    if ($missing -gt 0) { $script:ExitStatus = 3 }
    elseif ($exceeded -gt 0) { $script:ExitStatus = 2 }
    else { $script:ExitStatus = 0 }
}

# ---------------------------------------------------------------------------
# Main.
# ---------------------------------------------------------------------------
try {
    if ($Compare) {
        if ($Label -or $From) {
            throw "use either -Label/-From (capture) or -Compare (diff), not both"
        }
        Invoke-Compare
    } else {
        if ($Before -or $After) {
            throw "pass -Compare to diff two snapshots: -Compare <before> <after>"
        }
        Invoke-Capture
    }
} catch {
    Write-Host ("error: {0}" -f $_.Exception.Message) -ForegroundColor Red
    Write-Host "usage: pwsh -File tools\ui-snapshot.ps1 -Label before -From ui-qt\build\verify"
    Write-Host "       pwsh -File tools\ui-snapshot.ps1 -Compare before after [-Threshold 0.5] [-Mask x,y,w,h]"
    exit 1
}

exit $script:ExitStatus
