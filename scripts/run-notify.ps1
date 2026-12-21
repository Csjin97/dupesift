# Runs a long script in the foreground and tells the Orca coordinator when it ends.
#
# Agent tools move long commands to the background and the worker ends its turn; Orca does not
# wake a worker when its own background process exits, so the end of a build or measurement was
# lost (2026-11 Antigravity stopped six times). The status message wakes the coordinator, which
# resumes the worker with `orchestration send`. Usage (from the repo root):
#   ./scripts/run-notify.ps1 -Run <run_id> -Label "p1 measure" -Script scripts/dev-env.ps1 build -ArtifactId x
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Run,
    [Parameter(Mandatory)][string]$Label,
    [Parameter(Mandatory)][string]$Script,
    [Parameter(ValueFromRemainingArguments)][string[]]$ScriptArgs
)

# Work drive, not the C: temp folder (AGENTS.md); test-results/ is git-ignored.
$logDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'test-results\_tmp'
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$log = Join-Path $logDir ("run-notify-{0:yyyyMMdd-HHmmss}.log" -f (Get-Date))
& powershell -NoProfile -ExecutionPolicy Bypass -File $Script @ScriptArgs 2>&1 |
    ForEach-Object { "$_" } | Tee-Object -FilePath $log
$code = $LASTEXITCODE
$tail = (Get-Content -LiteralPath $log -Tail 5 -Encoding UTF8 | ForEach-Object { $_.Trim() }) -join ' / '
# Native argument passing in Windows PowerShell 5.1 breaks on embedded double quotes.
$body = ("{0} ended: exit {1}. log {2}. last lines: {3}" -f $Label, $code, $log, $tail).Replace('"', "'")
orca orchestration send --to "run:$Run" --type status --subject "$Label ended (exit $code)" --body $body --json | Out-Null
if ($LASTEXITCODE -ne 0) { Write-Warning "orca send failed; the coordinator was not notified" }
exit $code
