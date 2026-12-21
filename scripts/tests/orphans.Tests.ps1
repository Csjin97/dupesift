# Orphaned component check (no compile). Fails when:
#  - a workspace binary is neither shipped (built with -p <pkg> in the release workflow or Dockerfile)
#    nor a listed tool package, or a listed tool package no longer exists;
#  - a DaemonSettings field is never read (`.field`) in non-test Rust code outside settings storage;
#  - production tracing fields format a filesystem path without the common redaction helpers.
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/orphans.Tests.ps1
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

# Packages whose binaries are developer tools, not shipped. Add a package here only with a reason.
# dupesift-cli is not listed: release.yml and the Dockerfile build it next to the server.
$toolPackages = @(
    'dupesift-membench'  # measurement and evaluation tools (docs/commands.md)
)
# Files that store, validate or echo settings; a read here does not mean the engine uses the field.
$settingsPlumbing = @(
    'crates/dupesift-ipc/src/protocol.rs'
    'crates/dupesift-daemon/src/settings.rs'
    'crates/dupesift-db/src/repo/daemon_settings.rs'
)

function Find-OrphanBins($bins, [string[]]$shipped, [string[]]$tools) {
    $problems = @()
    foreach ($b in $bins) {
        if ($shipped -notcontains $b.Package -and $tools -notcontains $b.Package) {
            $problems += "binary '$($b.Name)' (package $($b.Package)) is not shipped and not a listed tool"
        }
    }
    $packages = @($bins | ForEach-Object { $_.Package })
    foreach ($t in $tools) {
        if ($packages -notcontains $t) { $problems += "tool package '$t' has no binary; remove it from the list" }
    }
    $problems
}

function Find-UnreadFields([string[]]$fields, [string[]]$sources) {
    $all = $sources -join "`n"
    @($fields | Where-Object { $all -notmatch "\.$_\b" } | ForEach-Object { "DaemonSettings.$_ is never read by engine code" })
}

function Get-SettingsFields([string]$protocol) {
    $m = [regex]::Match($protocol, '(?ms)^pub struct DaemonSettings \{(.*?)^\}')
    if (-not $m.Success) { throw 'DaemonSettings not found in protocol.rs' }
    @([regex]::Matches($m.Groups[1].Value, '(?m)^\s*pub (\w+):') | ForEach-Object { $_.Groups[1].Value })
}

function Find-RawPathTracing([string]$source) {
    $problems = @()
    $macroStarts = [regex]::Matches(
        $source,
        '\btracing::(?:trace|debug|info|warn|error)(?:_span)?!\('
    )
    foreach ($start in $macroStarts) {
        $open = $start.Index + $start.Length - 1
        $depth = 0
        $inString = $false
        $escaped = $false
        $close = -1
        for ($i = $open; $i -lt $source.Length; $i++) {
            $char = $source[$i]
            if ($inString) {
                if ($escaped) { $escaped = $false; continue }
                if ($char -eq '\') { $escaped = $true; continue }
                if ($char -eq '"') { $inString = $false }
                continue
            }
            if ($char -eq '"') { $inString = $true; continue }
            if ($char -eq '(') { $depth++; continue }
            if ($char -eq ')') {
                $depth--
                if ($depth -eq 0) { $close = $i; break }
            }
        }
        if ($close -lt 0) {
            throw "unterminated tracing macro at offset ${open}: $($source.Substring($open, [math]::Min(120, $source.Length - $open)))"
        }
        $body = $source.Substring($open + 1, $close - $open - 1)
        if ($body -match '\.(?:display|to_string_lossy)\(\)') {
            $problems += 'tracing field contains a raw path display'
        }
        $pathFields = [regex]::Matches(
            $body,
            '(?im)(?<![\w])(?:path|root|dir|directory|source|destination|library|ffmpeg|ffprobe|base_media_dir|db_path)\s*=\s*[%?]?\s*([^,\r\n]+)'
        )
        foreach ($field in $pathFields) {
            $expression = $field.Groups[1].Value.Trim()
            if ($expression -notmatch '(?i)redact|redacted' -and $expression -notmatch '^["'']') {
                $problems += "tracing path field is not redacted: $expression"
            }
        }
    }
    $problems
}

# Self-check: the detectors must flag injected orphans.
$fakeBins = @([pscustomobject]@{ Package = 'srv'; Name = 'srv' }, [pscustomobject]@{ Package = 'old'; Name = 'old' })
if (@(Find-OrphanBins $fakeBins @('srv') @('gone')).Count -ne 2) { throw 'self-check: orphan binary / stale tool not detected' }
if (@(Find-UnreadFields @('used', 'unused') @('x.used = 1;')).Count -ne 1) { throw 'self-check: unread field not detected' }
if (@(Find-RawPathTracing 'tracing::warn!(path = %Path::new("CANARY/private/movie.mp4").display(), "bad");').Count -eq 0) {
    throw 'self-check: raw tracing path display not detected'
}
if (@(Find-RawPathTracing 'tracing::warn!(path = %redact_fs_path(&canary), "safe");').Count -ne 0) {
    throw 'self-check: redacted tracing path rejected'
}
if (@(Find-RawPathTracing 'tracing::warn!(path = %canary_path, "bad");').Count -eq 0) {
    throw 'self-check: raw tracing path field not detected'
}

# Binaries.
$meta = (& cargo metadata --no-deps --format-version 1 --offline --manifest-path (Join-Path $repo 'Cargo.toml')) | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
$bins = foreach ($p in $meta.packages) {
    foreach ($t in $p.targets) { if ($t.kind -contains 'bin') { [pscustomobject]@{ Package = $p.name; Name = $t.name } } }
}
$shipped = foreach ($f in '.github/workflows/release.yml', 'deploy/docker/Dockerfile') {
    # Every -p on a build line (`-p dupesift-server -p dupesift-cli`), not only the first.
    [regex]::Matches((Get-Content -Raw (Join-Path $repo $f)), 'cargo build[^\r\n]*') | ForEach-Object {
        [regex]::Matches($_.Value, '-p\s+([\w-]+)') | ForEach-Object { $_.Groups[1].Value }
    }
}
$problems = @(Find-OrphanBins $bins @($shipped) $toolPackages)

# Settings fields. ponytail: inline #[cfg(test)] modules count as reads; split them into tests.rs if that hides a real orphan.
$fields = Get-SettingsFields (Get-Content -Raw (Join-Path $repo 'crates/dupesift-ipc/src/protocol.rs'))
$sources = Get-ChildItem -Recurse -File -Filter *.rs (Join-Path $repo 'crates') |
    ForEach-Object { $_.FullName.Substring($repo.Length + 1).Replace('\', '/') } |
    Where-Object { $_ -match '^crates/[^/]+/src/' -and $_ -notmatch '(^|/)tests(\.rs|/)' -and $settingsPlumbing -notcontains $_ } |
    ForEach-Object { Get-Content -Raw (Join-Path $repo $_) }
$problems += @(Find-UnreadFields $fields @($sources))

# Production tracing fields must cross the redaction boundary before formatting.
$logSources = Get-ChildItem -Recurse -File -Filter *.rs (Join-Path $repo 'crates') |
    Where-Object { $_.FullName.Substring($repo.Length + 1).Replace('\', '/') -match '^crates/[^/]+/src/' }
foreach ($file in $logSources) {
    $relative = $file.FullName.Substring($repo.Length + 1).Replace('\', '/')
    foreach ($problem in @(Find-RawPathTracing (Get-Content -Raw -Encoding UTF8 $file.FullName))) {
        $problems += "$relative $problem"
    }
}

if ($problems.Count -gt 0) {
    $problems | ForEach-Object { Write-Host "FAIL: $_" }
    exit 1
}
Write-Host "orphans: $(@($bins).Count) binaries, $($fields.Count) settings fields, tracing paths OK"
