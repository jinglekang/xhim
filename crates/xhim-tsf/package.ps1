#Requires -Version 5.1
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$arch = 'x86_64-pc-windows-msvc'
$target = if ($env:CARGO_TARGET_DIR) {
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($env:CARGO_TARGET_DIR)
} else { Join-Path $root 'target' }

$files = [ordered]@{
    'setup.ps1' = Join-Path $PSScriptRoot 'setup.ps1'
    'xhim-engine.exe' = Join-Path $target "$arch\release\xhim-engine.exe"
    'xhim_tsf.dll' = Join-Path $target "$arch\release\xhim_tsf.dll"
}
foreach ($name in 'lm.int8.safetensors', 'lexicon.json', 'rank.json', 'jieba-LICENSE.txt', 'pypinyin-LICENSE.txt', 'wanxiang-LICENSE.txt') {
    $path = Join-Path $root "model\$name"
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing $path. See docs/TRAINING.md." }
    $files["model/$name"] = $path
}

Push-Location -LiteralPath $root
try {
    cargo build --locked --release -p xhim-tsf -p xhim-engine --target $arch --target-dir $target
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed ($LASTEXITCODE)." }
} finally {
    Pop-Location
}

# Only the explicit runtime files go in the archive, even after repeated builds.
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$release = [IO.Directory]::CreateDirectory((Join-Path $root 'release')).FullName
$archivePath = Join-Path $release 'xhim-windows-x64.zip'
$temp = Join-Path $release ([IO.Path]::GetRandomFileName())
try {
    $zip = [IO.Compression.ZipFile]::Open($temp, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($item in $files.GetEnumerator()) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $item.Value, $item.Key)
        }
    } finally {
        $zip.Dispose()
    }
    Move-Item -LiteralPath $temp -Destination $archivePath -Force
} finally {
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
}
Write-Output $archivePath
