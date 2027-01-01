$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
$tools = Join-Path $repo 'data/harness-tools'
$spec = Join-Path $repo 'harness/tools'
$assets = @(
    @('actionlint', 'rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_windows_amd64.zip',
      '6e7241b51e6817ea6a047693d8e6fed13b31819c9a0dd6c5a726e1592d22f6e9','54CA21BE3DE4C7CFA26914AA8B61BD76BF573EF3CAAC5F80D110558CDF241718'),
    @('cargo-deny', 'EmbarkStudios/cargo-deny/releases/download/0.22.3/cargo-deny-0.22.3-x86_64-pc-windows-msvc.tar.gz',
      '244ce1116e926a0c16dec32fffcaac92f6580c14768c8609c3be6861291d724c','634EDBB3B40146EDAD493C73167F40D39F83635488282B2EE16CE122119B2552'),
    @('gitleaks', 'gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_windows_x64.zip',
      'd29144deff3a68aa93ced33dddf84b7fdc26070add4aa0f4513094c8332afc4e','17157E2EE8B76FC8B1D8BEE607A250E34B8A8023C8BC81822D4B5EE4D78FCB7C')
)
function Test-ToolHash($File, $Expected) {
    (Test-Path -LiteralPath $File -PathType Leaf) -and (Get-FileHash -LiteralPath $File).Hash -eq $Expected
}
function Test-ToolPackages {
    $packages = (Get-Content "$spec/package.json" -Raw | ConvertFrom-Json).dependencies
    foreach ($entry in $packages.PSObject.Properties) {
        $file = "$tools/node_modules/$($entry.Name)/package.json"
        if (!(Test-Path $file) -or (Get-Content $file -Raw | ConvertFrom-Json).version -ne $entry.Value) { return $false }
    }
    if (!(Test-Path "$tools/package-lock.json")) { return $false }
    return ((Get-Content "$tools/package-lock.json" -Raw).Replace("`r","") -ceq (Get-Content "$spec/package-lock.json" -Raw).Replace("`r",""))
}
function Get-ToolServers {
    $json = & codex mcp list --json
    if ($LASTEXITCODE) { throw 'codex mcp list failed' }
    ($json -join [Environment]::NewLine) | ConvertFrom-Json
}
