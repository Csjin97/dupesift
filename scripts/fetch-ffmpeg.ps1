
[CmdletBinding()]
param(
    [string]$Platform = $(if ($IsLinux) { 'linux-x86_64' } else { 'windows-x86_64' }),
    [switch]$Force,
    # 업스트림 대신 MANIFEST의 mirror_url(Release)에서 받는다. 미러가 살아 있는지 확인할 때 쓴다.
    [switch]$UseMirror
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$manifestPath = Join-Path $repoRoot 'vendor/ffmpeg/MANIFEST.toml'
if (-not (Test-Path $manifestPath)) { throw "manifest not found: $manifestPath" }
$manifest = Get-Content $manifestPath -Raw

$escaped = [regex]::Escape($Platform)
$blockMatch = [regex]::Match(
    $manifest,
    "(?ms)^\[ffmpeg\.platforms\.$escaped\]\s*(.*?)(?=^\[|\z)"
)
if (-not $blockMatch.Success) { throw "platform '$Platform' not pinned in $manifestPath" }
$block = $blockMatch.Groups[1].Value

function Get-Field([string]$name, [string]$text) {
    $m = [regex]::Match($text, "(?m)^\s*$name\s*=\s*`"([^`"]+)`"")
    if (-not $m.Success) { throw "field '$name' missing for platform '$Platform'" }
    return $m.Groups[1].Value
}

$url = Get-Field 'url' $block
$mirrorMatch = [regex]::Match($block, "(?m)^\s*mirror_url\s*=\s*`"([^`"]+)`"")
$mirrorUrl = if ($mirrorMatch.Success) { $mirrorMatch.Groups[1].Value } else { '' }

$isZip   = $url -match '\.zip$'
$isTarXz = $url -match '\.tar\.xz$'
if (-not $isZip -and -not $isTarXz) {
    throw "Unrecognised archive format for URL: $url (expected .zip or .tar.xz)"
}
$checksumField = if ($isZip) { 'zip_sha256' } else { 'tarxz_sha256' }
$sha256 = (Get-Field $checksumField $block).ToUpperInvariant()

$extractMatch = [regex]::Match($block, "(?ms)extract\s*=\s*\[(.*?)\]")
if (-not $extractMatch.Success) { throw "field 'extract' missing for platform '$Platform'" }
$extract = [regex]::Matches($extractMatch.Groups[1].Value, "`"([^`"]+)`"") | ForEach-Object { $_.Groups[1].Value }

$destDir = Join-Path $repoRoot "vendor/ffmpeg/$Platform"
New-Item -ItemType Directory -Force -Path $destDir | Out-Null

$present = $extract | ForEach-Object { Test-Path (Join-Path $destDir $_) }
$stampPath = Join-Path $destDir '.archive-sha256'
$stagedSha256 = if (Test-Path $stampPath) {
    (Get-Content $stampPath -Raw).Trim().ToUpperInvariant()
} else {
    ''
}
if (($present -notcontains $false) -and ($stagedSha256 -eq $sha256) -and -not $Force) {
    Write-Host "ffmpeg bundle already present in $destDir (use -Force to refresh)."
    return
}

# 갱신을 시작하면 이전 stamp부터 지운다. 아래 어느 단계가 실패해도 다음 실행이
# 반쯤 갱신된 staging을 "이미 준비됨"으로 재사용하지 않고 처음부터 다시 받는다.
if (Test-Path $stampPath) { Remove-Item $stampPath -Force }

# 동시 실행이 같은 임시 파일을 덮지 않게 실행마다 고유 이름을 쓴다.
$ext = if ($isZip) { '.zip' } else { '.tar.xz' }
$tmp = Join-Path $destDir ("_download-" + [guid]::NewGuid().ToString('N') + $ext)
# 어느 단계에서 실패해도 임시 아카이브를 남기지 않는다(실행마다 이름이 달라 쌓인다).
trap {
    if ($tmp -and (Test-Path $tmp)) { Remove-Item $tmp -Force -ErrorAction SilentlyContinue }
    break
}
Write-Host "Downloading $url"
$ProgressPreference = 'SilentlyContinue'
try {
    if ($UseMirror) { throw "upstream skipped (-UseMirror)" }
    Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing
} catch {
    # 업스트림이 빌드를 지우면 미러에서 받는다. gh로 받는다(저장소가 private이던 때 인증이 필요해 정한 방식).
    $upstreamError = $_
    $m = [regex]::Match($mirrorUrl, '^https://github\.com/([^/]+/[^/]+)/releases/download/([^/]+)/([^/]+)$')
    if (-not $m.Success -or -not (Get-Command gh -ErrorAction SilentlyContinue)) { throw $upstreamError }
    Write-Host "Upstream download failed ($($upstreamError.Exception.Message)); trying mirror $mirrorUrl"
    if (Test-Path $tmp) { Remove-Item $tmp -Force }
    & gh release download $m.Groups[2].Value --repo $m.Groups[1].Value --pattern $m.Groups[3].Value --output $tmp
    if ($LASTEXITCODE -ne 0) { throw "mirror download failed (gh exit $LASTEXITCODE) after upstream error: $($upstreamError.Exception.Message)" }
}

$actual = (Get-FileHash $tmp -Algorithm SHA256).Hash.ToUpperInvariant()
if ($actual -ne $sha256) {
    Remove-Item $tmp -Force
    throw "SHA-256 mismatch for $Platform`n  expected $sha256`n  actual   $actual`nUpstream bytes changed; refusing to ship an unpinned ffmpeg."
}
Write-Host "Checksum OK ($sha256)"

if ($isZip) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($tmp)
    try {
        foreach ($name in $extract) {
            $entry = $archive.Entries | Where-Object { $_.FullName -match "/bin/$([regex]::Escape($name))$" } | Select-Object -First 1
            if (-not $entry) { throw "archive does not contain bin/$name" }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $destDir $name), $true)
            Write-Host "Extracted $name ($($entry.Length) bytes)"
        }
    } finally {
        $archive.Dispose()
        Remove-Item $tmp -Force
    }
} else {
    $destDirUnix = $destDir -replace '\\', '/'

    if ($IsLinux) {
        $tarArgs = @('-xf', $tmp, '-C', $destDir, '--wildcards')
        foreach ($name in $extract) { $tarArgs += "*/bin/$name" }
        & tar @tarArgs
        if ($LASTEXITCODE -ne 0) { throw "tar failed with exit code $LASTEXITCODE" }
        foreach ($name in $extract) {
            $nested = Get-ChildItem $destDir -Recurse -Filter $name | Select-Object -First 1
            if ($nested -and $nested.FullName -ne (Join-Path $destDir $name)) {
                Move-Item $nested.FullName (Join-Path $destDir $name) -Force
            }
            & chmod +x (Join-Path $destDir $name)
            if ($LASTEXITCODE -ne 0) { throw "chmod failed for $name with exit code $LASTEXITCODE" }
            Write-Host "Extracted $name ($((Get-Item (Join-Path $destDir $name)).Length) bytes)"
        }
        Get-ChildItem $destDir -Directory | Remove-Item -Recurse -Force
    } else {
        $tmpWsl     = (& wsl wslpath -u $tmp.Replace('\', '/')) 2>$null
        if (-not $tmpWsl) { $tmpWsl = '/mnt/' + ($tmp -replace '\\','/' -replace '^([A-Za-z]):','$1').ToLower() }
        $tmpWsl = $tmpWsl.Trim()
        $destWsl = (& wsl wslpath -u $destDirUnix) 2>$null
        if (-not $destWsl) { $destWsl = '/mnt/' + ($destDirUnix -replace '^([A-Za-z]):','$1').ToLower() }
        $destWsl = $destWsl.Trim()

        $extractPatterns = ($extract | ForEach-Object { "'*/bin/$_'" }) -join ' '
        $chmodTargets = ($extract | ForEach-Object { "'$destWsl/$_'" }) -join ' '
        $script = "set -e; mkdir -p '$destWsl'; tar -xf '$tmpWsl' -C '$destWsl' --wildcards --strip-components=2 $extractPatterns; chmod +x $chmodTargets"
        wsl -- bash -c $script
        if ($LASTEXITCODE -ne 0) { throw "WSL extraction failed with exit code $LASTEXITCODE" }
        foreach ($name in $extract) {
            Write-Host "Extracted $name ($((Get-Item (Join-Path $destDir $name)).Length) bytes)"
        }
    }
    Remove-Item $tmp -Force
}
# 이전 핀의 라이브러리처럼 목록에 없는 파일은 지운다. 릴리스 패키징이 이 폴더를 그대로 복사한다.
# 동시 실행이 받고 있는 임시 아카이브(_download-*)는 건드리지 않는다.
Get-ChildItem $destDir -File -Force |
    Where-Object { $extract -notcontains $_.Name -and $_.Name -ne '.archive-sha256' -and $_.Name -notlike '_download-*' } |
    ForEach-Object {
        Write-Host "Removing stale $($_.Name)"
        # 실행 중인 프로그램이 잡고 있으면 지우지 못한다. 받은 번들은 정상이므로 실패로 만들지 않는다.
        try { Remove-Item $_.FullName -Force -ErrorAction Stop } catch { Write-Warning "could not remove stale $($_.Name): $($_.Exception.Message)" }
    }
# stamp는 필수 파일이 모두 있고 비어 있지 않음을 확인한 마지막에만 쓴다.
foreach ($name in $extract) {
    $file = Join-Path $destDir $name
    if (-not (Test-Path $file) -or (Get-Item $file).Length -eq 0) {
        throw "staged bundle is missing $name after extraction"
    }
}
[System.IO.File]::WriteAllText($stampPath, "$sha256`n", [System.Text.UTF8Encoding]::new($false))
Write-Host "ffmpeg bundle ready in $destDir"
