<#
Builds a release commit from local main: tracked files only, development files removed, source comments
stripped (scripts/release/strip_comments.py). The stripped/pruned tree is always built and tested before the
commit goes on the orphan `release` branch (one commit per release, parent = previous release) and is tagged
v<Version>. Nothing is pushed.

  ./scripts/release/make-release.ps1 -Version 0.4.0
#>
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$Source = 'main',
    [switch]$KeepTemp
)
$ErrorActionPreference = 'Stop'
$repo = (git rev-parse --show-toplevel).Trim()
Set-Location $repo

$tag = "v$Version"
if (git tag --list $tag) { throw "tag $tag already exists" }
$commit = (git rev-parse --verify "$Source^{commit}").Trim()

# Default under the repo's git-ignored test-results/ (work drive), not the C: temp folder.
$tmpBase = if ($env:DUPESIFT_RELEASE_TMP) {
    $env:DUPESIFT_RELEASE_TMP
} else {
    Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'test-results/_tmp'
}
New-Item -ItemType Directory -Force $tmpBase | Out-Null

# Check the Cargo.toml of the commit being released, not the working tree.
$sourceCargo = Join-Path $tmpBase "release-cargo-$([guid]::NewGuid().ToString('N').Substring(0, 8)).toml"
try {
    git show "${commit}:Cargo.toml" | Set-Content -LiteralPath $sourceCargo -Encoding utf8
    & "$PSScriptRoot/verify-release-artifact.ps1" -VerifyVersion -Version $Version -CargoTomlPath $sourceCargo
} finally { Remove-Item -LiteralPath $sourceCargo -ErrorAction SilentlyContinue }

# Development-only paths. Everything else that is tracked ships.
$exclude = @(
    'docs', 'harness', '.claude', '.agents', '.codex',
    'AGENTS.md', 'CLAUDE.md', 'GEMINI.md', 'ARCHITECTURE.md', 'DESIGN.md',
    'crates/dupesift-membench', '.github/workflows/ci.yml'
)
# scripts/: keep only what the release workflow and the packaged app use.
$keepScripts = @('fetch-ffmpeg.ps1', 'fetch-precise-assets.ps1', 'windows', 'release')

$tmp = Join-Path $tmpBase "release-$Version-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
New-Item -ItemType Directory $tmp | Out-Null
try {
    # Export tracked files of $commit as zip (Git Bash tar misreads drive letters).
    git archive --format=zip -o "$tmp.zip" $commit
    if ($LASTEXITCODE -ne 0) { throw 'export failed' }
    Expand-Archive "$tmp.zip" $tmp; Remove-Item "$tmp.zip"
    foreach ($p in $exclude) { if (Test-Path "$tmp/$p") { Remove-Item -Recurse -Force "$tmp/$p" } }
    Get-ChildItem "$tmp/scripts" | Where-Object { $_.Name -notin $keepScripts } | Remove-Item -Recurse -Force
    $releaseFiles = @('verify-release-artifact.ps1', 'stage-docker-precise-assets.sh', 'stage-docker-ffmpeg.sh', 'docker-smoke.sh')
    Get-ChildItem "$tmp/scripts/release" | Where-Object { $_.Name -notin $releaseFiles } | Remove-Item -Force
    $cargo = Get-Content -Raw "$tmp/Cargo.toml"
    [IO.File]::WriteAllText("$tmp/Cargo.toml", ($cargo -replace '(?m)^\s*"crates/dupesift-membench",\r?\n', ''))

    python -I "$repo/scripts/release/strip_comments.py" $tmp
    if ($LASTEXITCODE -ne 0) { throw 'comment strip failed' }

    # After the strip: installing first would let it strip comments inside node_modules (TypeScript lib references).
    # Dropping membench prunes Cargo.lock, so the notices must be regenerated from the shipped lock;
    # otherwise they list dev-only crates and fail the lock-hash check here and in release.yml.
    Push-Location $tmp
    try {
        cargo metadata --format-version 1 --offline | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'Cargo.lock prune failed' }
        New-Item -ItemType Directory -Force target | Out-Null
        cargo bundle-licenses --format json --output target/rust-licenses.json
        if ($LASTEXITCODE -ne 0) { throw 'cargo bundle-licenses failed (cargo install cargo-bundle-licenses)' }
        # Install from the lock here: a checkout's node_modules can lag its lock (seen 2026-11-16, 30 packages).
        Push-Location app
        npm ci --no-audit --no-fund; if ($LASTEXITCODE -ne 0) { throw 'npm ci failed' }
        Pop-Location
        npx --yes license-checker --start app --production --json --out target/npm-licenses.json
        if ($LASTEXITCODE -ne 0) { throw 'license-checker failed' }
        Copy-Item "$repo/scripts/gen-third-party-notices.py" scripts/
        python -I scripts/gen-third-party-notices.py
        if ($LASTEXITCODE -ne 0) { throw 'notice generation failed' }
        Remove-Item scripts/gen-third-party-notices.py
        Remove-Item -Recurse -Force target
    } finally { Pop-Location }

    Push-Location $tmp
    try {
        (Get-Process -Id $PID).PriorityClass = 'BelowNormal'
        $env:CARGO_BUILD_JOBS = '2'
        # The stripped copy has no FFmpeg bundle; FFmpeg tests use the checkout's pinned one, as test-run.ps1 does.
        if (-not $env:DUPESIFT_FFMPEG_DIR) {
            $bundle = Join-Path $repo 'vendor/ffmpeg/windows-x86_64'
            if (-not (Test-Path (Join-Path $bundle 'ffmpeg.exe'))) { throw "FFmpeg bundle missing at $bundle (scripts/fetch-ffmpeg.ps1)" }
            $env:DUPESIFT_FFMPEG_DIR = $bundle
        }
        # The server embeds app/dist (RustEmbed), so the UI must be built before cargo, as release.yml does.
        Push-Location app
        npm run check; if ($LASTEXITCODE -ne 0) { throw 'stripped copy: npm run check failed' }
        npm test; if ($LASTEXITCODE -ne 0) { throw 'stripped copy: npm test failed' }
        npm run build; if ($LASTEXITCODE -ne 0) { throw 'stripped copy: npm run build failed' }
        Pop-Location
        cargo build --workspace --release; if ($LASTEXITCODE -ne 0) { throw 'stripped copy: cargo build failed' }
        cargo test --workspace; if ($LASTEXITCODE -ne 0) { throw 'stripped copy: cargo test failed' }
        # Verify the notices of the stripped copy being released, not the current checkout.
        & ./scripts/release/verify-release-artifact.ps1 -VerifyNotices
        # Build artifacts must not be committed.
        Remove-Item -Recurse -Force target, app/node_modules, app/dist -ErrorAction SilentlyContinue
    } finally { Pop-Location }

    # Commit the tree without touching the working tree: private index, explicit work tree.
    # -f: the archive holds tracked files only, so .gitignore patterns must not drop any of them.
    $env:GIT_INDEX_FILE = "$tmp.index"
    git --work-tree=$tmp add -A -f -- .
    if ($LASTEXITCODE -ne 0) { throw 'git add failed' }
    $tree = git write-tree
    if ($LASTEXITCODE -ne 0) { throw 'git write-tree failed' }
    Remove-Item Env:GIT_INDEX_FILE
    $parent = git rev-parse -q --verify refs/heads/release
    if ($LASTEXITCODE -notin @(0, 1)) { throw 'git rev-parse release failed' }
    $msg = "Release $tag"
    $parentArgs = @()
    if ($parent) { $parentArgs = @('-p', $parent) }
    $new = git commit-tree $tree @parentArgs -m $msg
    if ($LASTEXITCODE -ne 0) { throw 'git commit-tree failed' }
    git update-ref refs/heads/release $new
    if ($LASTEXITCODE -ne 0) { throw 'git update-ref failed' }
    git tag -a $tag $new -m $msg
    if ($LASTEXITCODE -ne 0) { throw 'git tag failed' }
    Write-Output "release $tag -> $new (source $commit)"
} finally {
    Remove-Item Env:GIT_INDEX_FILE -ErrorAction SilentlyContinue
    Remove-Item "$tmp.index", "$tmp.zip" -ErrorAction SilentlyContinue
    if (-not $KeepTemp) {
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
        # Windows PowerShell 5.1 can fail on long node_modules paths; failures used to leave 5 GB copies behind.
        if (Test-Path $tmp) { cmd /c rd /s /q "\\?\$tmp" 2>$null }
        if (Test-Path $tmp) { Write-Warning "could not remove $tmp; delete it manually" }
    } else { Write-Output "kept $tmp" }
}
