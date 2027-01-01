param([switch]$Online, [switch]$RustAnalyzer, [switch]$Svelte, [switch]$Context7)
. "$PSScriptRoot/ai-tools-common.ps1"
if ($env:OS -ne 'Windows_NT' -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw 'Requires Windows x64' }
New-Item -ItemType Directory -Force -Path $tools | Out-Null
$oldTemp = $env:TEMP
$oldTmp = $env:TMP
Push-Location $tools
try {
    $env:TEMP = $env:TMP = $tools
    foreach ($asset in $assets) {
        $name, $path, $digest, $binary = $asset
        if (Test-ToolHash "$name.exe" $binary) { continue }
        $archive = Split-Path $path -Leaf
        if (!(Test-ToolHash $archive $digest)) {
            if (!$Online) { throw "Missing verified $archive. Use -Online to allow download." }
            & curl.exe -fsSL --retry 2 "https://github.com/$path" -o $archive
            if ($LASTEXITCODE -or !(Test-ToolHash $archive $digest)) { throw "$name archive failed verification" }
        }
        $members = @(& tar.exe -tf $archive | Where-Object { $_ -match "^([\w-][\w.-]*/)?$name\.exe$" })
        if ($LASTEXITCODE -or $members.Count -ne 1) { throw "Unexpected archive: $archive" }
        & tar.exe -xf $archive --strip-components ($members[0].Split('/').Length - 1) $members[0]
        if ($LASTEXITCODE -or !(Test-ToolHash "$name.exe" $binary)) { throw "$name binary failed verification" }
    }
    Copy-Item "$spec/activate.ps1" -Destination $tools
    if (!(Test-ToolPackages)) {
        Copy-Item "$spec/package*.json" -Destination $tools
        $mode = if ($Online) { '--offline=false' } else { '--offline' }
        & npm.cmd ci $mode --cache ./npm-cache --prefix . --ignore-scripts --no-audit --no-fund
        if ($LASTEXITCODE -or !(Test-ToolPackages)) { throw 'npm ci failed' }
    }
    if ($RustAnalyzer) {
        if (!$Online) { throw 'Rust component installation requires -Online' }
        & rustup component add rust-analyzer
        if ($LASTEXITCODE) { throw 'rustup component add failed' }
    }
    if ($Svelte -or $Context7) {
        $existing = @(Get-ToolServers)
        if ($Svelte -and 'dupesift-svelte' -notin $existing.name) {
            & codex mcp add dupesift-svelte -- node "$tools/node_modules/@sveltejs/mcp/dist/index.mjs"
            if ($LASTEXITCODE) { throw 'Svelte registration failed' }
        }
        if ($Context7 -and 'context7' -notin $existing.name) {
            & codex mcp add context7 --url https://mcp.context7.com/mcp
            if ($LASTEXITCODE) { throw 'Context7 registration failed' }
        }
    }
} finally {
    Pop-Location
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
}
& "$PSScriptRoot/check-ai-tools.ps1"
