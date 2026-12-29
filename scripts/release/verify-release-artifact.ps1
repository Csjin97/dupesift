<#
.SYNOPSIS
  Shared release and deployment verification script for dupesift.
  Cross-platform (Windows PowerShell 5.1+, PowerShell Core 7+ on Linux/macOS).

.DESCRIPTION
  Unifies deployment verification checks across:
  - Release archives (Windows .zip, Linux .tar.gz): required files, notices, binary execution (-version),
    and server smoke-test (/health and /api/rpc/shutdown_server).
  - Release tag & Cargo.toml workspace version validation.
  - Third-party notices and checksums freshness verification.
  - Docker image manifest verification.
#>
[CmdletBinding(DefaultParameterSetName = 'Archive')]
param(
    [Parameter(ParameterSetName = 'Archive', Position = 0)]
    [string]$ArchivePath,

    [Parameter(ParameterSetName = 'Archive')]
    [string]$ExtractDir = 'test-stage',

    [Parameter(ParameterSetName = 'Archive')]
    [string]$Platform,

    [Parameter(ParameterSetName = 'Archive')]
    [int]$Port = 8899,

    [Parameter(ParameterSetName = 'Archive')]
    [switch]$SkipSmokeTest,

    [Parameter(ParameterSetName = 'Tag')]
    [switch]$VerifyTag,

    [Parameter(ParameterSetName = 'Tag')]
    [string]$Tag,

    [Parameter(ParameterSetName = 'Version')]
    [switch]$VerifyVersion,

    [Parameter(ParameterSetName = 'Version')]
    [string]$Version,

    [Parameter(ParameterSetName = 'Tag')]
    [Parameter(ParameterSetName = 'Version')]
    [string]$CargoTomlPath = 'Cargo.toml',

    [Parameter(ParameterSetName = 'Notices')]
    [switch]$VerifyNotices,

    [Parameter(ParameterSetName = 'DockerManifest')]
    [string]$DockerManifestDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-ManifestBlock([string]$manifest, [string]$header) {
    $match = [regex]::Match($manifest, "(?ms)^\[$([regex]::Escape($header))\]\s*(.*?)(?=^\[|\z)")
    if (-not $match.Success) {
        throw "Manifest section [$header] is missing."
    }
    return $match.Groups[1].Value
}

function Get-ManifestField([string]$block, [string]$name) {
    $match = [regex]::Match($block, "(?m)^\s*$([regex]::Escape($name))\s*=\s*`"([^`"]+)`"")
    if (-not $match.Success) {
        throw "Manifest field '$name' is missing."
    }
    return $match.Groups[1].Value
}

function Get-ManifestArray([string]$block, [string]$name) {
    $match = [regex]::Match($block, "(?ms)^\s*$([regex]::Escape($name))\s*=\s*\[(.*?)\]")
    if (-not $match.Success) {
        throw "Manifest array '$name' is missing."
    }
    return @([regex]::Matches($match.Groups[1].Value, '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
}

function Get-WorkspaceVersionFromCargo([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) {
        throw "Cargo.toml not found at '$path'"
    }
    $cargoContent = Get-Content -LiteralPath $path -Raw
    $match = [regex]::Match($cargoContent, '(?m)^\[workspace\.package\]\r?\n(?:(?!^\[).)*?version\s*=\s*"([^"]+)"')
    if (-not $match.Success) {
        $match = [regex]::Match($cargoContent, '(?m)^version\s*=\s*"([^"]+)"')
    }
    if (-not $match.Success) {
        throw "Failed to extract workspace version from $path"
    }
    return $match.Groups[1].Value
}

# 1. Release Tag Verification
if ($VerifyTag) {
    $expectedVersion = Get-WorkspaceVersionFromCargo $CargoTomlPath
    Write-Host "Found workspace version in ${CargoTomlPath}: $expectedVersion"
    if (-not [string]::IsNullOrWhiteSpace($Tag)) {
        $cleanTag = $Tag -replace '^refs/tags/', ''
        if ($cleanTag -ne "v$expectedVersion" -and $cleanTag -ne "server-v$expectedVersion") {
            throw "Release tag '$cleanTag' does not match workspace version 'v$expectedVersion' (or 'server-v$expectedVersion')"
        }
        Write-Host "Release tag '$cleanTag' successfully verified against workspace version 'v$expectedVersion'"
    }
    return
}

# 2. Version Verification against Cargo.toml
if ($VerifyVersion) {
    $expectedVersion = Get-WorkspaceVersionFromCargo $CargoTomlPath
    if ($Version -ne $expectedVersion) {
        throw "Cargo.toml version '$expectedVersion' does not match requested version '$Version'"
    }
    Write-Host "Cargo.toml version '$expectedVersion' matches requested version '$Version'"
    return
}

# 3. Third-party Notices Freshness Verification
if ($VerifyNotices) {
    $repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
    $scriptPath = Join-Path $repoRoot 'app/scripts/verify-third-party-notices.mjs'
    if (-not (Test-Path -LiteralPath $scriptPath)) {
        throw "Notices verification script not found at '$scriptPath'"
    }
    Write-Host "Verifying third-party notices freshness..."
    $nodeCmd = Get-Command node -ErrorAction SilentlyContinue
    if (-not $nodeCmd) {
        throw "Node.js (node) is required to run third-party notice verification"
    }
    & node $scriptPath
    if ($LASTEXITCODE -ne 0) {
        throw "Third-party notices verification failed (run python scripts/gen-third-party-notices.py)"
    }
    Write-Host "Third-party notices verification passed."
    return
}

# 4. Docker Image Manifest Verification
if (-not [string]::IsNullOrWhiteSpace($DockerManifestDir)) {
    if (-not (Test-Path -LiteralPath $DockerManifestDir)) {
        throw "Docker manifest directory not found at '$DockerManifestDir'"
    }
    $requiredManifestFiles = @(
        'LICENSE', 'image-reference.txt', 'source-commit.txt', 'vaapi-packages.txt', 'installed-packages.txt',
        'third-party-notices.txt', 'THIRD-PARTY-FFMPEG.txt',
        'THIRD-PARTY-ONNXRUNTIME.txt', 'THIRD-PARTY-OPENVINO.txt', 'THIRD-PARTY-PRECISE-SCAN.txt',
        'precise-assets.sha256', 'onnxruntime-package.sha256', 'openvino-package.sha256',
        'openvino-telemetry-opt-out.txt', 'ffmpeg-archive.sha256', 'ffmpeg-version.txt'
    )
    foreach ($f in $requiredManifestFiles) {
        $target = Join-Path $DockerManifestDir $f
        if (-not (Test-Path -LiteralPath $target)) {
            throw "Required Docker manifest file '$f' is missing from '$DockerManifestDir'"
        }
        $len = (Get-Item -LiteralPath $target).Length
        if ($len -eq 0) {
            throw "Docker manifest file '$f' in '$DockerManifestDir' is empty"
        }
    }
    $repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
    $modelJsonPath = Join-Path $repoRoot 'vendor/models/model.json'
    if (-not (Test-Path -LiteralPath $modelJsonPath -PathType Leaf)) {
        throw "Required model manifest 'vendor/models/model.json' is missing"
    }
    $modelJson = Get-Content -LiteralPath $modelJsonPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $modelJsonSha = [BitConverter]::ToString($sha.ComputeHash([IO.File]::ReadAllBytes($modelJsonPath))).Replace('-', '')
    } finally {
        $sha.Dispose()
    }
    $modelFile = [string]$modelJson.onnx_file
    $modelSha = ([string]$modelJson.onnx_sha256).ToUpperInvariant()
    $expectedAssets = @(
        [pscustomobject]@{ Path = 'models/model.json'; Sha = $modelJsonSha },
        [pscustomobject]@{ Path = "models/$modelFile"; Sha = $modelSha }
    )
    if ($modelJson.pca -and $modelJson.pca.file) {
        $expectedAssets += [pscustomobject]@{
            Path = "models/$($modelJson.pca.file)"
            Sha = ([string]$modelJson.pca.sha256).ToUpperInvariant()
        }
    }
    $assetHashes = @{}
    foreach ($line in Get-Content -LiteralPath (Join-Path $DockerManifestDir 'precise-assets.sha256')) {
        $match = [regex]::Match($line, '^\s*([0-9A-Fa-f]{64})\s+\*?(.+?)\s*$')
        if (-not $match.Success) {
            throw "Invalid Docker precise asset checksum line: '$line'"
        }
        $assetHashes[($match.Groups[2].Value -replace '\\', '/')] = $match.Groups[1].Value.ToUpperInvariant()
    }
    foreach ($expected in $expectedAssets) {
        if ($assetHashes[$expected.Path] -ne $expected.Sha) {
            throw "Docker precise asset '$($expected.Path)' checksum does not match the manifest pin."
        }
    }
    $onnxManifest = Get-Content -LiteralPath (Join-Path (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path 'vendor/onnxruntime/MANIFEST.toml') -Raw
    $linuxSections = @(
        'onnxruntime.platforms.linux-x86_64.runtime',
        'onnxruntime.platforms.linux-x86_64.openvino'
    )
    foreach ($section in $linuxSections) {
        $block = Get-ManifestBlock $onnxManifest $section
        $extractPaths = @(Get-ManifestArray $block 'extract')
        $extractHashes = @(Get-ManifestArray $block 'extract_sha256')
        if ($extractPaths.Count -ne $extractHashes.Count -or $extractPaths.Count -eq 0) {
            throw "Docker section [$section] extract pin lists are missing or have different lengths."
        }
        for ($i = 0; $i -lt $extractPaths.Count; $i++) {
            if (-not $extractPaths[$i].StartsWith('runtimes/linux-x64/native/')) { continue }
            $assetPath = "runtime/$([IO.Path]::GetFileName($extractPaths[$i]))"
            if ($assetHashes[$assetPath] -ne $extractHashes[$i].ToUpperInvariant()) {
                throw "Docker precise asset '$assetPath' checksum does not match its manifest pin."
            }
        }
    }
    foreach ($package in @(
        [pscustomobject]@{ Section = $linuxSections[0]; File = 'onnxruntime-package.sha256' },
        [pscustomobject]@{ Section = $linuxSections[1]; File = 'openvino-package.sha256' }
    )) {
        $pin = (Get-ManifestField (Get-ManifestBlock $onnxManifest $package.Section) 'nupkg_sha256').ToUpperInvariant()
        $actual = (Get-Content -LiteralPath (Join-Path $DockerManifestDir $package.File) -Raw).Trim().ToUpperInvariant()
        if ($actual -ne $pin) {
            throw "Docker package checksum '$($package.File)' does not match the manifest pin."
        }
    }
    $installed = Get-Content -LiteralPath (Join-Path $DockerManifestDir 'installed-packages.txt') -Raw
    foreach ($package in @('intel-opencl-icd', 'libze-intel-gpu1', 'libze1')) {
        if ($installed -notmatch "(?m)^$([regex]::Escape($package))(?::amd64)?\s") {
            throw "Docker installed package inventory is missing Intel compute runtime package '$package'."
        }
    }
    # The image must carry the MANIFEST-pinned Linux FFmpeg archive (same decode as the PC builds).
    $ffmpegManifest = Get-Content -LiteralPath (Join-Path $repoRoot 'vendor/ffmpeg/MANIFEST.toml') -Raw
    $ffmpegPin = (Get-ManifestField (Get-ManifestBlock $ffmpegManifest 'ffmpeg.platforms.linux-x86_64') 'tarxz_sha256').ToUpperInvariant()
    $ffmpegLine = (Get-Content -LiteralPath (Join-Path $DockerManifestDir 'ffmpeg-archive.sha256') -Raw).Trim()
    $ffmpegActual = ([regex]::Match($ffmpegLine, '^([0-9A-Fa-f]{64})')).Groups[1].Value.ToUpperInvariant()
    if ($ffmpegActual -ne $ffmpegPin) {
        throw "Docker FFmpeg archive checksum '$ffmpegActual' does not match the MANIFEST pin."
    }
    $telemetryOptOut = (Get-Content -LiteralPath (Join-Path $DockerManifestDir 'openvino-telemetry-opt-out.txt') -Raw).Trim()
    if ($telemetryOptOut -ne '0') {
        throw "Docker OpenVINO telemetry consent must default to opt-out ('0')."
    }

    Write-Host "Docker image manifest verification passed: package inventory, notices and precise assets are valid."
    return
}

# 5. Packaged Release Archive Verification & Smoke-Test
if ([string]::IsNullOrWhiteSpace($ArchivePath)) {
    throw "ArchivePath parameter is required for package verification."
}

if (-not (Test-Path -LiteralPath $ArchivePath)) {
    throw "Archive file '$ArchivePath' not found!"
}

$isWindowsOS = [System.Environment]::OSVersion.Platform -match 'Win'
$effectivePlatform = if (-not [string]::IsNullOrWhiteSpace($Platform)) {
    $Platform
} elseif ($ArchivePath -match 'windows') {
    'windows-x86_64'
} elseif ($ArchivePath -match 'linux') {
    'linux-x86_64'
} elseif ($isWindowsOS) {
    'windows-x86_64'
} else {
    'linux-x86_64'
}
$isWindowsTarget = ($effectivePlatform -match 'windows')

Write-Host "Extracting '$ArchivePath' into '$ExtractDir'..."
New-Item -ItemType Directory -Path $ExtractDir -Force | Out-Null

if ($ArchivePath -match '\.zip$') {
    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
} elseif ($ArchivePath -match '\.(tar\.gz|tgz)$') {
    tar -xzf $ArchivePath -C $ExtractDir
    if ($LASTEXITCODE -ne 0) {
        throw "tar extraction failed for '$ArchivePath'"
    }
} else {
    throw "Unsupported archive format for '$ArchivePath' (expected .zip or .tar.gz)"
}

$serverBin = if ($isWindowsTarget) { 'dupesift-server.exe' } else { 'dupesift-server' }
$cliBin = if ($isWindowsTarget) { 'dupesift.exe' } else { 'dupesift' }
$ffmpegBin = if ($isWindowsTarget) { 'ffmpeg.exe' } else { 'ffmpeg' }
$ffprobeBin = if ($isWindowsTarget) { 'ffprobe.exe' } else { 'ffprobe' }

Write-Host "Verifying packaged binaries in '$ExtractDir'..."
foreach ($required in @($serverBin, $cliBin, $ffmpegBin, $ffprobeBin)) {
    $binPath = Join-Path $ExtractDir $required
    if (-not (Test-Path -LiteralPath $binPath)) {
        throw "$required missing from package archive!"
    }
}

# Verify required notices and document files
$requiredNotices = @('third-party-notices.txt', 'THIRD-PARTY-FFMPEG.txt')
foreach ($notice in $requiredNotices) {
    $noticePath = Join-Path $ExtractDir $notice
    if (-not (Test-Path -LiteralPath $noticePath)) {
        throw "$notice missing from package archive!"
    }
}
# The MIT license text must ship with every binary distribution.
if (-not (Test-Path -LiteralPath (Join-Path $ExtractDir 'LICENSE'))) {
    throw 'LICENSE missing from package archive!'
}
if (-not (Test-Path -LiteralPath (Join-Path $ExtractDir 'README.md'))) {
    Write-Warning 'README.md not found in package archive'
}
Write-Host "Required files check passed ($serverBin, $cliBin, $ffmpegBin, $ffprobeBin, notices)."

# Precise scan: ONNX Runtime library, the pinned model and their notices (vendor/models, vendor/onnxruntime).
$ortLib = if ($isWindowsTarget) { 'onnxruntime.dll' } else { 'libonnxruntime.so' }
if (-not (Get-ChildItem -Path $ExtractDir -Filter $ortLib -File -ErrorAction SilentlyContinue)) {
    throw "$ortLib missing from package archive!"
}
foreach ($notice in @('THIRD-PARTY-ONNXRUNTIME.txt', 'THIRD-PARTY-PRECISE-SCAN.txt')) {
    if (-not (Test-Path -LiteralPath (Join-Path $ExtractDir $notice))) {
        throw "$notice missing from package archive!"
    }
}
$onnxManifest = Get-Content -LiteralPath (Join-Path (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path 'vendor/onnxruntime/MANIFEST.toml') -Raw
$runtimeSections = if ($isWindowsTarget) {
    @(
        'onnxruntime.platforms.windows-x86_64.runtime',
        'onnxruntime.platforms.windows-x86_64.directml'
    )
} else {
    @(
        'onnxruntime.platforms.linux-x86_64.runtime',
        'onnxruntime.platforms.linux-x86_64.openvino'
    )
}
foreach ($section in $runtimeSections) {
    $block = Get-ManifestBlock $onnxManifest $section
    $extracts = @(Get-ManifestArray $block 'extract')
    $hashes = @(Get-ManifestArray $block 'extract_sha256')
    if ($extracts.Count -ne $hashes.Count) {
        throw "Archive section [$section] extract pin lists have different lengths."
    }
    $names = if ($block -match '(?m)^\s*extract_as\s*=') {
        @(Get-ManifestArray $block 'extract_as')
    } else {
        @($extracts | ForEach-Object { [IO.Path]::GetFileName($_) })
    }
    if ($names.Count -ne $extracts.Count) {
        throw "Archive section [$section] extract and extract_as have different lengths."
    }
    $nativePrefixes = if ($isWindowsTarget) { @('runtimes/win-x64/native/', 'bin/x64-win/') } else { @('runtimes/linux-x64/native/') }
    for ($i = 0; $i -lt $extracts.Count; $i++) {
        $entry = $extracts[$i]
        if (-not @($nativePrefixes | Where-Object { $entry.StartsWith($_) }).Count -or [IO.Path]::GetExtension($entry) -eq '.txt') {
            continue
        }
        $required = Join-Path $ExtractDir $names[$i]
        if (-not (Test-Path -LiteralPath $required)) {
            throw "Pinned runtime asset '$($names[$i])' missing from package archive!"
        }
        $actualHash = (Get-FileHash -LiteralPath $required -Algorithm SHA256).Hash.ToUpperInvariant()
        if ($actualHash -ne $hashes[$i].ToUpperInvariant()) {
            throw "Pinned runtime asset '$($names[$i])' checksum does not match the manifest."
        }
    }
}
if ($isWindowsTarget) {
    foreach ($notice in @('LICENSE-DIRECTML.txt', 'THIRD-PARTY-DIRECTML.txt')) {
        if (-not (Test-Path -LiteralPath (Join-Path $ExtractDir $notice))) {
            throw "$notice missing from package archive!"
        }
    }
} elseif (-not (Test-Path -LiteralPath (Join-Path $ExtractDir 'THIRD-PARTY-OPENVINO.txt'))) {
    throw "THIRD-PARTY-OPENVINO.txt missing from package archive!"
}
$pkgModelJsonPath = Join-Path $ExtractDir 'models/model.json'
if (-not (Test-Path -LiteralPath $pkgModelJsonPath -PathType Leaf)) {
    throw "models/model.json missing from package archive!"
}
$repoModelJsonPath = Join-Path (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path 'vendor/models/model.json'
if (Test-Path -LiteralPath $repoModelJsonPath -PathType Leaf) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $expectedJsonSha = [BitConverter]::ToString($sha.ComputeHash([IO.File]::ReadAllBytes($repoModelJsonPath))).Replace('-', '')
        $actualJsonSha = [BitConverter]::ToString($sha.ComputeHash([IO.File]::ReadAllBytes($pkgModelJsonPath))).Replace('-', '')
    } finally {
        $sha.Dispose()
    }
    if ($actualJsonSha -ne $expectedJsonSha) {
        throw "packaged models/model.json SHA-256 $actualJsonSha does not match vendor/models/model.json ($expectedJsonSha)"
    }
}
$pkgModelJson = Get-Content -LiteralPath $pkgModelJsonPath -Raw -Encoding UTF8 | ConvertFrom-Json
$modelFile = [string]$pkgModelJson.onnx_file
$modelPinned = ([string]$pkgModelJson.onnx_sha256).ToUpperInvariant()
$modelPath = Join-Path $ExtractDir "models/$modelFile"
if (-not $modelFile -or -not (Test-Path -LiteralPath $modelPath -PathType Leaf)) {
    throw "models/$modelFile missing from package archive!"
}
$actualModel = (Get-FileHash -LiteralPath $modelPath -Algorithm SHA256).Hash.ToUpperInvariant()
if ($actualModel -ne $modelPinned) {
    throw "packaged model SHA-256 $actualModel does not match the pin $modelPinned"
}
Write-Host "Model checksum OK ($modelFile, $modelPinned)."
if ($pkgModelJson.pca -and $pkgModelJson.pca.file) {
    $pcaFile = [string]$pkgModelJson.pca.file
    $pcaPinned = ([string]$pkgModelJson.pca.sha256).ToUpperInvariant()
    $pcaPath = Join-Path $ExtractDir "models/$pcaFile"
    if (-not (Test-Path -LiteralPath $pcaPath -PathType Leaf)) {
        throw "models/$pcaFile (PCA matrix) missing from package archive!"
    }
    $actualPca = (Get-FileHash -LiteralPath $pcaPath -Algorithm SHA256).Hash.ToUpperInvariant()
    if ($actualPca -ne $pcaPinned) {
        throw "packaged PCA matrix SHA-256 $actualPca does not match the pin $pcaPinned"
    }
    Write-Host "PCA matrix checksum OK ($pcaFile, $pcaPinned)."
}

if (-not $isWindowsTarget) {
    chmod +x (Join-Path $ExtractDir $serverBin) (Join-Path $ExtractDir $ffmpegBin) (Join-Path $ExtractDir $ffprobeBin) 2>$null
}

# Verify tool binaries run
foreach ($tool in @($ffmpegBin, $ffprobeBin)) {
    $toolPath = Join-Path $ExtractDir $tool
    $versionOut = & $toolPath -version
    $code = $LASTEXITCODE
    $firstLine = ($versionOut | Select-Object -First 1)
    Write-Host "${tool}: $firstLine"
    if ($code -ne 0) {
        throw "$tool -version failed with exit code $code"
    }
}

if ($SkipSmokeTest) {
    Write-Host "Skipping background server smoke-test (-SkipSmokeTest specified)."
    return
}

# Background server smoke-test
Write-Host "Starting background server smoke-test on port $Port..."
$serverPath = (Resolve-Path (Join-Path $ExtractDir $serverBin)).Path
# A fresh directory per run: the cleanup below must only ever remove what this run created.
# Under the repo's git-ignored test-results/ (work drive), not the C: temp folder.
$smokeBase = if ($env:DUPESIFT_RELEASE_TMP) {
    $env:DUPESIFT_RELEASE_TMP
} else {
    Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'test-results/_tmp'
}
New-Item -ItemType Directory -Force -Path $smokeBase | Out-Null
$dataDir = Join-Path $smokeBase "dupesift-smoke-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $dataDir | Out-Null
$ffmpegDir = (Resolve-Path $ExtractDir).Path

$env:DUPESIFT_NO_BROWSER = "1"
$env:DUPESIFT_PORT = "$Port"
$env:DUPESIFT_DATA_DIR = $dataDir
$env:DUPESIFT_FFMPEG_DIR = $ffmpegDir

$process = Start-Process -FilePath $serverPath -PassThru
try { $null = $process.Handle } catch {}

try {
    $healthUri = "http://127.0.0.1:$Port/health"
    $shutdownUri = "http://127.0.0.1:$Port/api/rpc/shutdown_server"
    $resp = $null
    for ($i = 0; $i -lt 60 -and $null -eq $resp; $i++) {
        if ($process.HasExited) {
            throw "dupesift-server exited early with code $($process.ExitCode)"
        }
        try {
            $resp = Invoke-RestMethod -Uri $healthUri -Method Get -TimeoutSec 2
        } catch {
            Start-Sleep -Milliseconds 500
        }
    }
    if ($resp -ne "ok") {
        throw "Unexpected health response: $resp"
    }
    Write-Host "Health check passed with response: $resp"

    # /health answers before the database bootstrap finishes; RPCs return 503 until the phase is running
    # (the Linux v0.4.0 job hit this race). Wait for it so the smoke test also proves a fresh DB starts.
    $stateUri = "http://127.0.0.1:$Port/api/bootstrap/state"
    $phase = $null
    for ($i = 0; $i -lt 60 -and $phase -ne 'running'; $i++) {
        if ($process.HasExited) {
            throw "dupesift-server exited during bootstrap with code $($process.ExitCode)"
        }
        $phase = (Invoke-RestMethod -Uri $stateUri -Method Get -TimeoutSec 2).phase
        if ($phase -ne 'running') { Start-Sleep -Milliseconds 500 }
    }
    if ($phase -ne 'running') {
        throw "dupesift-server bootstrap did not reach running within 30s (phase: $phase)"
    }
    Write-Host "Bootstrap phase: running"

    $cliPath = (Resolve-Path (Join-Path $ExtractDir $cliBin)).Path
    & $cliPath --url "http://127.0.0.1:$Port" status | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "$cliBin status failed with exit code $LASTEXITCODE"
    }
    Write-Host "Packaged CLI status check passed."

    $shutdownResp = Invoke-RestMethod -Uri $shutdownUri -Method Post -Body "{}" -ContentType "application/json" -TimeoutSec 5
    Write-Host "Shutdown response: $($shutdownResp | ConvertTo-Json -Compress)"

    if (-not $process.WaitForExit(15000)) {
        throw "dupesift-server did not exit within 15s after shutdown"
    }
    if ($process.ExitCode -ne 0) {
        throw "dupesift-server exited with code $($process.ExitCode)"
    }
    Write-Host "dupesift-server stopped gracefully."
} finally {
    if (-not $process.HasExited) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    Remove-Item -Recurse -Force $dataDir -ErrorAction SilentlyContinue
}
