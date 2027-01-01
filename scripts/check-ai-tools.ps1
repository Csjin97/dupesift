. "$PSScriptRoot/ai-tools-common.ps1"
foreach ($asset in $assets) {
    $name = $asset[0]
    if (!(Test-ToolHash "$tools/$name.exe" $asset[3])) { throw "Missing or unexpected $name.exe" }
    Write-Output "$name SHA256 OK"
}
if (!(Test-ToolPackages)) { throw 'Check the npm tool versions and lockfile' }
foreach ($cli in 'playwright-cli','svelte-mcp') {
    if (!(Test-Path "$tools/node_modules/.bin/$cli.cmd")) { throw "Missing $cli" }
}
Write-Output 'Playwright and Svelte packages OK'
if (Get-Command rust-analyzer -ErrorAction SilentlyContinue) {
    try { $version = & rust-analyzer --version 2>$null } catch { $version = $null }
    if ($version -and !$LASTEXITCODE) { Write-Output $version }
    else { Write-Warning 'Rust Analyzer component unavailable' }
} else { Write-Warning 'Rust Analyzer unavailable' }
if (Get-Command codex -ErrorAction SilentlyContinue) {
    $servers = @(Get-ToolServers)
    foreach ($name in 'dupesift-svelte','context7') {
        $server = $servers | Where-Object name -eq $name
        if ($server.enabled) { Write-Output "$name registered" }
        else { Write-Warning "$name not enabled" }
    }
} else { Write-Warning 'Codex CLI unavailable' }
