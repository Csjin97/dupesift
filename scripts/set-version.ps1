[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$')]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$paths = [ordered]@{
    rootCargo = Join-Path $repoRoot 'Cargo.toml'
    rootCargoLock = Join-Path $repoRoot 'Cargo.lock'
    packageJson = Join-Path $repoRoot 'app/package.json'
    packageLock = Join-Path $repoRoot 'app/package-lock.json'
}

function Replace-One {
    param([string]$Text, [string]$Pattern, [string]$Replacement, [string]$Label)
    $regex = [regex]::new($Pattern)
    if ($regex.Matches($Text).Count -ne 1) {
        throw "$Label 버전 위치가 정확히 하나가 아닙니다. 파일 형식을 확인하세요."
    }
    $regex.Replace($Text, $Replacement, 1)
}

function Replace-LockPackages {
    param(
        [string]$Text,
        [string[]]$PackageNames,
        [string]$ExpectedVersion,
        [string]$NewVersion,
        [string]$Label
    )
    foreach ($packageName in $PackageNames) {
        $escapedName = [regex]::Escape($packageName)
        $pattern = "(?m)(^\[\[package\]\]\r?\nname = `"$escapedName`"\r?\nversion = `")([^`"]+)(`"\s*$)"
        $regex = [regex]::new($pattern)
        $matches = $regex.Matches($Text)
        if ($matches.Count -ne 1) {
            throw "$Label의 $packageName 항목이 정확히 하나가 아닙니다."
        }
        if ($matches[0].Groups[2].Value -ne $ExpectedVersion) {
            throw "$Label의 $packageName 버전이 기준 버전 $ExpectedVersion와 일치하지 않습니다."
        }
        $replacement = '${1}' + $NewVersion + '${3}'
        $Text = $regex.Replace($Text, $replacement, 1)
    }
    $Text
}

$original = @{}
foreach ($entry in $paths.GetEnumerator()) {
    $original[$entry.Key] = [IO.File]::ReadAllText($entry.Value, [Text.Encoding]::UTF8)
}

$workspaceVersionMatch = [regex]::Match($original.rootCargo, '(?m)^\[workspace\.package\]\r?\nversion = "([^"]+)"')
if (-not $workspaceVersionMatch.Success) {
    throw 'Cargo.toml의 workspace.package.version을 찾지 못했습니다.'
}
$oldVersion = $workspaceVersionMatch.Groups[1].Value
# Local workspace packages are the lock entries without a registry `source`. A hand-kept list missed
# dupesift-server (0.3.1 bump, 2026-11-16).
$workspacePackages = @(
    ($original.rootCargoLock -split '(?m)^\[\[package\]\]\r?\n') |
        Where-Object { $_ -match '(?m)^name = "([^"]+)"' -and $_ -notmatch '(?m)^source = ' } |
        ForEach-Object { [regex]::Match($_, '(?m)^name = "([^"]+)"').Groups[1].Value }
)
if ($workspacePackages.Count -eq 0) { throw 'Cargo.lock에서 workspace 패키지를 찾지 못했습니다.' }
$updated = @{}
$replacement2 = '${1}' + $Version + '${2}'
$updated.rootCargo = Replace-One $original.rootCargo '(?m)(^\[workspace\.package\]\r?\nversion = ")[^"]+(")' $replacement2 'Cargo.toml'
$updated.rootCargoLock = Replace-LockPackages $original.rootCargoLock $workspacePackages $oldVersion $Version 'Cargo.lock'
$updated.packageJson = Replace-One $original.packageJson '(?m)(^  "version": ")[^"]+("\s*,\s*$)' $replacement2 'app/package.json'
$lockTop = Replace-One $original.packageLock '\A(\{\r?\n  "name": "dupesift-ui",\r?\n  "version": ")[^"]+(")' $replacement2 'app/package-lock.json 최상위'
$updated.packageLock = Replace-One $lockTop '(?m)(^    "": \{\r?\n      "name": "dupesift-ui",\r?\n      "version": ")[^"]+(")' $replacement2 'app/package-lock.json 루트 패키지'

if (-not $PSCmdlet.ShouldProcess($repoRoot, "앱 버전을 $Version(으)로 동기화")) {
    return
}

$written = [System.Collections.Generic.List[string]]::new()
try {
    foreach ($entry in $paths.GetEnumerator()) {
        [IO.File]::WriteAllText($entry.Value, $updated[$entry.Key], [Text.UTF8Encoding]::new($false))
        $written.Add($entry.Key)
    }

    $powerShellHost = (Get-Process -Id $PID).Path
    & $powerShellHost -NoProfile -File (Join-Path $PSScriptRoot 'verify-doc-baseline.ps1')
    if ($LASTEXITCODE -ne 0) {
        throw '버전 동기화 후 프로젝트 기준선 검증에 실패했습니다.'
    }
} catch {
    foreach ($key in $written) {
        [IO.File]::WriteAllText($paths[$key], $original[$key], [Text.UTF8Encoding]::new($false))
    }
    throw
}

Write-Host "앱 버전 동기화 완료: $Version"
Write-Host '다음 배포 전에 제3자 고지문을 재생성하세요: python scripts/gen-third-party-notices.py'
