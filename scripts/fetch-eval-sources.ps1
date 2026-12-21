# 정확도 평가용 공개 영상(CC-BY, Blender Foundation)과 코퍼스 생성 전용 ffmpeg를 받는다.
# 받은 파일은 gitignore된 data/eval/ 아래에만 둔다. 제품 인덱싱은 vendor/ffmpeg를 쓴다.
[CmdletBinding()]
param(
    [switch]$Force,
    [switch]$IncludeVcdb
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$repoRoot = Split-Path -Parent $PSScriptRoot
$evalRoot = Join-Path $repoRoot 'data/eval'
$downloads = Join-Path $evalRoot 'downloads'
$sources = Join-Path $evalRoot 'sources'
$ffmpegDir = Join-Path $evalRoot 'ffmpeg'

# Sha256이 비어 있으면 받은 파일의 해시를 출력하고 중단한다. 출력된 값을 여기에 고정한다.
function Get-Sha256($path) {
    if (Get-Command Get-FileHash -ErrorAction SilentlyContinue) {
        return (Get-FileHash -Algorithm SHA256 $path).Hash
    }
    $stream = [System.IO.File]::OpenRead($path)
    try {
        $hasher = [System.Security.Cryptography.SHA256]::Create()
        $hashBytes = $hasher.ComputeHash($stream)
        return [System.BitConverter]::ToString($hashBytes).Replace('-', '').ToUpperInvariant()
    } finally {
        $stream.Close()
    }
}

$items = @(
    @{ Url = 'https://download.blender.org/peach/bigbuckbunny_movies/BigBuckBunny_640x360.m4v.zip'; Sha256 = '7118242B6728D40C871479C5B3C0F0FB27D748089DF15D7F1B469F297C74A2D6'; Kind = 'source' },
    @{ Url = 'https://download.blender.org/ED/ED_1024.avi'; Sha256 = 'C78579287CF33F1BEBFCEEB566280C396B1EAC8EF612E530E17EF96B39D0D1E8'; Kind = 'source' },
    @{ Url = 'https://download.blender.org/demo/movies/ToS/tears_of_steel_720p.mov'; Sha256 = 'EFA9062D9CDB7A338E40AD530DFDF234806743F29AE6A1A136B97ECE4E588E8F'; Kind = 'source' },
    @{ Url = 'https://download.blender.org/demo/movies/caminandes_gran_dillama.mp4.zip'; Sha256 = '2E54ABFB18DCB0A25D41E7B5D97FD51B226CEC58D2FBCAD101CF6DEECEA8C48B'; Kind = 'source' },
    @{ Url = 'https://github.com/GyanD/codexffmpeg/releases/download/9.0.2/ffmpeg-9.0.2-essentials_build.zip'; Sha256 = '60F467265B1E312373DBCD92200C2618A74850F98D3D078E94296BB3FA2047BA'; Kind = 'ffmpeg' },

    # Same-background hard-negative sources (CC-BY, fixed camera talks / interviews)
    # Channel 1: The Green Interview (CC BY 3.0 / 2.5, The Green Interview)
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/d/db/Alanna_Mitchell%2C_The_Green_Interview.webm'; Sha256 = '9C635D129BBCB3F4DA96D66AB61C8C5646B8B3E53382B65DDA1A126EA0012D22'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'The Green Interview' },
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/9/9b/Betty_Krawczyk%2C_The_Green_Interview.webm'; Sha256 = '3C61316129F73CD4072383BD4FEADE58CAAC9EFE87FD2258EF1AECE8E5171A7B'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'The Green Interview' },
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/6/6b/Brian_Brett%2C_The_Green_Interview.webm'; Sha256 = 'A4112800E8A81D41B1F23A03C2E9B293FE4213270CB8B146B8D9A1FE60058381'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'The Green Interview' },
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/9/99/David_Boyd%2C_The_Green_Interview.webm'; Sha256 = 'F148BE1CE28F0CF8DA93308C47C8090530E051905667C32054B15A5D0A2D755B'; Kind = 'source'; License = 'CC-BY-2.5'; Author = 'The Green Interview' },

    # Channel 2: Internet Hall of Fame (CC BY 3.0, ImaginingtheInternet)
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/b/b6/Internet_Hall_of_Fame_2014-_Chester_Soong.webm'; Sha256 = 'EEEEEF717D6451CCFC5076EB1F285B32E4DC21A305BB8F04A3B0AD655676201E'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'ImaginingtheInternet' },
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/f/f1/Internet_Hall_of_Fame_2014-_Dennis_Jennings.webm'; Sha256 = '0B4850E5F9E1E0C287FAC6F8F3660F9C6BBA5A168167741EA07C221CBB543BFE'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'ImaginingtheInternet' },
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/a/a6/Internet_Hall_of_Fame_2014-_John_Cioffi.webm'; Sha256 = 'FE9CCDC797F5D795A7DD82026DEEF46098A7370407C3143BCD657B142E5FB25B'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'ImaginingtheInternet' },
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/6/66/Internet_Hall_of_Fame_2014-_Mahabir_Pun.webm'; Sha256 = 'ED8401305FC3191428E2397D20A84304B90AFA6243B018851B0DEC1BBB02D0A5'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'ImaginingtheInternet' },
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/b/ba/Internet_Hall_of_Fame_2014-_Paul_Vixie.webm'; Sha256 = '63C8C6AA37438F9173DE95E8468B939D7DD071C7166AEEEE5CD85356C66492C8'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'ImaginingtheInternet' },
    @{ Url = 'https://upload.wikimedia.org/wikipedia/commons/9/99/Internet_Hall_of_Fame_2014-_Susan_Estrada.webm'; Sha256 = '142EF05DE036E44A34A22DA025F84A44528B08396745D624B5B2FDFF1BDAD670'; Kind = 'source'; License = 'CC-BY-3.0'; Author = 'ImaginingtheInternet' },

    # Learned copy-detection models (SSCD, Meta AI, MIT License)
    @{ Url = 'https://dl.fbaipublicfiles.com/sscd-copy-detection/sscd_disc_mixup.torchscript.pt'; Sha256 = '9F26BD4C848CC19B73D2AE92EEA6E04886F61A7B764CEB7A13AEEE62E6A6DB56'; Kind = 'model'; License = 'MIT'; Author = 'Meta Platforms, Inc.' },
    @{ Url = 'https://dl.fbaipublicfiles.com/sscd-copy-detection/sscd_imagenet_mixup.torchscript.pt'; Sha256 = 'BE7F1D35F4218D5D3A3BC7F48E78C0C2C7D9AA163FAF0EE3974913F121E08CE3'; Kind = 'model'; License = 'MIT'; Author = 'Meta Platforms, Inc.' }
)

Add-Type -AssemblyName System.IO.Compression.FileSystem
$modelsDir = Join-Path $evalRoot 'models'
New-Item -ItemType Directory -Force $downloads, $sources, $ffmpegDir, $modelsDir | Out-Null
$unpinned = @()
foreach ($item in $items) {
    $name = [IO.Path]::GetFileName($item.Url)
    $file = Join-Path $downloads $name
    if ($Force -or -not (Test-Path $file)) {
        Write-Host "받는 중: $name"
        if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
            & curl.exe -sSL -A 'dupesift-eval/0.3 (https://github.com/dupesift)' -o "$file.part" $item.Url
            if ($LASTEXITCODE -ne 0) { throw "curl 다운로드 실패 ($LASTEXITCODE): $($item.Url)" }
        } else {
            Invoke-WebRequest -UseBasicParsing -Uri $item.Url -UserAgent 'dupesift-eval/0.3 (https://github.com/dupesift)' -OutFile "$file.part"
        }
        Move-Item -Force "$file.part" $file
    }
    $actual = Get-Sha256 $file
    if ($item.Sha256 -eq '') {
        $unpinned += "$name = $actual"
        continue
    }
    if ($actual -ne $item.Sha256.ToUpperInvariant()) {
        throw "SHA-256 불일치: $name (기대 $($item.Sha256), 실제 $actual)"
    }

    if ($name -like '*.zip') {
        $tmp = Join-Path $downloads ([IO.Path]::GetFileNameWithoutExtension($name))
        if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
        [System.IO.Compression.ZipFile]::ExtractToDirectory($file, $tmp)
        if ($item.Kind -eq 'ffmpeg') {
            $bin = Get-ChildItem -Recurse -Path $tmp -Filter 'ffmpeg.exe' | Select-Object -First 1
            if ($null -eq $bin) { throw "ffmpeg.exe가 아카이브에 없음: $name" }
            Copy-Item -Force (Join-Path $bin.DirectoryName '*') $ffmpegDir
        } else {
            Get-ChildItem -Recurse -Path $tmp -Include '*.m4v', '*.mp4', '*.mov', '*.avi', '*.mkv', '*.webm' |
                ForEach-Object { Copy-Item -Force $_.FullName $sources }
        }
        Remove-Item -Recurse -Force $tmp
    } elseif ($item.Kind -eq 'model') {
        Copy-Item -Force $file $modelsDir
    } else {
        Copy-Item -Force $file $sources
    }
}

if ($unpinned.Count -gt 0) {
    Write-Host '아래 해시를 스크립트의 Sha256에 고정한 뒤 다시 실행하세요:'
    $unpinned | ForEach-Object { Write-Host "  $_" }
    exit 1
}

$encoders = & (Join-Path $ffmpegDir 'ffmpeg.exe') -hide_banner -encoders
foreach ($required in 'libx264', 'libx265') {
    if (-not ($encoders -match $required)) { throw "생성용 ffmpeg에 $required 인코더가 없음" }
}
Write-Host "완료: $sources, $ffmpegDir"

if ($IncludeVcdb) {
    $vcdbItems = @(
        @{ Name = 'core_dataset.z01'; Sha256 = 'CC4B2F54EE6E13277C7657061C28B101B97F95E5E3897F1246BAB0C432D70DDF' },
        @{ Name = 'core_dataset.z02'; Sha256 = 'A1B99131F374C841BB79906704E64555119FFA2307BC6915AC5B843DCABDDDC3' },
        @{ Name = 'core_dataset.z03'; Sha256 = 'C34B0119BD136D02C9D288E53A8546CFE2F477F52F459FC7A483313EC32EC394' },
        @{ Name = 'core_dataset.z04'; Sha256 = '05C591E74E0E51A05703C6C7B93D6E46BF0C4E80E8AB94B0F1A5CEAE688046A5' },
        @{ Name = 'core_dataset.z05'; Sha256 = 'FE346C17FB971833B5F4DBEF8C3313D84E47D8D0F6C00F5165B7BE6CA65BBF3E' },
        @{ Name = 'core_dataset.z06'; Sha256 = '01973A3B5EAB4EF8451AC6F2434A71D14AFF8EBD2C1B0AF078DBFD20672CF522' },
        @{ Name = 'core_dataset.z07'; Sha256 = '8F700E059BF29B1DFDDE4CB9BC6C38B1AD1BA12152C70617A2116E732EB66CB6' },
        @{ Name = 'core_dataset.z08'; Sha256 = '6BB5286B05987DE11A076B4FD0985017F4CA931BC53CC1CD16510D802690F0A3' },
        @{ Name = 'core_dataset.z09'; Sha256 = '84BA7436187DC4BC41CE21475B3F70B5887DD800DA8E61BEEA660650DD322D76' },
        @{ Name = 'core_dataset.z10'; Sha256 = '31E9710787B5994118304A9F336312943C81B643A56E5E2425577755D7362F7C' },
        @{ Name = 'core_dataset.z11'; Sha256 = '7164AD7D655398E092580FDCDA734DBEAD0960E8DEE858A62E8DD4218BBC05C4' },
        @{ Name = 'core_dataset.zip'; Sha256 = '22F2E052E835F30E4BD1CC794FF2C1A564923FED7D5FA96D8DB5AFCA715A5A16' }
    )
    $vcdbTarget = Join-Path $evalRoot 'real/vcdb'
    New-Item -ItemType Directory -Force $vcdbTarget | Out-Null
    foreach ($vi in $vcdbItems) {
        $vf = Join-Path $downloads $vi.Name
        if (-not (Test-Path $vf)) {
            throw "VCDB core dataset 파트 누락: $vf. Google Drive (ID: 0B-b0CY525pH8NjdxbFNGY0JJdGs)에서 다운로드 필요."
        }
        $actual = Get-Sha256 $vf
        if ($actual -ne $vi.Sha256) {
            throw "VCDB SHA-256 불일치: $($vi.Name) (기대 $($vi.Sha256), 실제 $actual)"
        }
    }
    Write-Host "VCDB 12개 분할 파트 SHA-256 검증 완료."
    $zipFile = Join-Path $downloads 'core_dataset.zip'
    if (-not (Test-Path (Join-Path $vcdbTarget 'core_dataset'))) {
        Write-Host "VCDB 압축 해제 중..."
        & 7z.exe x -y $zipFile -o"$vcdbTarget"
        if ($LASTEXITCODE -ne 0) { throw "VCDB 압축 해제 실패 ($LASTEXITCODE)" }
    }
    Write-Host "VCDB 준비 완료: $vcdbTarget"
}
