# Checks that the throughput tool's default FFmpeg contract still matches uniform_stream.rs.
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/measure-decode-throughput.Tests.ps1
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$tool = Get-Content -Raw -Encoding UTF8 (Join-Path $repo 'scripts/measure-decode-throughput.ps1')
$uniform = Get-Content -Raw -Encoding UTF8 (
    Join-Path $repo 'crates/dupesift-parser/src/fallback/uniform_stream.rs'
)
$planner = Get-Content -Raw -Encoding UTF8 (
    Join-Path $repo 'crates/dupesift-parser/src/fallback/decode.rs'
)
$indexing = Get-Content -Raw -Encoding UTF8 (
    Join-Path $repo 'crates/dupesift-daemon/src/indexing/mod.rs'
)

$script:failures = 0
function Assert-True([bool]$condition, [string]$label) {
    if (-not $condition) {
        Write-Host "FAIL $label"
        $script:failures++
    } else {
        Write-Host "PASS $label"
    }
}

function Get-Function([string]$source, [string]$name) {
    $match = [regex]::Match(
        $source,
        "(?ms)^function $([regex]::Escape($name))\b.*?(?=^function |\z)"
    )
    if (-not $match.Success) { throw "function not found: $name" }
    $match.Value
}

function Find-DefaultArgDrift([string]$product, [string]$builder, [string]$plannerSource) {
    $problems = @()
    foreach ($token in @(
        '-v', 'info', '-hide_banner', '-nostdin', '-skip_frame', 'noref',
        'setpts=PTS-STARTPTS', 'isnan(prev_selected_t)+gte(t,prev_selected_t+',
        'showinfo', 'setparams=color_primaries=unknown:color_trc=unknown',
        'format=gray', '-filter_threads', '-fps_mode', 'passthrough',
        '-f', 'rawvideo', '-pix_fmt', 'gray'
    )) {
        if (-not $builder.Contains($token)) { $problems += "tool missing token: $token" }
        $definedInGrayFilter =
            $token -in @('setparams=color_primaries=unknown:color_trc=unknown', 'format=gray') -and
            $plannerSource -match '(?s)GRAY_FILTER.*setparams=color_primaries=unknown:color_trc=unknown.*format=gray'
        if (
            $token -notin @('-filter_threads', '-fps_mode', 'passthrough') -and
            -not $product.Contains($token) -and
            -not $definedInGrayFilter
        ) {
            $problems += "product no longer defines token: $token"
        }
    }
    if ([regex]::Matches($builder, '-skip_loop_filter').Count -ne 1) {
        $problems += 'tool must contain the loop-filter option only in its explicit opt-in branch'
    }
    if ($builder -notmatch 'if \(\$skipLoopFilter\) \{ \$a \+= @\(') {
        $problems += 'tool loop-filter branch is not opt-in'
    }
    if ($product -match '-skip_loop_filter') {
        $problems += 'product unexpectedly enables -skip_loop_filter'
    }
    if ($plannerSource -match 'plan_fallback_timestamps_strided' -and
        $builder -notmatch 'IntervalMs.*stride' -and $tool -notmatch '\$stride\s*=\s*\[int64\]') {
        $problems += 'tool no longer derives the product strided interval'
    }
    $problems
}

$decodeArgs = Get-Function $tool 'Get-DecodeArgs'
$productArgs = [regex]::Match(
    $uniform,
    '(?sm)pub\(crate\) fn uniform_stream_args.*?(?=^fn parse_time_base)'
).Value
Assert-True ($productArgs.Length -gt 0) 'product argument builder found'
$problems = @(Find-DefaultArgDrift $productArgs $decodeArgs $planner)
Assert-True ($problems.Count -eq 0) ("default args match product`n  " + ($problems -join "`n  "))
Assert-True (
    $uniform -match 'if display_transform \{\s*return Some\(\(args, false\)\)'
) 'product display transform omits hardware output surface'
Assert-True (
    $decodeArgs -match 'if \(\-not \$displayTransform\).*?-hwaccel_output_format'
) 'tool display transform omits hardware output surface'
Assert-True (
    $decodeArgs -match 'if \(\$hw -and -not \$displayTransform\).*?hwdownload'
) 'tool display transform omits hwdownload'
Assert-True (
    $decodeArgs -match 'if \(\$skipLoopFilter\) \{ \$a \+= @\(' -and
    $decodeArgs -match '\-skip_loop_filter.*all'
) 'skip-loop-filter is explicitly opt-in'
Assert-True (
    $tool -match "'cpu-skip-loop-filter'" -and $tool -notmatch "'cpulf'"
) 'non-product mode is explicitly named'
Assert-True (
    [regex]::Match($tool, '\[int\]\$Budget\s*=\s*(\d+)').Groups[1].Value -eq
    [regex]::Match($indexing, 'DEFAULT_FALLBACK_DECODE_BUDGET:\s*usize\s*=\s*(\d+)').Groups[1].Value
) 'sample budget default matches daemon'
Assert-True (
    $planner -match 'let stride = full\.div_ceil\(cap\)' -and
    $tool -match 'Math\]::Ceiling\(\$fullGrid / \[double\]\$Budget\)'
) 'sample stride formula matches planner'
Assert-True (
    $tool -match '(?s)Get-FrameHashes.*?Get-DecodeArgs[^\r\n]*\$(false|meta)'
) 'verify path uses the same decode-argument builder'

# Detector self-check: an injected product-only option must fail the contract check.
$mutated = $decodeArgs.Replace("'-skip_frame'", "'-skip_loop_filter', 'all', '-skip_frame'")
Assert-True (
    @(Find-DefaultArgDrift $productArgs $mutated $planner).Count -gt 0
) 'drift detector rejects an injected default option'

if ($script:failures -ne 0) { exit 1 }
Write-Host "decode throughput argv: product contract OK"
