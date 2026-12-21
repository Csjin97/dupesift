Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$verifier = Join-Path $PSScriptRoot "verify-doc-baseline.ps1"
# Fixtures on the work drive, not the system (C:) temp folder, also when run directly.
$tempBase = [IO.Path]::GetFullPath((Join-Path $repoRoot "test-results/_tmp"))
$tempRoot = Join-Path $tempBase ("dupesift-project-baseline-" + [guid]::NewGuid().ToString("N"))
$currentPowerShell = (Get-Process -Id $PID).Path
$utf8 = [Text.UTF8Encoding]::new($false)

$fixtureFiles = @(
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "app/package.json",
    "app/package-lock.json",
    "app/src/daemon.ts",
    "crates/dupesift-db/src/migrations.rs",
    "crates/dupesift-ipc/src/protocol.rs",
    ".github/workflows/ci.yml",
    ".github/workflows/release.yml",
    "deploy/docker/Dockerfile"
)

function New-Fixture([string]$name) {
    $fixture = Join-Path $tempRoot $name
    [IO.Directory]::CreateDirectory($fixture) | Out-Null
    foreach ($relativePath in $fixtureFiles) {
        $source = Join-Path $repoRoot $relativePath
        if (Test-Path $source) {
            $target = Join-Path $fixture $relativePath
            [IO.Directory]::CreateDirectory((Split-Path -Parent $target)) | Out-Null
            [IO.File]::Copy($source, $target, $true)
        }
    }
    $schemaSource = Join-Path $repoRoot "crates/dupesift-db/src/schema"
    $schemaTarget = Join-Path $fixture "crates/dupesift-db/src/schema"
    [IO.Directory]::CreateDirectory($schemaTarget) | Out-Null
    Get-ChildItem -LiteralPath $schemaSource -File -Filter "v*.sql" | ForEach-Object {
        [IO.File]::Copy($_.FullName, (Join-Path $schemaTarget $_.Name), $true)
    }
    return $fixture
}

function Read-FixtureText([string]$fixture, [string]$relativePath) {
    return [IO.File]::ReadAllText((Join-Path $fixture $relativePath))
}

function Match-FixtureOne(
    [string]$fixture,
    [string]$relativePath,
    [string]$pattern,
    [string]$label
) {
    $found = [regex]::Matches((Read-FixtureText $fixture $relativePath), $pattern)
    if ($found.Count -ne 1) {
        throw "$label 변형 대상이 정확히 하나가 아닙니다: $relativePath"
    }
    return $found[0]
}

function Replace-FixtureText(
    [string]$fixture,
    [string]$relativePath,
    [string]$old,
    [string]$new
) {
    $path = Join-Path $fixture $relativePath
    $text = [IO.File]::ReadAllText($path)
    if (-not $text.Contains($old)) {
        throw "테스트 변형 대상을 찾지 못했습니다: $relativePath / $old"
    }
    [IO.File]::WriteAllText($path, $text.Replace($old, $new), $utf8)
}

function Replace-FixtureMatch(
    [string]$fixture,
    [string]$relativePath,
    [System.Text.RegularExpressions.Match]$match,
    [string]$new
) {
    $path = Join-Path $fixture $relativePath
    $text = [IO.File]::ReadAllText($path)
    $updated = $text.Remove($match.Index, $match.Length).Insert($match.Index, $new)
    [IO.File]::WriteAllText($path, $updated, $utf8)
}

function Invoke-Verifier([string]$fixture) {
    $previousPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = "Continue"
        $output = & $currentPowerShell -NoProfile -ExecutionPolicy Bypass -File $verifier -RepoRoot $fixture 2>&1
        $exitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previousPreference
    }
    return [pscustomobject]@{
        ExitCode = $exitCode
        Output = ($output | Out-String).Trim()
    }
}

function Assert-Passes([string]$name, [scriptblock]$mutate) {
    $fixture = New-Fixture $name
    & $mutate $fixture
    $result = Invoke-Verifier $fixture
    if ($result.ExitCode -ne 0) {
        throw "$name 테스트는 통과해야 합니다.`n$($result.Output)"
    }
    Write-Host "PASS: $name"
}

function Assert-Fails([string]$name, [string]$expectedMessage, [scriptblock]$mutate) {
    $fixture = New-Fixture $name
    & $mutate $fixture
    $result = Invoke-Verifier $fixture
    if ($result.ExitCode -eq 0) {
        throw "$name 테스트는 실패해야 하지만 통과했습니다."
    }
    if ($result.Output -notmatch "프로젝트 기준선 검증 실패") {
        throw "$name 테스트가 예상하지 못한 오류로 실패했습니다(exit=$($result.ExitCode)).`n$($result.Output)"
    }
    if ($result.Output -notmatch [regex]::Escape($expectedMessage)) {
        throw "$name 테스트가 기대한 진단을 출력하지 않았습니다: $expectedMessage`n$($result.Output)"
    }
    Write-Host "PASS: $name"
}

try {
    [IO.Directory]::CreateDirectory($tempRoot) | Out-Null

    Assert-Passes "현재 기준선" { param($fixture) }

    Assert-Passes "상위 Node.js 축 허용" {
        param($fixture)
        $matches = @([regex]::Matches(
            (Read-FixtureText $fixture ".github/workflows/ci.yml"),
            '(?m)^\s*node-version:\s*(\S+)\s*$'
        ))
        if ($matches.Count -lt 2) {
            throw "상위 Node.js 축 변형에 필요한 CI 축을 찾지 못했습니다."
        }
        $match = $matches[-1]
        $replacement = $match.Value.Replace($match.Groups[1].Value, '"999.0"')
        Replace-FixtureMatch $fixture ".github/workflows/ci.yml" $match $replacement
    }

    Assert-Fails "앱 버전 불일치" "앱 버전 불일치" {
        param($fixture)
        $match = Match-FixtureOne $fixture "app/package.json" '(?m)^  "version": "([^"]+)",\s*$' "앱 버전"
        $current = $match.Groups[1].Value
        Replace-FixtureText $fixture "app/package.json" $match.Value ($match.Value.Replace($current, "$current-baseline-test"))
    }

    Assert-Fails "IPC 버전 불일치" "IPC 프로토콜 불일치" {
        param($fixture)
        $match = Match-FixtureOne $fixture "app/src/daemon.ts" 'EXPECTED_PROTOCOL_VERSION\s*=\s*(\d+)' "IPC 버전"
        $current = [uint64]$match.Groups[1].Value
        Replace-FixtureText $fixture "app/src/daemon.ts" $match.Value ($match.Value.Replace("$current", "$($current + 1)"))
    }

    Assert-Fails "DB migration 등록 누락" "등록 집합이 다릅니다" {
        param($fixture)
        $schemaDir = Join-Path $fixture "crates/dupesift-db/src/schema"
        $versions = @(
            Get-ChildItem -LiteralPath $schemaDir -File -Filter "v*.sql" | ForEach-Object {
                $match = [regex]::Match($_.Name, '^v(\d+)\.sql$')
                if ($match.Success) {
                    [int]$match.Groups[1].Value
                }
            }
        )
        $next = [int](($versions | Measure-Object -Maximum).Maximum) + 1
        $nextName = 'v{0:D3}.sql' -f $next
        [IO.File]::WriteAllText(
            (Join-Path $schemaDir $nextName),
            "-- unregistered test migration",
            $utf8
        )
    }

    Assert-Fails "DB migration 선언 버전 불일치" "DB migration 순서 불일치" {
        param($fixture)
        $match = Match-FixtureOne $fixture "crates/dupesift-db/src/migrations.rs" '(?ms)\A.*?(pub const MIGRATIONS:.*?version:\s*)(\d+)' "첫 migration version"
        $current = [uint64]$match.Groups[2].Value
        $prefixLength = $match.Groups[2].Index - $match.Index
        $replacement = $match.Value.Substring(0, $prefixLength) + ($current + 1)
        Replace-FixtureMatch $fixture "crates/dupesift-db/src/migrations.rs" $match $replacement
    }

    Assert-Fails "DB migration include 파일 불일치" "등록 집합이 다릅니다" {
        param($fixture)
        $matches = @([regex]::Matches(
            (Read-FixtureText $fixture "crates/dupesift-db/src/migrations.rs"),
            'include_str!\(\s*"schema/(v\d{3,}\.sql)"\s*\)'
        ))
        if ($matches.Count -eq 0) {
            throw "migration include 변형 대상을 찾지 못했습니다."
        }
        $match = $matches[0]
        $replacement = $match.Value.Replace($match.Groups[1].Value, "v999999.sql")
        Replace-FixtureMatch $fixture "crates/dupesift-db/src/migrations.rs" $match $replacement
    }

    Assert-Fails "Node.js 하한 불일치" "Node.js 하한 불일치" {
        param($fixture)
        $match = Match-FixtureOne $fixture "app/package.json" '"node": ">=(\d+)\.(\d+)\.(\d+)"' "Node.js 하한"
        $current = $match.Groups[0].Value
        $nextMinor = [int]$match.Groups[2].Value + 1
        $replacement = '"node": ">=' + $match.Groups[1].Value + ".$nextMinor." + $match.Groups[3].Value + '"'
        Replace-FixtureText $fixture "app/package.json" $current $replacement
    }

    Assert-Fails "Node.js 상위 버전만 사용" "최소 major.minor 축" {
        param($fixture)
        $matches = @([regex]::Matches(
            (Read-FixtureText $fixture ".github/workflows/ci.yml"),
            '(?m)^\s*node-version:\s*(\S+)\s*$'
        ) | Sort-Object Index -Descending)
        foreach ($match in $matches) {
            $replacement = $match.Value.Replace($match.Groups[1].Value, '"999.0"')
            Replace-FixtureMatch $fixture ".github/workflows/ci.yml" $match $replacement
        }
    }

    Assert-Fails "Node.js explicit patch 하한 미달" "Node.js 하한 불일치" {
        param($fixture)
        $engine = Match-FixtureOne $fixture "app/package.json" '"node": ">=(\d+)\.(\d+)\.(\d+)"' "Node.js 하한"
        $major = $engine.Groups[1].Value
        $minor = $engine.Groups[2].Value
        $patch = [uint64]$engine.Groups[3].Value
        $higherEngine = $engine.Value.Replace(
            ">=$major.$minor.$patch",
            ">=$major.$minor.$($patch + 1)"
        )
        Replace-FixtureMatch $fixture "app/package.json" $engine $higherEngine

        $lock = Match-FixtureOne $fixture "app/package-lock.json" '(?s)("packages"\s*:\s*\{\s*""\s*:\s*\{.*?"engines"\s*:\s*\{\s*"node"\s*:\s*")([^"]+)(")' "package-lock Node.js 하한"
        $updatedLock = $lock.Value.Replace(
            $lock.Groups[2].Value,
            ">=$major.$minor.$($patch + 1)"
        )
        Replace-FixtureMatch $fixture "app/package-lock.json" $lock $updatedLock

        $ciMatches = @([regex]::Matches(
            (Read-FixtureText $fixture ".github/workflows/ci.yml"),
            '(?m)^\s*node-version:\s*(\S+)\s*$'
        ))
        if ($ciMatches.Count -eq 0) {
            throw "CI Node.js 변형 대상을 찾지 못했습니다."
        }
        $ciMatch = $ciMatches[0]
        $explicit = $ciMatch.Value.Replace(
            $ciMatch.Groups[1].Value,
            ('"{0}.{1}.{2}"' -f $major, $minor, $patch)
        )
        Replace-FixtureMatch $fixture ".github/workflows/ci.yml" $ciMatch $explicit
    }

    Assert-Fails "고정 Rust CI 축 불일치" "job=dev-toolchain-linux" {
        param($fixture)
        $match = Match-FixtureOne $fixture ".github/workflows/ci.yml" '(?ms)(^  dev-toolchain-linux:\s*\r?\n(?:(?!^  [A-Za-z0-9_-]+:\s*$).)*?^\s+toolchain:\s*)(\S+)\s*$' "Linux 개발 툴체인"
        $replacement = $match.Value.Replace($match.Groups[2].Value, '"0.0.0"')
        Replace-FixtureMatch $fixture ".github/workflows/ci.yml" $match $replacement
    }

    Assert-Fails "루트 Cargo.lock 버전 불일치" "Cargo.lock package 버전 불일치" {
        param($fixture)
        $match = Match-FixtureOne $fixture "Cargo.lock" '(?m)^\[\[package\]\]\r?\nname = "dupesift-core"\r?\nversion = "([^"]+)"\s*$' "루트 lock package"
        $replacement = $match.Value.Replace(
            $match.Groups[1].Value,
            "$($match.Groups[1].Value)-baseline-test"
        )
        Replace-FixtureMatch $fixture "Cargo.lock" $match $replacement
    }

    Assert-Fails "Docker Rust 툴체인 불일치" "Docker Rust 툴체인 불일치" {
        param($fixture)
        $match = Match-FixtureOne $fixture "deploy/docker/Dockerfile" '(?m)^FROM rust:([0-9.]+)-' "Docker Rust 이미지"
        Replace-FixtureMatch $fixture "deploy/docker/Dockerfile" $match "FROM rust:1.89-"
    }

    Assert-Fails "릴리스 Rust 툴체인 불일치" "릴리스 Rust 툴체인 불일치" {
        param($fixture)
        $match = Match-FixtureOne $fixture ".github/workflows/release.yml" '(?m)^\s+toolchain:\s*"?[^"\s]+"?\s*$' "릴리스 툴체인"
        Replace-FixtureMatch $fixture ".github/workflows/release.yml" $match '          toolchain: "1.89"'
    }

    Write-Host "프로젝트 기준선 자체 테스트 통과"
} finally {
    $resolvedTemp = [IO.Path]::GetFullPath($tempRoot)
    if ($resolvedTemp.StartsWith($tempBase, [StringComparison]::OrdinalIgnoreCase) -and
        [IO.Directory]::Exists($resolvedTemp)) {
        [IO.Directory]::Delete($resolvedTemp, $true)
    }
}

# 예상 실패 검사의 마지막 하위 종료 코드를 현재 스크립트 성공 결과로 전파하지 않는다.
exit 0
