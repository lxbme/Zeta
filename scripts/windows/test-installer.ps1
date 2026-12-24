# Run in the original, unelevated x64 session after installing or uninstalling.
[CmdletBinding()]
param([switch]$Uninstalled)
$ErrorActionPreference = 'Stop'
$user = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($user)
if (![Environment]::Is64BitProcess -or $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Use a non-elevated 64-bit PowerShell session.'
}

$clsid = '{C7467881-C6B9-4A50-93A0-A6EE038782EB}'
$tip = "0804:$clsid{93E89F6D-3E93-4F10-9A3A-128AB3F1592F}"
$com = "HKLM:\SOFTWARE\Classes\CLSID\$clsid\InprocServer32"
$uninstall = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Zeta.Windows_is1'
foreach ($key in 'HKLM:\SOFTWARE\Zeta', $com, $uninstall) {
    if ((Test-Path -LiteralPath $key) -eq $Uninstalled.IsPresent) { throw "Unexpected registration at $key" }
}
if (((Get-WinUserLanguageList).InputMethodTips -contains $tip) -eq $Uninstalled.IsPresent) {
    throw 'Unexpected Zeta state in Win+Space.'
}

if ($Uninstalled) {
    $startup = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run').Zeta
    if ($startup -like '*zeta-host.exe*') { throw 'Startup entry remains.' }
    'Zeta is no longer registered.'
    return
}

$root = Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Zeta' -Name InstallDir
$dll = (Get-Item -LiteralPath $com).GetValue('')
if (!(Split-Path -Parent (Split-Path -Parent $dll)).Equals("$root\tsf", [StringComparison]::OrdinalIgnoreCase)) {
    throw "Wrong TSF binary: $dll"
}
& "$PSScriptRoot\test-tsf-profile.ps1" $dll
foreach ($file in 'zeta-gui.exe','zeta-host.exe','rime.dll','rime-data\rime_ice.schema.yaml') {
    if (!(Test-Path -LiteralPath "$root\$file" -PathType Leaf)) { throw "Missing $file" }
}
$daemon = @(Get-Process -Name zeta-daemon | Where-Object { $_.Path -eq "$root\zeta-daemon.exe" })
if ($daemon.Count -ne 1) { throw 'Expected exactly one installed daemon.' }
$status = & "$root\zeta-cli.exe" ping --json | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or $status.pinyin_engine -ne 'librime') { throw 'Real Rime input is unavailable.' }

function Test-DirectoryWrite([string]$Directory) {
    $path = Join-Path $Directory ([IO.Path]::GetRandomFileName())
    try {
        $file = [IO.File]::Open($path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    } catch [UnauthorizedAccessException] {
        return $false
    }
    $file.Dispose()
    [IO.File]::Delete($path)
    return $true
}
foreach ($path in $root, "$root\assets", (Split-Path -Parent $dll)) {
    if (Test-DirectoryWrite $path) { throw "Unauthorised write allowed at $path" }
}
if (!(Test-DirectoryWrite "$root\assets\$($user.User.Value)")) { throw 'Model directory is read-only.' }
"Verified registration, live librime daemon, read-only binaries and writable downloads in $root"
