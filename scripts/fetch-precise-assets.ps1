[CmdletBinding()]
param(
    [string]$Platform = $(if ($IsLinux) { 'linux-x86_64' } else { 'windows-x86_64' }),
    # runtime: ONNX Runtime libraries (vendor/onnxruntime/<platform>); model: precise-scan ONNX (vendor/models).
    [ValidateSet('all', 'runtime', 'model')][string]$What = 'all',
    # Stage the model from a local file instead of downloading it. The SHA-256 check is the same.
    [string]$ModelFrom = '',
    # Use a local primary NuGet package instead of downloading it. Extracted files remain SHA-256 checked.
    # Other packages (Windows DirectML) are also taken from vendor/onnxruntime/<platform>/<package>.nupkg when present.
    [string]$RuntimeFrom = '',
    # Use a local OpenVINO plugin NuGet package on Linux.
    [string]$OpenVinoFrom = '',
    [switch]$Force
)

# Precise-scan assets, pinned like scripts/fetch-ffmpeg.ps1: every byte is checked against the SHA-256 in
# vendor/onnxruntime/MANIFEST.toml and vendor/models/MANIFEST.toml before it is staged. A .sha256 stamp is
# written last, so an interrupted run is never reused as "ready". The app itself never downloads anything.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$repoRoot = Split-Path -Parent $PSScriptRoot

function Read-Manifest([string]$relative) {
    $path = Join-Path $repoRoot $relative
    if (-not (Test-Path $path)) { throw "manifest not found: $path" }
    return Get-Content $path -Raw
}

function Get-Field([string]$name, [string]$text) {
    $m = [regex]::Match($text, "(?m)^\s*$name\s*=\s*`"([^`"]+)`"")
    if (-not $m.Success) { throw "field '$name' missing" }
    return $m.Groups[1].Value
}

function Get-Block([string]$manifest, [string]$header) {
    $m = [regex]::Match($manifest, "(?ms)^\[$([regex]::Escape($header))\]\s*(.*?)(?=^\[|\z)")
    if (-not $m.Success) { throw "[$header] not pinned" }
    return $m.Groups[1].Value
}

function Get-Array([string]$name, [string]$text) {
    $m = [regex]::Match($text, "(?ms)^\s*$name\s*=\s*\[(.*?)\]")
    if (-not $m.Success) { throw "field '$name' missing" }
    return @([regex]::Matches($m.Groups[1].Value, "`"([^`"]+)`"") | ForEach-Object { $_.Groups[1].Value })
}

function Get-Sha256([string]$path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($path)
    try {
        return ([System.BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '')).ToUpperInvariant()
    } finally {
        $stream.Dispose()
        $sha.Dispose()
    }
}

function Write-Stamp([string]$path, [string]$sha) {
    [System.IO.File]::WriteAllText($path, "$sha`n", [System.Text.UTF8Encoding]::new($false))
}

function Read-Stamp([string]$path) {
    if (Test-Path $path) { return (Get-Content $path -Raw).Trim().ToUpperInvariant() }
    return ''
}

function Save-Download([string]$url, [string]$dest, [string]$sha) {
    $tmp = "$dest._download-" + [guid]::NewGuid().ToString('N')
    try {
        Write-Host "Downloading $url"
        Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing
        $actual = Get-Sha256 $tmp
        if ($actual -ne $sha) {
            throw "SHA-256 mismatch for $url`n  expected $sha`n  actual   $actual"
        }
        Move-Item $tmp $dest -Force
    } finally {
        if (Test-Path $tmp) { Remove-Item $tmp -Force -ErrorAction SilentlyContinue }
    }
}

function Install-Runtime {
    $manifest = Read-Manifest 'vendor/onnxruntime/MANIFEST.toml'
    $packageHeaders = if ($Platform -eq 'windows-x86_64') {
        @(
            'onnxruntime.platforms.windows-x86_64.runtime',
            'onnxruntime.platforms.windows-x86_64.directml'
        )
    } elseif ($Platform -eq 'linux-x86_64') {
        @(
            'onnxruntime.platforms.linux-x86_64.runtime',
            'onnxruntime.platforms.linux-x86_64.openvino'
        )
    } else {
        throw "unsupported ONNX Runtime platform: $Platform"
    }
    $specs = foreach ($header in $packageHeaders) {
        $block = Get-Block $manifest $header
        $extract = @(Get-Array 'extract' $block)
        $extractSha = @(Get-Array 'extract_sha256' $block)
        if ($extract.Count -ne $extractSha.Count -or $extract.Count -eq 0) {
            throw "extract and extract_sha256 length mismatch for $header"
        }
        $extractAs = if ($block -match '(?m)^\s*extract_as\s*=') {
            @(Get-Array 'extract_as' $block)
        } else {
            @($extract | ForEach-Object { Split-Path $_ -Leaf })
        }
        if ($extractAs.Count -ne $extract.Count) { throw "extract and extract_as length mismatch for $header" }
        [pscustomobject]@{
            Header = $header
            Kind = ($header -split '\.')[-1]
            Url = Get-Field 'url' $block
            Sha = (Get-Field 'nupkg_sha256' $block).ToUpperInvariant()
            Extract = $extract
            ExtractAs = $extractAs
            ExtractSha = $extractSha
        }
    }
    $files = @(
        foreach ($spec in $specs) {
            for ($i = 0; $i -lt $spec.Extract.Count; $i++) {
                [pscustomobject]@{
                    Package = $spec
                    Entry = $spec.Extract[$i]
                    Name = $spec.ExtractAs[$i]
                    Sha = $spec.ExtractSha[$i]
                }
            }
        }
    )
    $names = @($files.Name)
    $uniqueNames = @($names | Select-Object -Unique)
    if ($uniqueNames.Count -ne $names.Count) { throw "duplicate extracted filenames for $Platform" }
    $expectedStamp = (@($specs | ForEach-Object { "$($_.Kind)=$($_.Sha)" }) -join "`n").ToUpperInvariant()

    $destDir = Join-Path $repoRoot "vendor/onnxruntime/$Platform"
    New-Item -ItemType Directory -Force -Path $destDir | Out-Null
    $stamp = Join-Path $destDir '.nupkg-sha256'
    $valid = $true
    foreach ($file in $files) {
        $candidate = Join-Path $destDir $file.Name
        if (-not (Test-Path $candidate) -or (Get-Sha256 $candidate) -ne $file.Sha) {
            $valid = $false
            break
        }
    }
    if ($valid -and -not $Force) {
        Write-Host "onnxruntime files already verified in $destDir (use -Force to refresh)."
        if ((Read-Stamp $stamp) -ne $expectedStamp) { Write-Stamp $stamp $expectedStamp }
        return
    }
    if (Test-Path $stamp) { Remove-Item $stamp -Force }

    try {
        foreach ($spec in $specs) {
            $archive = Join-Path $destDir "_$($spec.Kind)-package.nupkg"
            $packageName = Split-Path $spec.Url -Leaf
            $override = switch ($spec.Kind) { 'runtime' { $RuntimeFrom } 'openvino' { $OpenVinoFrom } default { '' } }
            $localPackage = if ($override) { $override } else { Join-Path $destDir $packageName }
            if (Test-Path $localPackage) {
                Write-Host "Using local ONNX Runtime package ($($spec.Kind)): $localPackage"
                Copy-Item $localPackage $archive -Force
                if ((Get-Sha256 $archive) -ne $spec.Sha) {
                    throw "SHA-256 mismatch for $localPackage`n  expected $($spec.Sha)`n  actual   $(Get-Sha256 $archive)"
                }
            } else {
                if ($override) { throw "local ONNX Runtime package not found: $override" }
                Save-Download $spec.Url $archive $spec.Sha
            }
            Write-Host "Package checksum OK ($($spec.Sha))"

            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
            try {
                foreach ($file in $files | Where-Object { $_.Package.Header -eq $spec.Header }) {
                    $entry = $zip.Entries | Where-Object { $_.FullName -eq $file.Entry } | Select-Object -First 1
                    if (-not $entry) { throw "NuGet package does not contain $($file.Entry)" }
                    $target = Join-Path $destDir $file.Name
                    [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $true)
                    $actual = Get-Sha256 $target
                    if ($actual -ne $file.Sha) {
                        throw "SHA-256 mismatch for $($file.Entry)`n  expected $($file.Sha)`n  actual   $actual"
                    }
                    Write-Host "Extracted $($file.Entry) ($($entry.Length) bytes)"
                }
            } finally {
                $zip.Dispose()
            }
            Remove-Item $archive -Force -ErrorAction SilentlyContinue
        }
    } finally {
        Get-ChildItem $destDir -File -Filter '_*-package.nupkg' -ErrorAction SilentlyContinue |
            Remove-Item -Force -ErrorAction SilentlyContinue
    }

    Get-ChildItem $destDir -File -Force |
        Where-Object { $names -notcontains $_.Name -and $_.Name -ne '.nupkg-sha256' -and $_.Extension -ne '.nupkg' } |
        ForEach-Object { Write-Host "Removing stale $($_.Name)"; Remove-Item $_.FullName -Force }
    foreach ($name in $names) {
        $file = Join-Path $destDir $name
        if (-not (Test-Path $file) -or (Get-Item $file).Length -eq 0) { throw "staged runtime is missing $name" }
    }
    Write-Stamp $stamp $expectedStamp
    Write-Host "onnxruntime ready in $destDir"
}

function Install-Model {
    $modelJsonPath = Join-Path $repoRoot 'vendor/models/model.json'
    $manifest = Read-Manifest 'vendor/models/MANIFEST.toml'
    if (Test-Path -LiteralPath $modelJsonPath -PathType Leaf) {
        $modelJson = Get-Content -LiteralPath $modelJsonPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $file = [string]$modelJson.onnx_file
        $sha = ([string]$modelJson.onnx_sha256).ToUpperInvariant()
        if (-not $file -or -not $sha) { throw "vendor/models/model.json is missing onnx_file or onnx_sha256" }
    } else {
        $file = Get-Field 'file' $manifest
        $sha = (Get-Field 'sha256' $manifest).ToUpperInvariant()
    }
    $tracked = Join-Path $repoRoot "vendor/models/$file"
    if ((Test-Path -LiteralPath $tracked -PathType Leaf) -and -not $ModelFrom) {
        $actual = Get-Sha256 $tracked
        if ($actual -ne $sha) {
            throw "SHA-256 mismatch for tracked model $tracked`n  expected $sha`n  actual   $actual"
        }
        Write-Host "model verified in-repo at $tracked ($sha)"
        return
    }
    $destDir = Join-Path $repoRoot 'vendor/models/files'
    New-Item -ItemType Directory -Force -Path $destDir | Out-Null
    $dest = Join-Path $destDir $file
    $stamp = "$dest.sha256"
    if ((Test-Path $dest) -and ((Read-Stamp $stamp) -eq $sha) -and -not $Force) {
        Write-Host "model already present at $dest (use -Force to refresh)."
        return
    }
    if (Test-Path $stamp) { Remove-Item $stamp -Force }
    if ($ModelFrom) {
        $actual = Get-Sha256 $ModelFrom
        if ($actual -ne $sha) { throw "SHA-256 mismatch for $ModelFrom`n  expected $sha`n  actual   $actual" }
        Copy-Item $ModelFrom $dest -Force
    } else {
        $mirrorMatch = [regex]::Match($manifest, '(?m)^\s*mirror_url\s*=\s*"([^"]+)"')
        if (-not $mirrorMatch.Success) {
            throw "precise-scan model $file is missing from $tracked and vendor/models/MANIFEST.toml defines no mirror_url; restore the tracked file or pass -ModelFrom <path>"
        }
        $mirror = $mirrorMatch.Groups[1].Value
        $m = [regex]::Match($mirror, '^https://github\.com/([^/]+/[^/]+)/releases/download/([^/]+)/([^/]+)$')
        if ($m.Success -and (Get-Command gh -ErrorAction SilentlyContinue)) {
            # Release assets of the private repository need authentication (local gh auth or GH_TOKEN in CI).
            $tmp = "$dest._download-" + [guid]::NewGuid().ToString('N')
            try {
                & gh release download $m.Groups[2].Value --repo $m.Groups[1].Value --pattern $m.Groups[3].Value --output $tmp
                if ($LASTEXITCODE -ne 0) { throw "model download failed (gh exit $LASTEXITCODE); use -ModelFrom <path>" }
                $actual = Get-Sha256 $tmp
                if ($actual -ne $sha) { throw "SHA-256 mismatch for $mirror`n  expected $sha`n  actual   $actual" }
                Move-Item $tmp $dest -Force
            } finally {
                if (Test-Path $tmp) { Remove-Item $tmp -Force -ErrorAction SilentlyContinue }
            }
        } elseif ($m.Success) {
            # The mirror is a release of the private repository: an unauthenticated download answers
            # 404, which reads like a missing asset. Say what is needed instead.
            throw "model mirror $mirror is a private GitHub release: install gh and run 'gh auth login' (CI: GH_TOKEN), or pass -ModelFrom <path>"
        } else {
            Save-Download $mirror $dest $sha
        }
    }
    if ((Get-Sha256 $dest) -ne $sha) { throw "staged model does not match the pin" }
    Write-Stamp $stamp $sha
    Write-Host "model ready at $dest ($sha)"
}

if ($What -in @('all', 'runtime')) { Install-Runtime }
if ($What -in @('all', 'model')) { Install-Model }
