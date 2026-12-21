[CmdletBinding()]
param(
    [Parameter(ValueFromRemainingArguments)]
    [string[]]$Arguments
)

$ErrorActionPreference = 'Stop'
& python (Join-Path $PSScriptRoot 'prepare_video_data.py') @Arguments
exit $LASTEXITCODE
