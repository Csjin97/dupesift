# Process-boundary regression tests; no cargo, rustc, npm or media workloads.
$ErrorActionPreference = 'Stop'
[Diagnostics.Process]::GetCurrentProcess().PriorityClass = 'BelowNormal'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$fixture = Join-Path $repo ('data/dev-env-exit-tests/' + [guid]::NewGuid().ToString('N'))
$scripts = Join-Path $fixture 'scripts'
New-Item -ItemType Directory -Force $scripts | Out-Null
foreach ($name in @('dev-env.ps1','dev-env-common.ps1','test-run.ps1','eval-priority.ps1')) {
    Copy-Item (Join-Path $repo "scripts/$name") (Join-Path $scripts $name)
}
# Isolate provenance/target checks from real worktrees and the active builder.
# Keep the actual entry point, stage selection, execution, verdicts and exit logic.
$overrides = @'
function Get-DevContext {
    param($Workspace, $Config, $CommonRoot)
    [pscustomobject]@{Workspace=$Workspace;Config=$Config;Output=(Join-Path $Workspace 'data');ArtifactRoot=$Workspace}
}
function Assert-DevTarget($Context) {}
function Assert-DevIdle($Context) {}
function Get-DevCorpus($Context, $Name) {
    cmd /c exit 3
    [pscustomobject]@{kind=$Name;manifest='fixture';dataset='fixture'}
}
function Resolve-DevArtifact { Write-Host 'SCORING STARTED'; [pscustomobject]@{Directory='fixture'} }
function Copy-DevScoringDatabase { 'fixture.db' }
function Get-DevHash { 'fixture-hash' }
$script:prepareInputs = (Get-Command Prepare-DevTestInputs).ScriptBlock
function Prepare-DevTestInputs($Context, $Stages, $StagesFile) {
    # Let the runner itself report an empty selection instead of preparation rejecting it.
    if ($Stages -contains 'no-stage-ran') { return }
    & $script:prepareInputs $Context $Stages $StagesFile
}
'@
[IO.File]::AppendAllText((Join-Path $scripts 'dev-env-common.ps1'), ([Environment]::NewLine + $overrides), [Text.UTF8Encoding]::new($false))
$runnerPath = Join-Path $scripts 'test-run.ps1'
$runner = Get-Content -LiteralPath $runnerPath -Raw -Encoding UTF8
$runnerOverrides = @'
function Get-HeavyProcesses { @() }
if ($LoadFunctionsOnly) {
    function Invoke-LoggedProcess { [pscustomobject]@{ExitCode=0;TimedOut=$false} }
}
function Get-RunEnvironment {
    @{host='fixture';os='fixture';cpu='fixture';cores=1;ramGb=1;rustc='not invoked';node='not invoked';ffmpeg='';ffmpegPin='';git=@{sha=('a'*40);branch='fixture';changed=0}}
}
'@
$marker = 'if ($LoadFunctionsOnly) { return }'
if (-not $runner.Contains($marker)) { throw 'Runner fixture insertion point missing.' }
[IO.File]::WriteAllText($runnerPath, $runner.Replace($marker, ($runnerOverrides + [Environment]::NewLine + $marker)), [Text.UTF8Encoding]::new($true))
$stageScript = Join-Path $scripts 'exit.ps1'
[IO.File]::WriteAllText($stageScript, 'param([int]$Code) exit $Code', [Text.UTF8Encoding]::new($false))
$failures = 0
$shells = @('powershell','pwsh') | Where-Object { Get-Command $_ -ErrorAction SilentlyContinue }
foreach ($shell in $shells) {
    foreach ($case in @(@{name='failed';code=9;expected=1},@{name='passed';code=0;expected=0},@{name='no-stage-ran';code=0;expected=2})) {
        $stages = Join-Path $fixture 'stages.json'
        $definition = @{id='exit-fixture';tier='FIXTURE';kind='script';args=@($stageScript,[string]$case.code);priority='BelowNormal';timeoutMin=1}
        [IO.File]::WriteAllText($stages, (ConvertTo-Json -InputObject @($definition) -Depth 5), [Text.UTF8Encoding]::new($false))
        $selection = 'exit-fixture'
        if ($case.name -eq 'no-stage-ran') {
            $selection = 'no-stage-ran'
        }
        $ErrorActionPreference = 'Continue'
        $output = & $shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $scripts 'dev-env.ps1') test -Workspace $fixture -Stage $selection -StagesFile $stages 2>&1
        $actual = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'
        $ranExpectedStage = $case.name -eq 'no-stage-ran' -or ($output -join ' ') -match ('\b' + $case.name + ':')
        if ($actual -ne $case.expected -or -not $ranExpectedStage) {
            Write-Host "FAIL $shell $($case.name): expected $($case.expected), got $actual"
            Write-Host ($output -join [Environment]::NewLine)
            $failures++
        } else { Write-Host "PASS $shell $($case.name): $actual" }
    }
    foreach ($case in @('exit-7','throw','success-after-native-failure','success-without-native')) {
      foreach ($kind in @('synthetic','real')) {
        $name = 'eval-index.ps1'
        if ($kind -eq 'real') { $name = 'eval-real-index.ps1' }
        $body = 'exit 7'
        if ($case -eq 'throw') { $body = "throw 'fixture index failure'" }
        if ($case -like 'success-*') {
            # Exercise the production completion contract without indexing or scoring workloads.
            $source = Get-Content (Join-Path $repo "scripts/$name") -Raw -Encoding UTF8
            $body = '$RunDir = Join-Path $PSScriptRoot "../completion"; New-Item -ItemType Directory -Force $RunDir | Out-Null; $exit = 0' + [Environment]::NewLine
            if ($case -eq 'success-after-native-failure') { $body += 'cmd /c exit 3' + [Environment]::NewLine }
            $body += $source.Substring($source.LastIndexOf('[ordered]@{'))
            if ($case -eq 'success-without-native') { $body = "Write-Host 'index completed'" }
        }
        [IO.File]::WriteAllText((Join-Path $scripts $name), $body, [Text.UTF8Encoding]::new($true))
        $ErrorActionPreference = 'Continue'
        $output = & $shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $scripts 'dev-env.ps1') eval -Workspace $fixture -ArtifactId fixture -Corpus $kind -RunId fixture 2>&1
        $actual = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'
        $message = $output -join [Environment]::NewLine
        $valid = $false
        if ($case -eq 'exit-7') { $valid = $actual -eq 7 -and $message -match 'index.*failed' -and $message -notmatch 'SCORING STARTED' }
        elseif ($case -eq 'throw') { $valid = $actual -ne 0 -and $message -match 'fixture index failure' -and $message -notmatch 'SCORING STARTED' }
        else { $valid = $actual -eq 0 -and ($kind -ne 'real' -or $message -match 'SCORING STARTED') -and $message -notmatch 'index.*failed' }
        if (-not $valid) {
            Write-Host "FAIL $shell eval $kind $case`: got exit $actual"
            Write-Host $message
            $failures++
        } else { Write-Host "PASS $shell eval $kind $case`: exit $actual" }
      }
    }
    & $shell -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'
}
if ($failures) { throw "$failures exit-code regression checks failed; evidence: $fixture" }
# Passed: nothing to keep as evidence.
Remove-Item -LiteralPath $fixture -Recurse -Force
Write-Host 'All dev-env exit-code regression checks passed.'
