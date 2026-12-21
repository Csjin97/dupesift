[CmdletBinding()]
param(
    [Parameter(ValueFromRemainingArguments)]
    [string[]]$Arguments
)

$ErrorActionPreference = 'Stop'
& python (Join-Path $PSScriptRoot 'package_data.py') @Arguments
exit $LASTEXITCODE
