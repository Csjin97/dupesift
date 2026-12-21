param(
    [string]$RepoRoot
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = if ([string]::IsNullOrWhiteSpace($RepoRoot)) {
    Split-Path -Parent $PSScriptRoot
} else {
    (Resolve-Path -LiteralPath $RepoRoot).Path
}
$failures = [System.Collections.Generic.List[string]]::new()

function Read-RepoText([string]$relativePath) {
    return [IO.File]::ReadAllText((Join-Path $repoRoot $relativePath))
}

function Match-One([string]$relativePath, [string]$pattern, [string]$label) {
    $found = [regex]::Matches((Read-RepoText $relativePath), $pattern)
    if ($found.Count -ne 1) {
        $failures.Add("$label 값을 $relativePath 에서 정확히 하나 찾지 못했습니다.")
        return $null
    }
    return $found[0].Groups[1].Value
}

function Assert-Equal([string]$label, $expected, $actual, [string]$source) {
    if ($null -eq $actual -or "$expected" -ne "$actual") {
        $failures.Add("$label 불일치: 기준=$expected, $source=$actual")
    }
}

function Assert-CargoLockPackageVersions(
    [string]$relativePath,
    [string[]]$packageNames,
    [string]$expectedVersion
) {
    $lockText = Read-RepoText $relativePath
    foreach ($packageName in $packageNames) {
        $escapedName = [regex]::Escape($packageName)
        $pattern = "(?m)^\[\[package\]\]\r?\nname = `"$escapedName`"\r?\nversion = `"([^`"]+)`"\s*$"
        $found = [regex]::Matches($lockText, $pattern)
        if ($found.Count -ne 1) {
            $failures.Add("$relativePath 에서 $packageName package를 정확히 하나 찾지 못했습니다.")
        } elseif ($found[0].Groups[1].Value -ne $expectedVersion) {
            $failures.Add(
                "$relativePath package 버전 불일치: " +
                "$packageName 기준=$expectedVersion, lock=$($found[0].Groups[1].Value)"
            )
        }
    }
}

function Match-CiJobToolchain([string]$ciText, [string]$jobName) {
    $escapedJob = [regex]::Escape($jobName)
    $pattern = (
        '(?ms)^  ' + $escapedJob + ':\s*\r?\n' +
        '(?:(?!^  [A-Za-z0-9_-]+:\s*$).)*?' +
        '^\s+toolchain:\s*(\S+)\s*$'
    )
    $found = [regex]::Matches($ciText, $pattern)
    if ($found.Count -ne 1) {
        $failures.Add("CI $jobName job의 toolchain 값을 정확히 하나 찾지 못했습니다.")
        return $null
    }
    return $found[0].Groups[1].Value.Trim([char[]]@([char]34, [char]39))
}

$workspaceVersion = Match-One "Cargo.toml" '(?m)^\[workspace\.package\]\r?\nversion\s*=\s*"([^"]+)"' "워크스페이스 버전"
$appPackage = ConvertFrom-Json (Read-RepoText "app/package.json")
$appLockText = Read-RepoText "app/package-lock.json"
$appLockVersionMatch = [regex]::Match($appLockText, '(?m)^  "version": "([^"]+)"')
$appLockRootMatch = [regex]::Match($appLockText, '(?s)"packages"\s*:\s*\{\s*""\s*:\s*\{.*?"version"\s*:\s*"([^"]+)".*?"engines"\s*:\s*\{\s*"node"\s*:\s*"([^"]+)"')
$appLockVersion = if ($appLockVersionMatch.Success) { $appLockVersionMatch.Groups[1].Value } else { $null }
$appLockRootVersion = if ($appLockRootMatch.Success) { $appLockRootMatch.Groups[1].Value } else { $null }
$appLockNodeEngine = if ($appLockRootMatch.Success) { $appLockRootMatch.Groups[2].Value } else { $null }

Assert-Equal "앱 버전" $workspaceVersion $appPackage.version "app/package.json"
Assert-Equal "앱 버전" $workspaceVersion $appLockVersion "app/package-lock.json"
Assert-Equal "앱 버전" $workspaceVersion $appLockRootVersion "app/package-lock.json packages['']"

# From the workspace members, so a new crate (dupesift-cli was missing from a hand list) is checked too.
$membersBlock = [regex]::Match((Read-RepoText 'Cargo.toml'),'(?s)members\s*=\s*\[(.*?)\]').Groups[1].Value
$workspacePackages = @([regex]::Matches($membersBlock, '"crates/([\w-]+)"') | ForEach-Object { $_.Groups[1].Value })
if ($workspacePackages.Count -lt 2) { throw 'Cargo.toml workspace members not found' }
Assert-CargoLockPackageVersions "Cargo.lock" $workspacePackages $workspaceVersion

$rustProtocol = Match-One "crates/dupesift-ipc/src/protocol.rs" 'PROTOCOL_VERSION\s*:\s*u32\s*=\s*(\d+)' "Rust IPC 버전"
$tsProtocol = Match-One "app/src/daemon.ts" 'EXPECTED_PROTOCOL_VERSION\s*=\s*(\d+)' "TypeScript IPC 버전"
Assert-Equal "IPC 프로토콜" $rustProtocol $tsProtocol "app/src/daemon.ts"

$schemaDir = Join-Path $repoRoot "crates/dupesift-db/src/schema"
$schemaFiles = @(Get-ChildItem -LiteralPath $schemaDir -File -Filter "v*.sql")
$invalidSchemaNames = @($schemaFiles | Where-Object { $_.Name -notmatch '^v\d{3,}\.sql$' })
if ($invalidSchemaNames.Count -gt 0) {
    $failures.Add("DB 스키마 파일명 형식 오류: " + (($invalidSchemaNames | ForEach-Object Name) -join ", "))
}

$diskNames = @($schemaFiles | Where-Object { $_.Name -match '^v\d{3,}\.sql$' } | ForEach-Object Name | Sort-Object)
$diskVersions = @(
    $schemaFiles | ForEach-Object {
        $versionMatch = [regex]::Match($_.Name, '^v(\d+)\.sql$')
        if ($versionMatch.Success) {
            [int]$versionMatch.Groups[1].Value
        }
    } | Sort-Object
)
if ($diskVersions.Count -eq 0) {
    $failures.Add("DB 스키마 migration 파일을 찾지 못했습니다.")
    $latestSchema = $null
} else {
    $latestSchema = ($diskVersions | Measure-Object -Maximum).Maximum
}

$migrationsText = Read-RepoText "crates/dupesift-db/src/migrations.rs"
$registry = [regex]::Match(
    $migrationsText,
    '(?s)pub const MIGRATIONS:\s*&\[Migration\]\s*=\s*&\[(.*?)\];'
)
if (-not $registry.Success) {
    $failures.Add("crates/dupesift-db/src/migrations.rs에서 MIGRATIONS registry를 찾지 못했습니다.")
} else {
    $registryBody = $registry.Groups[1].Value
    $includeMatches = @([regex]::Matches(
        $registryBody,
        'include_str!\(\s*"schema/(v(\d{3,})\.sql)"\s*\)'
    ))
    $registeredNames = @($includeMatches | ForEach-Object { $_.Groups[1].Value })
    $declaredVersions = @(
        [regex]::Matches($registryBody, '(?m)^\s*version:\s*(\d+),\s*$') |
            ForEach-Object { [int]$_.Groups[1].Value }
    )

    $diskSignature = (@($diskNames | Sort-Object) -join "`n")
    $registrySignature = (@($registeredNames | Sort-Object) -join "`n")
    if ($diskSignature -ne $registrySignature) {
        $failures.Add(
            "DB 스키마 파일과 MIGRATIONS 등록 집합이 다릅니다. " +
            "파일=[$($diskNames -join ', ')], 등록=[$($registeredNames -join ', ')]"
        )
    }

    if ($declaredVersions.Count -ne $registeredNames.Count) {
        $failures.Add("MIGRATIONS의 version 선언 수와 include_str! 수가 다릅니다.")
    } elseif ($declaredVersions.Count -gt 0) {
        for ($i = 0; $i -lt $declaredVersions.Count; $i++) {
            $expected = $i + 1
            $fileVersion = [int]$includeMatches[$i].Groups[2].Value
            if ($declaredVersions[$i] -ne $expected -or $fileVersion -ne $expected) {
                $failures.Add(
                    "DB migration 순서 불일치: 위치=$expected, " +
                    "version=$($declaredVersions[$i]), 파일=$($registeredNames[$i])"
                )
                break
            }
        }
    }
}

$msrv = Match-One "Cargo.toml" '(?m)^rust-version\s*=\s*"([^"]+)"' "Rust MSRV"
$devToolchain = Match-One "rust-toolchain.toml" '(?m)^channel\s*=\s*"([^"]+)"' "고정 Rust 툴체인"
$ciText = Read-RepoText ".github/workflows/ci.yml"
$rustCiJobs = [ordered]@{
    'msrv-windows' = $msrv
    'msrv-linux' = $msrv
    'dev-toolchain-windows' = $devToolchain
    'dev-toolchain-linux' = $devToolchain
}
foreach ($entry in $rustCiJobs.GetEnumerator()) {
    $actualToolchain = Match-CiJobToolchain $ciText $entry.Key
    if ($null -ne $actualToolchain -and $actualToolchain -ne $entry.Value) {
        $failures.Add(
            "CI Rust 툴체인 불일치: job=$($entry.Key), " +
            "기준=$($entry.Value), CI=$actualToolchain"
        )
    }
}

# Release binaries and the Docker image are built with the pinned dev toolchain.
$releaseToolchains = [regex]::Matches((Read-RepoText ".github/workflows/release.yml"), '(?m)^\s+toolchain:\s*"?([^"\s]+)"?\s*$')
if ($releaseToolchains.Count -eq 0) {
    $failures.Add("release.yml 에서 Rust toolchain 값을 찾지 못했습니다.")
}
foreach ($m in $releaseToolchains) {
    Assert-Equal "릴리스 Rust 툴체인" $devToolchain $m.Groups[1].Value ".github/workflows/release.yml"
}
$dockerRust = Match-One "deploy/docker/Dockerfile" '(?m)^FROM rust:([0-9.]+)-' "Docker Rust 이미지"
Assert-Equal "Docker Rust 툴체인" $devToolchain $dockerRust "deploy/docker/Dockerfile"

$nodeEngine = [string]$appPackage.engines.node
Assert-Equal "Node.js 하한" $nodeEngine $appLockNodeEngine "app/package-lock.json packages[''].engines.node"
$nodeMinimum = [regex]::Match($nodeEngine, '^>=(\d+)\.(\d+)\.(\d+)$')
$expectedCiNode = $null
if (-not $nodeMinimum.Success) {
    $failures.Add("app/package.json engines.node는 >=MAJOR.MINOR.PATCH 형식이어야 합니다.")
} else {
    $minimumMajor = [uint64]$nodeMinimum.Groups[1].Value
    $minimumMinor = [uint64]$nodeMinimum.Groups[2].Value
    $minimumPatch = [uint64]$nodeMinimum.Groups[3].Value
    $expectedCiNode = "$minimumMajor.$minimumMinor"
    $minimumAxisFound = $false
    $ciNodeMatches = @([regex]::Matches($ciText, '(?m)^\s*node-version:\s*(\S+)\s*$'))
    if ($ciNodeMatches.Count -eq 0) {
        $failures.Add("CI Node.js 버전을 찾지 못했습니다.")
    }
    foreach ($ciNodeMatch in $ciNodeMatches) {
        $ciNode = $ciNodeMatch.Groups[1].Value.Trim([char[]]@([char]34, [char]39))
        $ciNodeVersion = [regex]::Match($ciNode, '^(\d+)\.(\d+)(?:\.(\d+))?$')
        if (-not $ciNodeVersion.Success) {
            $failures.Add("CI Node.js 버전 형식 오류: CI=$ciNode")
            continue
        }

        $ciMajor = [uint64]$ciNodeVersion.Groups[1].Value
        $ciMinor = [uint64]$ciNodeVersion.Groups[2].Value
        $hasExplicitPatch = $ciNodeVersion.Groups[3].Success
        $ciPatch = if ($hasExplicitPatch) {
            [uint64]$ciNodeVersion.Groups[3].Value
        } else {
            0
        }
        if ($ciMajor -eq $minimumMajor -and $ciMinor -eq $minimumMinor) {
            $minimumAxisFound = $true
        }

        $belowMinimum = (
            $ciMajor -lt $minimumMajor -or
            ($ciMajor -eq $minimumMajor -and $ciMinor -lt $minimumMinor) -or
            ($ciMajor -eq $minimumMajor -and $ciMinor -eq $minimumMinor -and
                $hasExplicitPatch -and $ciPatch -lt $minimumPatch)
        )
        if ($belowMinimum) {
            $failures.Add(
                "CI Node.js 하한 불일치: 기준=$nodeEngine, CI=$ciNode"
            )
        }
    }
    if (-not $minimumAxisFound) {
        $failures.Add("CI에 Node.js 최소 major.minor 축 $expectedCiNode 이 없습니다.")
    }
}

if ($failures.Count -gt 0) {
    # Not Write-Error: under ErrorActionPreference=Stop it terminates the script and the message was
    # sometimes lost when stderr is a pipe (about 1 in 4 runs of test-doc-baseline.ps1, 2026-12-02).
    [Console]::Error.WriteLine("프로젝트 기준선 검증 실패:`n- " + ($failures -join "`n- "))
    [Console]::Error.Flush()
    exit 1
}

$latestSchemaFormatted = if ($null -eq $latestSchema) { "unknown" } else { "{0:d3}" -f [int]$latestSchema }
Write-Host "프로젝트 기준선 검증 통과: app=$workspaceVersion, IPC=v$rustProtocol, DB=v$latestSchemaFormatted, Rust=$msrv/$devToolchain, Node=$nodeEngine"
