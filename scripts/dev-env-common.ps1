# Shared path/provenance boundary. No workload runs when this file is loaded.
function Get-DevHash([string]$Path) {
    if (Get-Command Get-FileHash -ErrorAction SilentlyContinue) {
        return (Get-FileHash -LiteralPath $Path -Algorithm SHA256 -ErrorAction Stop).Hash.ToLowerInvariant()
    }
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $stream = [IO.File]::OpenRead($Path)
        try {
            return ([BitConverter]::ToString($sha.ComputeHash($stream))).Replace('-', '').ToLowerInvariant()
        } finally {
            $stream.Close()
        }
    } finally {
        $sha.Dispose()
    }
}
function Write-DevJson([string]$Path, $Value) {
    [IO.File]::WriteAllText($Path, ($Value | ConvertTo-Json -Depth 40), [Text.UTF8Encoding]::new($false))
}
# Records keep ISO timestamps as text. PowerShell 7's ConvertFrom-Json turns them into culture-formatted
# DateTime values while Windows PowerShell 5.1 keeps strings; read through here so both behave the same.
function Read-DevJson([string]$Path) {
    $text = Get-Content -LiteralPath $Path -Raw -Encoding UTF8 -ErrorAction Stop
    if ((Get-Command ConvertFrom-Json).Parameters.ContainsKey('DateKind')) { return $text | ConvertFrom-Json -DateKind String }
    return ConvertTo-StringDates ($text | ConvertFrom-Json)
}
function ConvertTo-StringDates($Value) {
    if ($Value -is [datetime]) { return $Value.ToString('s', [Globalization.CultureInfo]::InvariantCulture) }
    if ($Value -is [System.Collections.IList]) { return @($Value | ForEach-Object { ConvertTo-StringDates $_ }) }
    if ($Value -is [System.Management.Automation.PSCustomObject]) {
        foreach ($prop in $Value.PSObject.Properties) { $prop.Value = ConvertTo-StringDates $prop.Value }
    }
    return $Value
}
function Invoke-DevGit([string]$Workspace, [string[]]$Arguments) {
    $value = & git -C $Workspace @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { throw 'Invalid source workspace; use -Workspace with this checkout root.' }
    return ($value -join "`n").Trim()
}
function Assert-DevNoLinks([string]$Path) {
    $p = [IO.Path]::GetFullPath($Path)
    while ($p) {
        $item=Get-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue
        if ($item) {
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw 'Linked path is unsupported; provide an ordinary owned directory (do not remove shared links automatically).'
            }
        }
        $p = Split-Path -Parent $p
    }
}
function Test-DevChild([string]$Path, [string]$Parent) {
    [IO.Path]::GetFullPath($Path).StartsWith(([IO.Path]::GetFullPath($Parent).TrimEnd('\','/') + [IO.Path]::DirectorySeparatorChar), [StringComparison]::OrdinalIgnoreCase)
}
function Get-DevContext {
    param([string]$Workspace, [string]$Config = '', [string]$CommonRoot = '')
    $workspacePath = [IO.Path]::GetFullPath($Workspace).TrimEnd('\','/')
    $top = Invoke-DevGit $workspacePath @('rev-parse','--show-toplevel')
    if ([IO.Path]::GetFullPath($top).TrimEnd('\','/') -ne $workspacePath -or -not (Test-Path (Join-Path $workspacePath 'Cargo.toml'))) {
        throw 'Source workspace must be the repository root; use -Workspace.'
    }
    $commonGit = Invoke-DevGit $workspacePath @('rev-parse','--path-format=absolute','--git-common-dir')
    if (-not $CommonRoot) { $CommonRoot = Split-Path -Parent $commonGit }
    if (-not $Config) { $Config = Join-Path $commonGit 'dupesift-dev-env.json' }
    $map = $null
    if (Test-Path -LiteralPath $Config) {
        $map = Read-DevJson $Config
        if ($map.schema -ne 1) { throw 'Unsupported local map; use schema 1.' }
    }
    $store = Join-Path $commonGit 'dupesift-artifacts'
    $ffmpeg = Join-Path $CommonRoot 'vendor/ffmpeg/windows-x86_64'
    if ($map -and $map.artifactRoot) { $store = $map.artifactRoot }
    if ($map -and $map.ffmpeg) { $ffmpeg = $map.ffmpeg }
    foreach ($p in @($store,$ffmpeg,$Config)) { if (-not [IO.Path]::IsPathRooted($p)) { throw 'Local map paths must be absolute; fix the map once.' } }
    [pscustomobject]@{ Workspace=$workspacePath; CommonGit=$commonGit; CommonRoot=$CommonRoot; Config=$Config; Map=$map;
        ArtifactRoot=$store; Ffmpeg=$ffmpeg; Output=(Join-Path $workspacePath 'data/dev-env') }
}
function Assert-DevRunner($Context, [string]$Runner) {
    if (-not (Test-DevChild $Runner (Join-Path $Context.Workspace 'scripts'))) { throw 'Cross-worktree runner/source mismatch; use the source workspace entry.' }
}
function Assert-DevOwnedPath($Context, [string]$Path) {
    if (-not ((Test-DevChild $Path (Join-Path $Context.Workspace 'data')) -or (Test-DevChild $Path (Join-Path $Context.Workspace 'test-results')))) {
        throw 'Output must be owned under this workspace data/ or test-results/.'
    }
    Assert-DevNoLinks $Path
}
function Assert-DevNewRun($Context, [string]$Path) {
    Assert-DevOwnedPath $Context $Path
    if (Test-Path -LiteralPath $Path) { throw 'Run path exists; choose a new run ID. Existing evidence is never deleted.' }
}
function Assert-DevClean($Context) {
    if (Invoke-DevGit $Context.Workspace @('status','--porcelain','--untracked-files=normal')) {
        throw 'Dirty source; commit the intended changes before preparing/building provenance.'
    }
    Assert-DevTarget $Context | Out-Null
    foreach ($name in @('app/node_modules','app/dist')) { Assert-DevNoLinks (Join-Path $Context.Workspace $name) }
    if ($env:CARGO_TARGET_DIR) {
        $requestedTarget=$env:CARGO_TARGET_DIR
        if (-not [IO.Path]::IsPathRooted($requestedTarget)) {$requestedTarget=Join-Path $Context.Workspace $requestedTarget}
        if ([IO.Path]::GetFullPath($requestedTarget) -ne (Join-Path $Context.Workspace 'target')) { throw 'Shared/external CARGO_TARGET_DIR is unsupported; unset it to use the owned target.' }
    }
}
function Assert-DevTarget($Context) {
    $target=Join-Path $Context.Workspace 'target'
    $item=Get-Item -LiteralPath $target -Force -ErrorAction SilentlyContinue
    $physical=$target
    if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        $physical=[IO.Path]::GetFullPath(@($item.Target)[0])
        $owned=@($Context.Map.ownedTargets | Where-Object { $_.workspace -eq $Context.Workspace -and $_.path -eq $physical })
        if ($owned.Count -ne 1 -or -not (Test-Path -LiteralPath $physical -PathType Container)) { throw 'Target link lacks explicit ownership or is broken; record this exclusive workspace/physical target in local ownedTargets.' }
        Assert-DevNoLinks $physical
        foreach ($other in @($Context.Map.ownedTargets)) { if ($other.workspace -ne $Context.Workspace -and $other.path -eq $physical) { throw 'Shared writable target is forbidden; correct ownedTargets.' } }
    } else { Assert-DevNoLinks $target }
    $worktrees=Invoke-DevGit $Context.Workspace @('worktree','list','--porcelain')
    foreach ($line in ($worktrees -split "`n")) {
        if (-not $line.StartsWith('worktree ')) { continue }
        $otherRoot=[IO.Path]::GetFullPath($line.Substring(9))
        if ($otherRoot -eq $Context.Workspace) { continue }
        $otherPath=Join-Path $otherRoot 'target'; $otherItem=Get-Item -LiteralPath $otherPath -Force -ErrorAction SilentlyContinue
        if ($otherItem -and ($otherItem.Attributes -band [IO.FileAttributes]::ReparsePoint)) { $otherPath=[IO.Path]::GetFullPath(@($otherItem.Target)[0]) }
        if ($otherPath -eq $physical) { throw 'Another worktree uses this writable target; stop and assign separate owned targets.' }
    }
    $physical
}
function Get-DevInventory([string]$Directory) {
    Assert-DevNoLinks $Directory
    if (-not (Test-Path -LiteralPath $Directory -PathType Container)) { throw 'Missing input directory; configure its existing location.' }
    $prefix = [IO.Path]::GetFullPath($Directory).TrimEnd('\','/') + [IO.Path]::DirectorySeparatorChar
    Get-ChildItem -LiteralPath $Directory -Recurse -Directory -Force | ForEach-Object { Assert-DevNoLinks $_.FullName }
    @(Get-ChildItem -LiteralPath $Directory -Recurse -File -Force | Sort-Object FullName | ForEach-Object {
        Assert-DevNoLinks $_.FullName
        [ordered]@{ path=$_.FullName.Substring($prefix.Length).Replace('\','/'); bytes=$_.Length; sha256=(Get-DevHash $_.FullName) }
    })
}
function Assert-DevInventory([string]$Directory, $Inventory) {
    $actual = @(Get-DevInventory $Directory)
    if ($actual.Count -ne @($Inventory).Count) { throw 'Input inventory/hash drift; prepare the requested prerequisite again.' }
    $expected=@{}
    foreach ($item in $Inventory) { if ($expected.ContainsKey($item.path)) { throw 'Duplicate inventory path.' }; $expected[$item.path]=$item.sha256 }
    foreach ($item in $actual) {
        if (-not $expected.ContainsKey($item.path) -or $item.sha256 -ne $expected[$item.path]) { throw 'Input hash drift; restore the verified input or prepare again.' }
    }
}
function Assert-DevFfmpeg($Context, [string]$Directory) {
    Assert-DevNoLinks $Directory
    $manifest = Join-Path $Context.Workspace 'vendor/ffmpeg/MANIFEST.toml'
    $text = Get-Content -LiteralPath $manifest -Raw -Encoding UTF8
    $section = ($text -split '\[ffmpeg.platforms.windows-x86_64\]')[1] -split '\[ffmpeg.platforms.' | Select-Object -First 1
    $line = [regex]::Match($section, '(?m)^extract\s*=\s*\[(.+)\]').Groups[1].Value
    $files = @([regex]::Matches($line, '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
    if ($files.Count -lt 2) { throw 'FFmpeg manifest is not recognized; inspect the pinned bundle manifest.' }
    foreach ($file in $files) {
        if (-not (Test-Path -LiteralPath (Join-Path $Directory $file) -PathType Leaf)) { throw "Missing FFmpeg bundle file $file; set ffmpeg to the complete manifest-pinned bundle." }
    }
    $pin=Join-Path $Directory '.archive-sha256'
    $expected=[regex]::Match($section,'(?m)^zip_sha256\s*=\s*"([0-9A-Fa-f]+)"').Groups[1].Value
    if (-not (Test-Path -LiteralPath $pin) -or (Get-Content -LiteralPath $pin -Raw).Trim() -ne $expected) { throw 'FFmpeg archive pin mismatch; configure the complete pinned bundle.' }
    Get-DevInventory $Directory
}
function Get-DevTool([string]$Name, [string[]]$Arguments) {
    $output = & $Name @Arguments 2>&1
    if ($LASTEXITCODE -ne 0) { throw "Tool $Name unavailable; install the repository's pinned prerequisite." }
    ($output -join "`n").Trim()
}
function Get-DevFrontendKey($Context) {
    $app = Join-Path $Context.Workspace 'app'
    [ordered]@{ appTree=(Invoke-DevGit $Context.Workspace @('rev-parse','HEAD:app'));
        lock=(Get-DevHash (Join-Path $app 'package-lock.json')); node=(Get-DevTool 'node' @('--version')); npm=(Get-DevTool 'cmd' @('/c','npm','--version')) }
}
function Assert-DevAssets($Context) {
    $record = Join-Path $Context.Output 'assets.json'
    if (-not (Test-Path -LiteralPath $record)) { throw 'Missing asset provenance; run dev-env prepare -For build.' }
    $m = Read-DevJson $record
    $key = Get-DevFrontendKey $Context
    foreach ($k in $key.Keys) { if ($m.inputs.$k -ne $key[$k]) { throw 'Stale asset input; run dev-env prepare -For build.' } }
    Assert-DevInventory (Join-Path $Context.Workspace 'app/dist') $m.outputs
    $m
}
function Get-DevCargoArtifact($Context, [string]$Log, [string]$Target) {
    $records = @(Get-Content -LiteralPath $Log -Encoding UTF8 | ForEach-Object {
        if ($_.StartsWith('{')) { try { $r=$_|ConvertFrom-Json } catch { return }; if ($r.reason -eq 'compiler-artifact' -and $r.target.name -eq $Target -and $r.target.kind -contains 'bin' -and $r.executable) { $r } }
    })
    if ($records.Count -ne 1) { throw "Expected exactly one emitted binary target $Target; do not use a stale executable." }
    $r = $records[0]
    $package = 'dupesift-membench'; if ($Target -eq 'dupesift-server') { $package='dupesift-server' }
    if ([IO.Path]::GetFullPath($r.manifest_path) -ne (Join-Path $Context.Workspace "crates/$package/Cargo.toml") -or -not (Test-DevChild $r.executable (Join-Path $Context.Workspace 'target')) -or $r.profile.test) {
        throw 'Emitted target belongs to a different source workspace/profile; use the matching runner.'
    }
    if (-not (Test-Path -LiteralPath $r.executable -PathType Leaf)) { throw 'Emitted target is missing; preserve the failed run.' }
    $r
}
function New-DevPublication([string]$Store, [string]$Id) {
    if ($Id -notmatch '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}$') { throw 'Invalid artifact id; use a simple immutable name.' }
    Assert-DevNoLinks $Store
    if (Test-Path -LiteralPath (Join-Path $Store $Id)) { throw 'Artifact ID collision; choose a new ID, never overwrite.' }
    New-Item -ItemType Directory -Force $Store | Out-Null
    $partial = Join-Path $Store ('.partial-' + $Id + '-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $partial | Out-Null
    $partial
}
function Complete-DevPublication([string]$Partial, [string]$Store, [string]$Id) {
    $dest=Join-Path $Store $Id
    if (Test-Path -LiteralPath $dest) { throw 'Artifact ID collision; partial evidence retained.' }
    $m = Read-DevJson (Join-Path $Partial 'manifest.json')
    if ($m.schema -ne 1 -or $m.id -ne $Id -or -not $m.source.clean -or $m.source.sha -notmatch '^[0-9a-f]{40}$' -or @($m.outputs).Count -eq 0) { throw 'Incomplete manifest; preserve partial output.' }
    foreach ($o in $m.outputs) {
        if ($o.path -notmatch '^[a-zA-Z0-9._-]+$' -or (Get-DevHash (Join-Path $Partial $o.path)) -ne $o.sha256) { throw 'Output hash mismatch; preserve partial output.' }
    }
    [IO.File]::WriteAllText((Join-Path $Partial '.complete'), (Get-DevHash (Join-Path $Partial 'manifest.json')))
    [IO.Directory]::Move($Partial,$dest)
    $dest
}
function Resolve-DevArtifact([string]$Store, [string]$Id) {
    if ($Id -notmatch '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}$') { throw 'Invalid artifact id.' }
    $dir=Join-Path $Store $Id
    Assert-DevNoLinks $dir
    if (-not (Test-Path -LiteralPath (Join-Path $dir '.complete'))) { throw 'Artifact is incomplete; use a completed artifact ID.' }
    $manifest=Join-Path $dir 'manifest.json'
    if ((Get-Content -LiteralPath (Join-Path $dir '.complete') -Raw).Trim() -ne (Get-DevHash $manifest)) { throw 'Manifest hash drift; reject artifact.' }
    $m=Read-DevJson $manifest
    if ($m.schema -ne 1 -or $m.id -ne $Id -or -not $m.source.clean -or $m.source.sha -notmatch '^[0-9a-f]{40}$' -or @($m.outputs).Count -eq 0) { throw 'Invalid artifact source/manifest.' }
    foreach ($o in $m.outputs) {
        if ($o.path -notmatch '^[a-zA-Z0-9._-]+$') { throw 'Unsafe artifact output path.' }
        Assert-DevNoLinks (Join-Path $dir $o.path)
        if ((Get-DevHash (Join-Path $dir $o.path)) -ne $o.sha256) { throw 'Artifact output hash drift; reject artifact.' }
    }
    [pscustomobject]@{Directory=$dir; Manifest=$m}
}
function Get-DevCorpus($Context, [string]$Name) {
    if (-not $Context.Map -or -not $Context.Map.corpora -or -not $Context.Map.corpora.PSObject.Properties[$Name]) { throw 'Missing named corpus; add its existing inputs to the local map.' }
    $c=$Context.Map.corpora.$Name
    if ($c.kind -notin @('synthetic','real')) { throw 'Corpus kind must be synthetic or real.' }
    foreach ($p in @($c.path,$c.manifest)) {
        if (-not $p -or -not [IO.Path]::IsPathRooted($p) -or -not (Test-Path -LiteralPath $p)) { throw 'Missing corpus/GT input; fix the named corpus map.' }
        Assert-DevNoLinks $p
    }
    if ($c.kind -eq 'real' -and ($c.dataset -notin @('vcsl','fivr','vcdb'))) { throw 'Real corpus dataset must be vcsl, fivr or vcdb.' }
    $c
}
# Run/test result folders were never removed (75 run- and ~180 test- folders by 2026-12-11). Before a new
# run, keep the newest $Keep of that prefix as recent evidence and delete the rest (no links followed).
function Remove-DevOldRuns($Context, [string]$Prefix, [int]$Keep=20) {
    if (-not (Test-Path -LiteralPath $Context.Output)) { return }
    Get-ChildItem -LiteralPath $Context.Output -Directory -Filter "$Prefix*" | Sort-Object LastWriteTime -Descending | Select-Object -Skip $Keep | ForEach-Object {
        Remove-DevOwnedDir $_.FullName
    }
}
# Windows PowerShell's recursive delete can follow a junction inside the folder and delete its target
# (the 2026-11 FFmpeg bundle loss), so a folder holding any link is left in place with a warning.
function Remove-DevOwnedDir([string]$Path) {
    Assert-DevNoLinks $Path
    if (@(Get-ChildItem -LiteralPath $Path -Recurse -Force -Attributes ReparsePoint -ErrorAction SilentlyContinue).Count) {
        Write-Warning "Kept $Path because it contains a link; remove it by hand after checking the link."
        return
    }
    Remove-Item -LiteralPath $Path -Recurse -Force
}
function Invoke-DevStages($Context, $Definitions) {
    $runner=Join-Path $Context.Workspace 'scripts/test-run.ps1'
    Assert-DevRunner $Context $runner
    Remove-DevOldRuns $Context 'run-'
    $run=Join-Path $Context.Output ('run-' + [guid]::NewGuid().ToString('N'))
    Assert-DevNewRun $Context $run
    New-Item -ItemType Directory $run | Out-Null
    $stages=Join-Path $run 'stages.json'; Write-DevJson $stages @($Definitions)
    & powershell -NoProfile -ExecutionPolicy Bypass -File $runner -StagesFile $stages -ResultsRoot (Join-Path $run 'results') -EnvironmentConfig $Context.Config -Stage DEV -NoPublish -StopOnFailure | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Runner failed; preserve evidence at $run. Resolve that failure before retrying." }
    $summaries=@(Get-ChildItem (Join-Path $run 'results') -Filter summary.json -Recurse -File)
    if ($summaries.Count -ne 1) { throw 'Runner did not produce exactly one completed summary; preserve evidence.' }
    Split-Path -Parent $summaries[0].FullName
}
function Assert-DevIdle($Context) {
    . (Join-Path $Context.Workspace 'scripts/test-run.ps1') -LoadFunctionsOnly
    if (@(Get-HeavyProcesses).Count -or @(Get-Process dupesift-server,ffmpeg,ffprobe -ErrorAction SilentlyContinue).Count) { throw 'Heavy workload is active; coordinate the serial execution window before preparing or running.' }
}
function Get-DevAssetId($Key) {
    $hash=[Security.Cryptography.SHA256]::Create()
    try { 'assets-' + ([BitConverter]::ToString($hash.ComputeHash([Text.Encoding]::UTF8.GetBytes(($Key|ConvertTo-Json -Compress)))).Replace('-','').ToLowerInvariant()) } finally { $hash.Dispose() }
}
function Get-DevAssetSet($Context, $Key) {
    $dir=Join-Path $Context.ArtifactRoot (Get-DevAssetId $Key)
    if (-not (Test-Path -LiteralPath $dir)) { return $null }
    Assert-DevNoLinks $dir
    $manifest=Join-Path $dir 'assets.json'
    if (-not (Test-Path (Join-Path $dir '.complete')) -or (Get-Content (Join-Path $dir '.complete') -Raw).Trim() -ne (Get-DevHash $manifest)) { throw 'Partial/stale shared assets; preserve the directory and prepare a new verified set.' }
    $m=Read-DevJson $manifest
    foreach ($k in $Key.Keys) { if ($m.inputs.$k -ne $Key[$k]) { throw 'Asset provenance input mismatch.' } }
    Assert-DevInventory (Join-Path $dir 'files') $m.outputs
    [pscustomobject]@{Directory=$dir; Manifest=$m}
}
function Publish-DevAssets($Context, $Record, [string]$Files) {
    $key=[ordered]@{appTree=$Record.inputs.appTree;lock=$Record.inputs.lock;node=$Record.inputs.node;npm=$Record.inputs.npm}
    $existing=Get-DevAssetSet $Context $key
    if ($existing) { return $existing }
    $id=Get-DevAssetId $key; $partial=New-DevPublication $Context.ArtifactRoot $id
    Copy-Item -LiteralPath $Files -Destination (Join-Path $partial 'files') -Recurse
    Assert-DevInventory (Join-Path $partial 'files') $Record.outputs
    Write-DevJson (Join-Path $partial 'assets.json') $Record
    [IO.File]::WriteAllText((Join-Path $partial '.complete'),(Get-DevHash (Join-Path $partial 'assets.json')))
    [IO.Directory]::Move($partial,(Join-Path $Context.ArtifactRoot $id))
    Get-DevAssetSet $Context $key
}
function Prepare-DevAssets($Context) {
    Assert-DevClean $Context
    $key=Get-DevFrontendKey $Context
    try { $current=Assert-DevAssets $Context; return $current } catch { Write-Host 'Preparing verified frontend assets for the requested build.' }
    $set=Get-DevAssetSet $Context $key
    Assert-DevIdle $Context
    $dist=Join-Path $Context.Workspace 'app/dist'
    New-Item -ItemType Directory -Force $Context.Output | Out-Null
    if (Test-Path -LiteralPath $dist) {
        Assert-DevNoLinks $dist
        # Keep only the most recent replaced dist as a backup; older ones piled up (23 by 2026-12-11).
        Get-ChildItem -LiteralPath $Context.Output -Directory -Filter 'previous-dist-*' -ErrorAction SilentlyContinue | ForEach-Object {
            Remove-DevOwnedDir $_.FullName
        }
        Move-Item -LiteralPath $dist -Destination (Join-Path $Context.Output ('previous-dist-' + [guid]::NewGuid().ToString('N')))
    }
    if ($set) {
        Copy-Item -LiteralPath (Join-Path $set.Directory 'files') -Destination $dist -Recurse
        Write-DevJson (Join-Path $Context.Output 'assets.json') $set.Manifest
    } else {
        $app=Join-Path $Context.Workspace 'app'
        $needsInstall=-not (Test-DevDependencies $Context)
        $stages=@()
        if ($needsInstall) { $stages+=@{id='npm-ci';tier='DEV';kind='npm';cwd='app';args=@('ci','--offline','--no-audit','--no-fund');exitCodeOnly=$true;timeoutMin=20} }
        $stages+=@{id='ui-build';tier='DEV';kind='npm';cwd='app';args=@('run','build');exitCodeOnly=$true;timeoutMin=20}
        $run=Invoke-DevStages $Context $stages
        Assert-DevClean $Context
        if ((Get-DevHash (Join-Path $app 'package-lock.json')) -ne $key.lock) { throw 'Lock changed; stop and preserve the failed preparation.' }
        $record=@{schema=1;inputs=$key;sourceSHA=(Invoke-DevGit $Context.Workspace @('rev-parse','HEAD'));run=$run;outputs=@(Get-DevInventory $dist)}
        $set=Publish-DevAssets $Context $record $dist
        Write-DevJson (Join-Path $Context.Output 'assets.json') $set.Manifest
    }
    Assert-DevAssets $Context
}
function Test-DevDependencies($Context) {
    # Node preserves the empty root key in npm lock packages; PS5 ConvertFrom-Json does not.
    $check=@'
const fs=require('fs');try{const a=JSON.parse(fs.readFileSync('package-lock.json'));const b=JSON.parse(fs.readFileSync('node_modules/.package-lock.json'));let bad=[];for(const [k,v]of Object.entries(a.packages)){if(!k||v.optional)continue;let w=b.packages[k];if(!w||w.version!==v.version||w.integrity!==v.integrity||!fs.existsSync(k+'/package.json'))bad.push(k)}process.exitCode=bad.length?1:0}catch{process.exitCode=1}
'@
    Push-Location (Join-Path $Context.Workspace 'app')
    try { & node -e $check; return $LASTEXITCODE -eq 0 } finally { Pop-Location }
}
function Prepare-DevTestInputs($Context, [string[]]$Stages, [string]$StagesFile) {
    if (-not $StagesFile) {$StagesFile=Join-Path $Context.Workspace 'scripts/test-stages.json'}
    $definitions=Read-DevJson $StagesFile
    $names=@($Stages|ForEach-Object {$_ -split ','})
    $selected=@($definitions|Where-Object {$names -contains $_.id -or $names -contains $_.tier})
    if (-not $selected.Count) {throw 'No requested test stage found; correct -Stage before preparation.'}
    $needsDeps=@($selected|Where-Object {$_.kind -in @('vitest','playwright','npm')}).Count -gt 0
    if ($needsDeps -and -not (Test-DevDependencies $Context)) {
        Assert-DevClean $Context
        Invoke-DevStages $Context @(@{id='npm-ci';tier='DEV';kind='npm';cwd='app';args=@('ci','--offline','--no-audit','--no-fund');exitCodeOnly=$true;timeoutMin=20}) | Out-Null
        Assert-DevClean $Context
    }
    # A Playwright bump needs its matching browser build (CI installs it too); a no-op when present.
    if (@($selected|Where-Object {$_.kind -eq 'playwright'}).Count) {
        Invoke-DevStages $Context @(@{id='playwright-browser';tier='DEV';kind='npm';cwd='app';args=@('exec','--','playwright','install','chromium');exitCodeOnly=$true;timeoutMin=20}) | Out-Null
    }
    $needsAssets=@($selected|Where-Object {$_.kind -eq 'cargo' -and (@($_.args) -contains 'dupesift-server' -or @($_.args) -contains '--workspace')}).Count -gt 0
    if ($needsAssets) { try {Assert-DevAssets $Context|Out-Null} catch {Prepare-DevAssets $Context|Out-Null} }
    if (@($selected|Where-Object {@($_.requires) -contains 'ffmpeg'}).Count -and -not $env:DUPESIFT_FFMPEG_DIR) { Assert-DevFfmpeg $Context $Context.Ffmpeg|Out-Null }
}
function Get-DevSourceInputs($Context) {
    Assert-DevClean $Context
    $configs=@()
    foreach ($file in @('Cargo.lock','.cargo/config','.cargo/config.toml','rust-toolchain','rust-toolchain.toml')) {
        $p=Join-Path $Context.Workspace $file
        if (Test-Path -LiteralPath $p) { $configs+=@{path=$file;sha256=(Get-DevHash $p)} }
    }
    $cargoHome=Join-Path $env:USERPROFILE '.cargo'; if ($env:CARGO_HOME) {$cargoHome=$env:CARGO_HOME}
    foreach ($name in @('config','config.toml')) {
        $p=Join-Path $cargoHome $name
        if (Test-Path -LiteralPath $p) {$configs+=@{path=('cargo-user/'+$name);sha256=(Get-DevHash $p)}}
    }
    $environment=[ordered]@{}
    foreach ($name in @('CARGO_TARGET_DIR','RUSTFLAGS','CARGO_ENCODED_RUSTFLAGS','RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER','CARGO_HOME')) {
        $value=[Environment]::GetEnvironmentVariable($name)
        if ($value) {
            $hash=[Security.Cryptography.SHA256]::Create()
            try { $environment[$name]=[BitConverter]::ToString($hash.ComputeHash([Text.Encoding]::UTF8.GetBytes($value))).Replace('-','').ToLowerInvariant() } finally { $hash.Dispose() }
        }
    }
    @{sha=(Invoke-DevGit $Context.Workspace @('rev-parse','HEAD'));tree=(Invoke-DevGit $Context.Workspace @('rev-parse','HEAD^{tree}'));clean=$true;
        config=$configs;environmentDigests=$environment;rustc=(Get-DevTool 'rustc' @('-vV'));cargo=(Get-DevTool 'cargo' @('--version'))}
}
function Build-DevArtifact($Context, [string]$Id, [string]$Targets) {
    Assert-DevIdle $Context
    $source=Get-DevSourceInputs $Context
    $ffmpeg=@(Assert-DevFfmpeg $Context $Context.Ffmpeg)
    $assets=$null
    if ($Targets -ne 'scorers') { $assets=Prepare-DevAssets $Context }
    $partial=New-DevPublication $Context.ArtifactRoot $Id
    $outputs=@(); $runs=@()
    $groups=@('server','scorers'); if ($Targets -ne 'all') { $groups=@($Targets) }
    try {
        foreach ($group in $groups) {
            $args=@('build','--release','-p'); $names=@('dupesift-server'); $package='dupesift-server'
            if ($group -eq 'scorers') { $names=@('eval_precision','eval_real'); $package='dupesift-membench' }
            $args+=@($package); foreach ($name in $names) { $args+=@('--bin',$name) }; $args+=@('--message-format=json-render-diagnostics')
            $run=Invoke-DevStages $Context @(@{id=$group;tier='DEV';kind='cargo';args=$args;exitCodeOnly=$true;timeoutMin=90})
            Assert-DevClean $Context
            if ($assets) { Assert-DevAssets $Context | Out-Null }
            Assert-DevInventory $Context.Ffmpeg $ffmpeg
            $current=Get-DevSourceInputs $Context
            if (($source|ConvertTo-Json -Depth 20 -Compress) -ne ($current|ConvertTo-Json -Depth 20 -Compress)) { throw 'Source/toolchain/config changed during build; reject output.' }
            $runs+=@{group=$group;run=$run;result=(Read-DevJson (Join-Path $run "stages/$group.json"))}
            Copy-Item -LiteralPath (Join-Path $run "stages/$group.log") -Destination (Join-Path $partial "$group.log")
            foreach ($name in $names) {
                $r=Get-DevCargoArtifact $Context (Join-Path $run "stages/$group.log") $name
                $filename=Split-Path $r.executable -Leaf
                Copy-Item -LiteralPath $r.executable -Destination (Join-Path $partial $filename)
                $hash=Get-DevHash $r.executable
                if ((Get-DevHash (Join-Path $partial $filename)) -ne $hash) { throw 'Artifact copy hash mismatch.' }
                $outputs+=@{path=$filename;sha256=$hash;target=$name;emitted=$r}
            }
        }
        $manifest=@{schema=1;id=$Id;source=$source;assets=$assets;ffmpeg=$ffmpeg;ffmpegManifestSHA256=(Get-DevHash (Join-Path $Context.Workspace 'vendor/ffmpeg/MANIFEST.toml'));runs=$runs;outputs=$outputs;scorerPolicy='Only stopped owned DB copies; open_file can mutate the copy.'}
        Write-DevJson (Join-Path $partial 'manifest.json') $manifest
        Complete-DevPublication $partial $Context.ArtifactRoot $Id
    } catch {
        [IO.File]::WriteAllText((Join-Path $partial 'failure.txt'),$_.Exception.Message)
        throw
    }
}
function Get-DevDoctor($Context) {
    $checks=@()
    foreach ($name in @('source','toolchain','dependencies','FFmpeg','assets','output','corpora')) {
        try {
            switch ($name) {
                'source' { Assert-DevClean $Context }
                'toolchain' { Get-DevTool 'rustc' @('-vV') | Out-Null; Get-DevFrontendKey $Context | Out-Null }
                'dependencies' {
                    if (-not (Test-DevDependencies $Context)) { throw 'Owned dependency lock mismatch; prepare the requested build (offline npm ci).' }
                }
                'FFmpeg' { Assert-DevFfmpeg $Context $Context.Ffmpeg | Out-Null }
                'assets' { Assert-DevAssets $Context | Out-Null }
                'output' { Assert-DevOwnedPath $Context (Join-Path $Context.Output 'runs'); Assert-DevNoLinks $Context.ArtifactRoot }
                'corpora' {
                    if (-not $Context.Map -or -not $Context.Map.corpora) { throw 'No named corpora configured; set existing input paths in the local map.' }
                    foreach ($p in $Context.Map.corpora.PSObject.Properties) { Get-DevCorpus $Context $p.Name | Out-Null }
                }
            }
            $checks+=@{check=$name;status='ok'}
        } catch { $checks+=@{check=$name;status='needs-action';action=$_.Exception.Message} }
    }
    @{workspace=$Context.Workspace;config=$Context.Config;artifactRoot=$Context.ArtifactRoot;readOnly=$true;checks=$checks}
}
function Resolve-DevEvaluation($Context, [string]$Id, [string]$CorpusName, [string]$ScorerId='') {
    $artifact=Resolve-DevArtifact $Context.ArtifactRoot $Id
    $source=$artifact.Manifest.source
    if (-not $source.tree -or (Invoke-DevGit $Context.Workspace @('rev-parse',($source.sha+'^{tree}'))) -ne $source.tree) { throw 'Artifact source tree/commit mismatch.' }
    if (-not $artifact.Manifest.assets -or (Invoke-DevGit $Context.Workspace @('rev-parse',($source.sha+':app'))) -ne $artifact.Manifest.assets.inputs.appTree) { throw 'Artifact frontend source mismatch.' }
    $corpus=Get-DevCorpus $Context $CorpusName
    Assert-DevFfmpeg $Context $Context.Ffmpeg | Out-Null
    Assert-DevInventory $Context.Ffmpeg $artifact.Manifest.ffmpeg
    if ($artifact.Manifest.ffmpegManifestSHA256 -ne (Get-DevHash (Join-Path $Context.Workspace 'vendor/ffmpeg/MANIFEST.toml'))) { throw 'FFmpeg source manifest differs from the artifact inputs.' }
    if ('dupesift-server.exe' -notin @($artifact.Manifest.outputs.path)) {throw 'Artifact lacks dupesift-server.exe.'}
    $scorer=$artifact
    if ($ScorerId -and $ScorerId -ne $Id) { $scorer=Resolve-DevArtifact $Context.ArtifactRoot $ScorerId }
    $scoreSource=$scorer.Manifest.source
    if ((Invoke-DevGit $Context.Workspace @('rev-parse',($scoreSource.sha+'^{tree}'))) -ne $scoreSource.tree) {throw 'Scorer source tree/commit mismatch.'}
    $needed='eval_precision.exe'; if ($corpus.kind -eq 'real') {$needed='eval_real.exe'}
    if ($needed -notin @($scorer.Manifest.outputs.path)) {throw "Scorer artifact lacks $needed."}
    [pscustomobject]@{Artifact=$artifact;Scorer=$scorer;Corpus=$corpus;Ffmpeg=$Context.Ffmpeg}
}
function Copy-DevScoringDatabase($Context, [string]$Database, [string]$Destination) {
    # Call only after the owned producer has stopped. Never checkpoint/mutate the original.
    Assert-DevOwnedPath $Context $Database
    Assert-DevNewRun $Context $Destination
    if (-not (Test-Path -LiteralPath $Database -PathType Leaf)) { throw 'Completed owned database missing; do not score.' }
    New-Item -ItemType Directory $Destination | Out-Null
    foreach ($suffix in @('','-wal','-shm')) {
        $path=$Database+$suffix
        if (Test-Path -LiteralPath $path) { Assert-DevNoLinks $path; Copy-Item -LiteralPath $path -Destination (Join-Path $Destination ((Split-Path $Database -Leaf)+$suffix)) }
    }
    Join-Path $Destination (Split-Path $Database -Leaf)
}
function Import-DevFrozenRelease($Context, [string]$Directory, [string]$Id) {
    # Only the prior evidence-backed two-stage release handoff layout is supported.
    Assert-DevOwnedPath $Context $Directory
    $assetRoot=Split-Path -Parent $Directory
    $oldAssets=Read-DevJson (Join-Path $assetRoot 'assets-manifest.json')
    $key=[ordered]@{appTree=$oldAssets.appTree;lock=$oldAssets.lockSHA256;node=$oldAssets.node;npm=$oldAssets.npm}
    Assert-DevInventory (Join-Path $assetRoot 'assets') $oldAssets.assets
    $uiRun=Read-DevJson (Join-Path $Context.Workspace ($oldAssets.uiRun+'/run.json'))
    $uiResult=Read-DevJson (Join-Path $Context.Workspace ($oldAssets.uiRun+'/stages/ui-build.json'))
    if ($uiResult.exitCode -ne 0 -or $uiResult.verdict -ne 'passed' -or $uiRun.environment.git.changed -ne 0 -or $uiRun.environment.git.sha -ne $oldAssets.sourceSHA -or $uiResult.command -notmatch 'npm run build$') { throw 'Unverified UI build source/exit; reject import.' }
    if ((Invoke-DevGit $Context.Workspace @('rev-parse',($oldAssets.sourceSHA+':app'))) -ne $key.appTree) { throw 'Frontend source tree mismatch.' }
    $assetRecord=@{schema=1;inputs=$key;sourceSHA=$oldAssets.sourceSHA;run=$oldAssets.uiRun;outputs=$oldAssets.assets}
    $partial=New-DevPublication $Context.ArtifactRoot $Id
    $outputs=@(); $runs=@(); $sha=''
    try {
        foreach ($stage in @('server-release','scorers-release')) {
            $evidence=Read-DevJson (Join-Path $Directory ($stage+'-manifest.json'))
            $run=Join-Path $Context.Workspace $evidence.run
            Assert-DevOwnedPath $Context $run
            $info=Read-DevJson (Join-Path $run 'run.json'); $result=Read-DevJson (Join-Path $run "stages/$stage.json")
            if ($result.exitCode -ne 0 -or $result.verdict -ne 'passed' -or $info.environment.git.changed -ne 0 -or $info.environment.git.sha -ne $evidence.sourceSHA -or -not $evidence.sourceClean -or $evidence.assetManifestSHA256 -ne (Get-DevHash (Join-Path $assetRoot 'assets-manifest.json'))) { throw 'Release source/asset/exit evidence mismatch; reject import.' }
            if ($sha -and $sha -ne $evidence.sourceSHA) { throw 'Mixed release source snapshots; reject import.' }; $sha=$evidence.sourceSHA
            $names=@('dupesift-server'); $expected='cargo build --release -p dupesift-server --bin dupesift-server --message-format=json-render-diagnostics'
            if ($stage -eq 'scorers-release') { $names=@('eval_precision','eval_real'); $expected='cargo build --release -p dupesift-membench --bin eval_precision --bin eval_real --message-format=json-render-diagnostics' }
            if ($result.command -ne $expected) { throw 'Release requested target command mismatch.' }
            Copy-Item -LiteralPath (Join-Path $run "stages/$stage.log") -Destination (Join-Path $partial "$stage.log")
            foreach ($name in $names) {
                $r=Get-DevCargoArtifact $Context (Join-Path $run "stages/$stage.log") $name
                $old=@($evidence.artifacts | Where-Object target -eq $name)
                if ($old.Count -ne 1 -or ($old[0].emittedArtifact|ConvertTo-Json -Depth 20 -Compress) -ne ($r|ConvertTo-Json -Depth 20 -Compress)) { throw 'Emitted target differs from preserved source evidence.' }
                $file=Join-Path $Directory ($name+'.exe')
                if ((Get-DevHash $file) -ne $old[0].sha256) { throw 'Frozen release hash drift; reject import.' }
                Copy-Item -LiteralPath $file -Destination (Join-Path $partial ($name+'.exe'))
                $outputs+=@{path=($name+'.exe');target=$name;sha256=$old[0].sha256;emitted=$r}
            }
            $runs+=@{stage=$stage;run=$evidence.run;result=$result;environment=$info.environment}
        }
        $assetSet=Publish-DevAssets $Context $assetRecord (Join-Path $assetRoot 'assets')
        $source=@{sha=$sha;tree=(Invoke-DevGit $Context.Workspace @('rev-parse',($sha+'^{tree}')));clean=$true;cargoLockBlob=(Invoke-DevGit $Context.Workspace @('rev-parse',($sha+':Cargo.lock')));rustc=$oldAssets.rustc;importedFrom='verified two-stage release handoff'}
        $manifest=@{schema=1;id=$Id;source=$source;assets=$assetSet.Manifest;ffmpeg=$oldAssets.ffmpeg;ffmpegManifestSHA256=$oldAssets.ffmpegManifestSHA256;runs=$runs;outputs=$outputs;scorerPolicy='Stopped owned DB copies only; runtime cross-DB scoring remains untested.'}
        Write-DevJson (Join-Path $partial 'manifest.json') $manifest
        Complete-DevPublication $partial $Context.ArtifactRoot $Id
    } catch {
        [IO.File]::WriteAllText((Join-Path $partial 'failure.txt'),$_.Exception.Message)
        throw
    }
}
