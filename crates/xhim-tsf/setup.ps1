#Requires -Version 5.1
[CmdletBinding()]
param([ValidateSet('Status','Install','Update','Uninstall')][string]$Action = 'Status')

$ErrorActionPreference = 'Stop'
if (![Environment]::Is64BitProcess -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    throw 'Run this package in x64 PowerShell on Windows x64.'
}
$dest = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'XHIM'
$dll = Join-Path $dest 'xhim_tsf.dll'
$engine = Join-Path $dest 'xhim-engine.exe'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$startup = (Get-ItemProperty -LiteralPath $runKey -Name XHIM -ErrorAction SilentlyContinue).XHIM
$command = '"' + $engine + '"'
$key = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\CLSID\{78DCC8E0-DD29-44EA-B07D-26B711D00079}\InprocServer32'
$models = 'lm.int8.safetensors', 'lexicon.json', 'rank.json', 'jieba-LICENSE.txt', 'pypinyin-LICENSE.txt', 'wanxiang-LICENSE.txt'
$registered = if (Test-Path -LiteralPath $key) { (Get-Item -LiteralPath $key).GetValue('') }

$runtime = @('xhim-engine.exe', 'setup.ps1') + @($models | ForEach-Object { "model\$_" })
function Test-XhimEngine([string]$Exe, [string]$Argument) {
    if (!(Test-Path -LiteralPath $Exe -PathType Leaf)) { return $false }
    $process = Start-Process -FilePath $Exe -ArgumentList $Argument -WindowStyle Hidden -Wait -PassThru
    return $process.ExitCode -eq 0
}

if ($Action -eq 'Status') {
    [pscustomobject]@{
        InstallDirectory = $dest
        RegisteredServer = $registered
        EngineReady = Test-XhimEngine $engine '--status'
        StartAtLogon = $startup -eq $command
        RuntimePresent = (Test-Path -LiteralPath $dll -PathType Leaf) -and
            !($runtime | Where-Object { !(Test-Path -LiteralPath (Join-Path $dest $_) -PathType Leaf) })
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

function Start-XhimEngine {
    # Use the interactive desktop's token, outside the elevated installer.
    $shell = New-Object -ComObject Shell.Application
    $desktop = $shell.Windows().FindWindowSW(0, 0, 8, 0, 1)
    $desktop.Document.Application.ShellExecute($engine, '', $dest, 'open', 0)
    for ($i = 0; $i -lt 30; $i++) {
        Start-Sleep -Milliseconds 150
        if (Test-XhimEngine $engine '--status') { return }
    }
    throw "XHIM engine did not start. Check $engine and the model files."
}

function Stop-XhimEngine {
    $session = (Get-Process -Id $PID).SessionId
    $running = @(Get-Process -Name 'xhim-engine' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $engine })
    if ($running | Where-Object { $_.SessionId -ne $session }) {
        throw 'XHIM is running in another Windows session. Close that instance first.'
    }
    foreach ($process in $running) {
        $process.Kill()
        if (!$process.WaitForExit(5000)) { throw 'XHIM engine did not stop.' }
    }
}

function Remove-XhimFiles {
    # Try the DLL first. Keep the complete installation if an application still has it loaded.
    if (Test-Path -LiteralPath $dll) {
        try { Remove-Item -LiteralPath $dll }
        catch { throw 'DLL still in use. Switch keyboards, close applications or sign out, then retry Uninstall.' }
    }
    foreach ($name in $runtime) {
        $path = Join-Path $dest $name
        if (Test-Path -LiteralPath $path -PathType Leaf) { Remove-Item -LiteralPath $path }
    }
    foreach ($path in (Join-Path $dest 'model'), $dest) {
        if ((Test-Path -LiteralPath $path -PathType Container) -and !(Get-ChildItem -LiteralPath $path -Force)) {
            [IO.Directory]::Delete($path)
        }
    }
}

if ($Action -in 'Install', 'Update') {
    if ($PSScriptRoot -eq $dest) { throw 'Run setup from the extracted package.' }
    $files = @('xhim_tsf.dll') + $runtime
    foreach ($name in $files) {
        if (!(Test-Path -LiteralPath (Join-Path $PSScriptRoot $name) -PathType Leaf)) {
            throw "Missing $name. Extract the complete Windows archive first."
        }
    }
    if (!(Test-XhimEngine (Join-Path $PSScriptRoot 'xhim-engine.exe') '--check')) {
        throw 'Engine cannot load the packaged model. The installed version was not changed.'
    }
}

if ($Action -eq 'Install') {
    if ((Test-Path -LiteralPath $dest) -or (Test-Path -LiteralPath $key) -or $startup) {
        throw "XHIM already exists. Uninstall the existing version first. No files were overwritten."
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
    if (!(Test-Path -LiteralPath $runKey)) { [void](New-Item -Path $runKey -Force) }
    [void](New-ItemProperty -LiteralPath $runKey -Name XHIM -PropertyType String -Value $command)
    Start-XhimEngine
    Write-Output 'XHIM installed. Press Win+Space to switch keyboards.'
    return
}

if (!(Test-Path -LiteralPath $dest) -and !$registered) {
    if ($Action -eq 'Update') { throw 'Run Install first.' }
    Write-Output 'XHIM is not installed.'
    return
}
if (($registered -and $registered -ne $dll) -or !(Test-Path -LiteralPath (Join-Path $dest 'setup.ps1') -PathType Leaf)) {
    throw 'Installation ownership check failed. No files were removed.'
}
$paths = @($dest, (Join-Path $dest 'model'), $dll) + @($runtime | ForEach-Object { Join-Path $dest $_ })
foreach ($path in $paths) {
    if ((Test-Path -LiteralPath $path) -and ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Unexpected link at $path. No files were removed."
    }
}
if ($Action -eq 'Update') {
    if ($registered -ne $dll -or !(Test-Path -LiteralPath $engine -PathType Leaf)) {
        throw 'This installation needs a full uninstall and install before engine-only updates.'
    }
    Stop-XhimEngine
    foreach ($name in $runtime) {
        [IO.File]::Copy((Join-Path $PSScriptRoot $name), (Join-Path $dest $name), $true)
    }
    Start-XhimEngine
    Write-Output 'XHIM engine and model updated. The registered DLL was left in place.'
    return
}

if ($registered) { Invoke-XhimRegistration -Uninstall }
if (Test-Path -LiteralPath $key) { throw 'Registration still exists. Files were kept.' }
Stop-XhimEngine
if ($startup -eq $command) { Remove-ItemProperty -LiteralPath $runKey -Name XHIM }
Remove-XhimFiles
Write-Output 'XHIM uninstalled.'
