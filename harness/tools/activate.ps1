# Expose the isolated tools only to this PowerShell process and its children.
foreach ($directory in @($PSScriptRoot, (Join-Path $PSScriptRoot 'node_modules\.bin'))) {
    if (($env:Path -split ';') -notcontains $directory) {
        $env:Path = "$directory;$env:Path"
    }
}
