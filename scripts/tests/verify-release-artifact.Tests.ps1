# scripts/release/verify-release-artifact.ps1 단위 테스트
$ErrorActionPreference = 'Stop'
# release.yml runs the verifier under PowerShell 7, which differs from the local Windows PowerShell 5.1
# (e.g. the read-only $IsWindows that broke the v0.3.1 smoke test). Run this test under pwsh too.
if ($PSVersionTable.PSEdition -eq 'Desktop') {
    $pwsh = Get-Command pwsh -ErrorAction SilentlyContinue
    if ($pwsh) {
        & $pwsh.Source -NoProfile -ExecutionPolicy Bypass -File $PSCommandPath
        if ($LASTEXITCODE -ne 0) { throw 'verify-release-artifact tests failed under PowerShell 7' }
    } else {
        if ($env:CI) { throw 'pwsh not found: CI must check the release verifier under PowerShell 7' }
        Write-Warning 'pwsh not found: PowerShell 7 behavior of the release verifier is not checked'
    }
}
$repo =Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$script = Join-Path $repo 'scripts/release/verify-release-artifact.ps1'
$makeRelease = Join-Path $repo 'scripts/release/make-release.ps1'
# Fixtures live on the work drive, not in the system (C:) temp folder.
$tmpRoot = New-Item -ItemType Directory -Force (Join-Path $repo 'test-results/_tmp')

# The release tree is stripped and pruned, so publication may never skip testing that exact tree.
$makeReleaseSource = Get-Content -Raw $makeRelease
foreach ($command in @('git --work-tree=\$tmp add', 'git write-tree', 'git commit-tree', 'git update-ref', 'git tag -a')) {
    if ($makeReleaseSource -notmatch "(?m)$command[^\r\n]*\r?\n\s*if \(\`$LASTEXITCODE -ne 0\)") {
        throw "make-release: missing exit check for $command"
    }
}
$releaseFilesLine = [regex]::Match($makeReleaseSource, '(?m)^\s*\$releaseFiles = @\(([^)]*)\)').Groups[1].Value
foreach ($consumer in @('deploy/docker/Dockerfile', '.github/workflows/docker-publish.yml', '.github/workflows/release.yml')) {
    $commands = (Get-Content (Join-Path $repo $consumer) | Where-Object { $_ -notmatch '^\s*#' }) -join "`n"
    foreach ($reference in [regex]::Matches($commands, 'scripts/release/([\w.-]+\.(?:sh|ps1))')) {
        $scriptName = $reference.Groups[1].Value
        if (-not $releaseFilesLine.Contains("'$scriptName'")) { throw "Release tree drops $scriptName required by $consumer" }
    }
}
if ($makeReleaseSource -match '\$Verify|\[switch\]\s*\$Verify') {
    throw 'make-release: stripped release-tree verification must be mandatory, not optional'
}
foreach ($required in @('npm run check', 'npm run build', 'cargo build --workspace --release', 'cargo test --workspace')) {
    $index = $makeReleaseSource.IndexOf($required)
    $commitIndex = $makeReleaseSource.IndexOf('git commit-tree')
    if ($index -lt 0) {
        throw "make-release: mandatory stripped release-tree verification is missing '$required'"
    }
    if ($index -gt $commitIndex) {
        throw "make-release: '$required' must run before the release commit is created"
    }
}

# The comment strip must keep tool directives the stripped tree's own tests rely on
# (v0.5.0 attempt: 29 UI test files lost `// @vitest-environment jsdom` and failed).
$python = Get-Command python -ErrorAction SilentlyContinue
if ($python) {
    $stripDir = New-Item -ItemType Directory -Path "$tmpRoot/test-strip-$([guid]::NewGuid().ToString('N'))" -Force
    try {
        $sample = Join-Path $stripDir 'a.test.ts'
        [IO.File]::WriteAllText($sample, "// @vitest-environment jsdom`nconst x = 1;`n// plain note`n")
        & $python.Source -I (Join-Path $repo 'scripts/release/strip_comments.py') $stripDir.FullName
        if ($LASTEXITCODE -ne 0) { throw 'strip_comments.py failed' }
        $stripped = [IO.File]::ReadAllText($sample)
        if ($stripped -notmatch '@vitest-environment jsdom') { throw "strip_comments dropped the vitest environment directive: $stripped" }
        if ($stripped -match 'plain note') { throw "strip_comments kept an ordinary comment: $stripped" }
    } finally { Remove-Item -Recurse -Force $stripDir }
} else {
    if ($env:CI) { throw 'python not found: CI must check the release comment strip directives' }
    Write-Warning 'python not found: release comment strip directives are not checked'
}

# Read the current version so a version bump does not break this test.
$current = [regex]::Match((Get-Content -Raw (Join-Path $repo 'Cargo.toml')), '(?m)^\[workspace\.package\]\r?\nversion = "([^"]+)"').Groups[1].Value
if (-not $current) { throw 'Cargo.toml workspace version not found' }

# 1. 태그 검증
& $script -VerifyTag -Tag "v$current" -CargoTomlPath (Join-Path $repo 'Cargo.toml')
& $script -VerifyTag -Tag "server-v$current" -CargoTomlPath (Join-Path $repo 'Cargo.toml')
$tagFailed = $false
try {
    & $script -VerifyTag -Tag 'v9.9.9' -CargoTomlPath (Join-Path $repo 'Cargo.toml')
} catch {
    $tagFailed = $true
}
if (-not $tagFailed) { throw '잘못된 릴리스 태그를 거부하지 못함' }

# 2. 버전 검증
& $script -VerifyVersion -Version $current -CargoTomlPath (Join-Path $repo 'Cargo.toml')
$verFailed = $false
try {
    & $script -VerifyVersion -Version '9.9.9' -CargoTomlPath (Join-Path $repo 'Cargo.toml')
} catch {
    $verFailed = $true
}
if (-not $verFailed) { throw '잘못된 Cargo.toml 버전을 거부하지 못함' }

# 3. 제3자 고지문 신선도 검증
& $script -VerifyNotices

# 4. Docker 매니페스트 검증
$d = New-Item -ItemType Directory -Path "$tmpRoot/test-docker-manifest-$([guid]::NewGuid().ToString('N'))" -Force
try {
    'ref' | Set-Content (Join-Path $d 'image-reference.txt')
    'sha' | Set-Content (Join-Path $d 'source-commit.txt')
    'vaapi' | Set-Content (Join-Path $d 'vaapi-packages.txt')
    @(
        "intel-opencl-icd`t1"
        "libze-intel-gpu1`t1"
        "libze1`t1"
    ) | Set-Content (Join-Path $d 'installed-packages.txt')
    'notices' | Set-Content (Join-Path $d 'third-party-notices.txt')
    'ffmpeg' | Set-Content (Join-Path $d 'THIRD-PARTY-FFMPEG.txt')
    'onnx' | Set-Content (Join-Path $d 'THIRD-PARTY-ONNXRUNTIME.txt')
    'openvino' | Set-Content (Join-Path $d 'THIRD-PARTY-OPENVINO.txt')
    'model' | Set-Content (Join-Path $d 'THIRD-PARTY-PRECISE-SCAN.txt')
    '0' | Set-Content -NoNewline (Join-Path $d 'openvino-telemetry-opt-out.txt')
    $ffmpegManifest = Get-Content -Raw (Join-Path $repo 'vendor/ffmpeg/MANIFEST.toml')
    $ffmpegBlock = [regex]::Match($ffmpegManifest, '(?ms)^\[ffmpeg\.platforms\.linux-x86_64\]\s*(.*?)(?=^\[|\z)').Groups[1].Value
    $ffmpegSha = [regex]::Match($ffmpegBlock, '(?m)^\s*tarxz_sha256\s*=\s*"([^"]+)"').Groups[1].Value.ToLowerInvariant()
    "$ffmpegSha  ffmpeg-linux64-lgpl.tar.xz" | Set-Content (Join-Path $d 'ffmpeg-archive.sha256')
    'ffmpeg version n9.0.1' | Set-Content (Join-Path $d 'ffmpeg-version.txt')
    $modelJsonPath = Join-Path $repo 'vendor/models/model.json'
    $modelJson = Get-Content -Raw -Encoding UTF8 $modelJsonPath | ConvertFrom-Json
    $sha256 = [Security.Cryptography.SHA256]::Create()
    try {
        $modelJsonSha = [BitConverter]::ToString($sha256.ComputeHash([IO.File]::ReadAllBytes($modelJsonPath))).Replace('-', '')
    } finally {
        $sha256.Dispose()
    }
    $modelSha = ([string]$modelJson.onnx_sha256).ToUpperInvariant()
    $modelFile = [string]$modelJson.onnx_file
    $pcaSha = if ($modelJson.pca) { ([string]$modelJson.pca.sha256).ToUpperInvariant() } else { '' }
    $pcaFile = if ($modelJson.pca) { [string]$modelJson.pca.file } else { '' }
    $onnxManifest = Get-Content -Raw (Join-Path $repo 'vendor/onnxruntime/MANIFEST.toml')
    $runtimeLines = foreach ($section in @(
        'onnxruntime.platforms.linux-x86_64.runtime',
        'onnxruntime.platforms.linux-x86_64.openvino'
    )) {
        $block = [regex]::Match($onnxManifest, "(?ms)^\[$([regex]::Escape($section))\]\s*(.*?)(?=^\[|\z)").Groups[1].Value
        $extractBlock = [regex]::Match($block, '(?ms)^\s*extract\s*=\s*\[(.*?)\]').Groups[1].Value
        $hashBlock = [regex]::Match($block, '(?ms)^\s*extract_sha256\s*=\s*\[(.*?)\]').Groups[1].Value
        $paths = @([regex]::Matches($extractBlock, '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
        $hashes = @([regex]::Matches($hashBlock, '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
        for ($i = 0; $i -lt $paths.Count; $i++) {
            if (-not $paths[$i].StartsWith('runtimes/linux-x64/native/')) { continue }
            "$($hashes[$i])  runtime/$([IO.Path]::GetFileName($paths[$i]))"
        }
    }
    $modelHashLines = @(
        "$modelJsonSha  models/model.json"
        "$modelSha  models/$modelFile"
    )
    if ($pcaFile) { $modelHashLines += "$pcaSha  models/$pcaFile" }
    @(
        $runtimeLines
        $modelHashLines
    ) | Set-Content (Join-Path $d 'precise-assets.sha256')
    foreach ($package in @(
        [pscustomobject]@{ Section = 'onnxruntime.platforms.linux-x86_64.runtime'; File = 'onnxruntime-package.sha256' },
        [pscustomobject]@{ Section = 'onnxruntime.platforms.linux-x86_64.openvino'; File = 'openvino-package.sha256' }
    )) {
        $block = [regex]::Match($onnxManifest, "(?ms)^\[$([regex]::Escape($package.Section))\]\s*(.*?)(?=^\[|\z)").Groups[1].Value
        $packageSha = [regex]::Match($block, '(?m)^\s*nupkg_sha256\s*=\s*"([^"]+)"').Groups[1].Value
        $packageSha | Set-Content (Join-Path $d $package.File)
    }
    $licenseError = ''
    try {
        & $script -DockerManifestDir $d.FullName
    } catch {
        $licenseError = $_.Exception.Message
    }
    if ($licenseError -notmatch "'LICENSE' is missing") { throw "Missing Docker LICENSE accepted or wrong error: '$licenseError'" }
    Copy-Item (Join-Path $repo 'LICENSE') $d.FullName
    & $script -DockerManifestDir $d.FullName

    # 고정하지 않은 FFmpeg(예: 배포판 apt 빌드) 거부
    $pinnedFfmpegLine = Get-Content -Raw (Join-Path $d 'ffmpeg-archive.sha256')
    "$('0' * 64)  other-ffmpeg.tar.xz" | Set-Content (Join-Path $d 'ffmpeg-archive.sha256')
    $ffmpegPinFailed = $false
    try {
        & $script -DockerManifestDir $d.FullName
    } catch {
        $ffmpegPinFailed = $_.Exception.Message -match 'FFmpeg archive checksum'
    }
    if (-not $ffmpegPinFailed) { throw '고정하지 않은 Docker FFmpeg를 거부하지 못함' }
    Set-Content -NoNewline -Value $pinnedFfmpegLine (Join-Path $d 'ffmpeg-archive.sha256')

    # 파일 누락 시 실패 확인
    Remove-Item (Join-Path $d 'source-commit.txt')
    $manifestMissingFailed = $false
    try {
        & $script -DockerManifestDir $d.FullName
    } catch {
        $manifestMissingFailed = $true
    }
    if (-not $manifestMissingFailed) { throw 'Docker 매니페스트 파일 누락을 거부하지 못함' }

    # 빈 파일 시 실패 확인
    [IO.File]::WriteAllText((Join-Path $d 'source-commit.txt'), '')
    $manifestEmptyFailed = $false
    try {
        & $script -DockerManifestDir $d.FullName
    } catch {
        $manifestEmptyFailed = $true
    }
    if (-not $manifestEmptyFailed) { throw '빈 Docker 매니페스트 파일을 거부하지 못함' }
} finally {
    Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue
}

# 5. 아카이브 필수 파일 검증 (누락 시 실패 검사)
$pkgDir = New-Item -ItemType Directory -Path "$tmpRoot/test-pkg-$([guid]::NewGuid().ToString('N'))" -Force
$zip = "$tmpRoot/test-pkg-$([guid]::NewGuid().ToString('N')).zip"
# Only under PowerShell 7, for the same Expand-Archive reason as test 6 below.
if ($PSVersionTable.PSVersion.Major -ge 6) { try {
    # 필수 파일 중 ffmpeg.exe 누락
    'fake' | Set-Content (Join-Path $pkgDir 'dupesift-server.exe')
    'fake' | Set-Content (Join-Path $pkgDir 'dupesift.exe')
    'fake' | Set-Content (Join-Path $pkgDir 'ffprobe.exe')
    'fake' | Set-Content (Join-Path $pkgDir 'third-party-notices.txt')
    'fake' | Set-Content (Join-Path $pkgDir 'THIRD-PARTY-FFMPEG.txt')
    Compress-Archive -Path "$pkgDir/*" -DestinationPath $zip -Force

    $pkgError = ''
    try {
        & $script -ArchivePath $zip -Platform windows-x86_64 -SkipSmokeTest -ExtractDir (Join-Path $pkgDir 'out')
    } catch {
        $pkgError = $_.Exception.Message
    }
    if ($pkgError -notmatch 'ffmpeg\.exe missing') { throw "아카이브 필수 바이너리 누락을 거부하지 못함: '$pkgError'" }
} finally {
    Remove-Item -Recurse -Force $pkgDir, $zip -ErrorAction SilentlyContinue
} } else {
    Remove-Item -Recurse -Force $pkgDir -ErrorAction SilentlyContinue
}

# 6. LICENSE 누락 아카이브 거부(MIT 고지 필수)
$pkgDir = New-Item -ItemType Directory -Path "$tmpRoot/test-pkg-$([guid]::NewGuid().ToString('N'))" -Force
$zip = "$tmpRoot/test-pkg-$([guid]::NewGuid().ToString('N')).zip"
# Only under PowerShell 7: in Windows PowerShell 5.1 started from pwsh, Expand-Archive picks up
# PowerShell 7's Archive module from PSModulePath and fails before the LICENSE check runs.
if ($PSVersionTable.PSVersion.Major -ge 6) { try {
    foreach ($name in 'dupesift-server.exe', 'dupesift.exe', 'ffmpeg.exe', 'ffprobe.exe', 'third-party-notices.txt', 'THIRD-PARTY-FFMPEG.txt') {
        'fake' | Set-Content (Join-Path $pkgDir $name)
    }
    Compress-Archive -Path "$pkgDir/*" -DestinationPath $zip -Force
    $licenseError = ''
    try {
        & $script -ArchivePath $zip -Platform windows-x86_64 -SkipSmokeTest -ExtractDir (Join-Path $pkgDir 'out')
    } catch {
        $licenseError = $_.Exception.Message
    }
    if ($licenseError -notmatch 'LICENSE missing') { throw "LICENSE 누락을 거부하지 못함: '$licenseError'" }
} finally {
    Remove-Item -Recurse -Force $pkgDir, $zip -ErrorAction SilentlyContinue
} } else {
    Remove-Item -Recurse -Force $pkgDir -ErrorAction SilentlyContinue
}

Write-Host 'PASS: scripts/release/verify-release-artifact.ps1 모든 검증 기능 테스트 통과'
