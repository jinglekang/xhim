#Requires -Version 5.1
[CmdletBinding()]
param([ValidateSet('Status','Install','Uninstall')][string]$Action = 'Status')

$ErrorActionPreference = 'Stop'
if (![Environment]::Is64BitProcess -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    throw 'Run this package in x64 PowerShell on Windows x64.'
}
$dest = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'XHIM'
$dll = Join-Path $dest 'xhim_tsf.dll'
$key = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\CLSID\{78DCC8E0-DD29-44EA-B07D-26B711D00079}\InprocServer32'
$models = 'lm.int8.safetensors', 'lexicon.json', 'rank.json', 'jieba-LICENSE.txt', 'pypinyin-LICENSE.txt', 'wanxiang-LICENSE.txt'
$registered = if (Test-Path -LiteralPath $key) { (Get-Item -LiteralPath $key).GetValue('') }

if ($Action -eq 'Status') {
    [pscustomobject]@{
        InstallDirectory = $dest
        RegisteredServer = $registered
        RuntimePresent = (Test-Path -LiteralPath $dll -PathType Leaf) -and
            !($models | Where-Object { !(Test-Path -LiteralPath (Join-Path $dest "model\$_") -PathType Leaf) })
    }
    return
}

$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Open x64 PowerShell as administrator using your own account and retry.'
}

function Invoke-XhimRegistration([switch]$Uninstall) {
    $argsList = if ($Uninstall) { '/s /u' } else { '/s' }
    $exe = Join-Path ([Environment]::SystemDirectory) 'regsvr32.exe'
    $process = Start-Process -FilePath $exe -ArgumentList ($argsList + ' "' + $dll + '"') -WindowStyle Hidden -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "regsvr32 failed ($($process.ExitCode)). See docs/WINDOWS.md." }
}

function Remove-XhimFiles {
    # Try the DLL first. Keep the complete installation if an application still has it loaded.
    if (Test-Path -LiteralPath $dll) {
        try { Remove-Item -LiteralPath $dll }
        catch { throw 'DLL still in use. Switch keyboards, close applications or sign out, then retry Uninstall.' }
    }
    foreach ($name in $models) {
        $path = Join-Path $dest "model\$name"
        if (Test-Path -LiteralPath $path -PathType Leaf) { Remove-Item -LiteralPath $path }
    }
    $script = Join-Path $dest 'setup.ps1'
    if (Test-Path -LiteralPath $script -PathType Leaf) { Remove-Item -LiteralPath $script }
    foreach ($path in (Join-Path $dest 'model'), $dest) {
        if ((Test-Path -LiteralPath $path -PathType Container) -and !(Get-ChildItem -LiteralPath $path -Force)) {
            [IO.Directory]::Delete($path)
        }
    }
}

if ($Action -eq 'Install') {
    if ((Test-Path -LiteralPath $dest) -or (Test-Path -LiteralPath $key)) {
        throw "XHIM already exists. Uninstall the existing version first. No files were overwritten."
    }
    $files = @('setup.ps1', 'xhim_tsf.dll') + @($models | ForEach-Object { "model\$_" })
    foreach ($name in $files) {
        if (!(Test-Path -LiteralPath (Join-Path $PSScriptRoot $name) -PathType Leaf)) {
            throw "Missing $name. Extract the complete Windows archive before installing."
        }
    }
    [void](New-Item -ItemType Directory -Path $dest)
    try {
        [void](New-Item -ItemType Directory -Path (Join-Path $dest 'model'))
        foreach ($name in $files) {
            [IO.File]::Copy((Join-Path $PSScriptRoot $name), (Join-Path $dest $name))
        }
        Invoke-XhimRegistration
    } catch {
        if (!(Test-Path -LiteralPath $key)) { Remove-XhimFiles }
        throw
    }
    Write-Output 'XHIM installed. Press Win+Space to switch keyboards.'
    return
}

if (!(Test-Path -LiteralPath $dest) -and !$registered) {
    Write-Output 'XHIM is not installed.'
    return
}
if (($registered -and $registered -ne $dll) -or !(Test-Path -LiteralPath (Join-Path $dest 'setup.ps1') -PathType Leaf)) {
    throw 'Installation ownership check failed. No files were removed.'
}
foreach ($path in $dest, (Join-Path $dest 'model'), $dll) {
    if ((Test-Path -LiteralPath $path) -and ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Unexpected link at $path. No files were removed."
    }
}
if ($registered) { Invoke-XhimRegistration -Uninstall }
if (Test-Path -LiteralPath $key) { throw 'Registration still exists. Files were kept.' }
Remove-XhimFiles
Write-Output 'XHIM uninstalled.'
