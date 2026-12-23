# Read-only integration check. Run after register-tsf.ps1 in 64-bit Windows.
param([Parameter(Mandatory, Position=0)] [string] $Dll)

$ErrorActionPreference = 'Stop'
$clsid = '{C7467881-C6B9-4A50-93A0-A6EE038782EB}'
$profile = '{93E89F6D-3E93-4F10-9A3A-128AB3F1592F}'
$key = "HKLM:\SOFTWARE\Microsoft\CTF\TIP\$clsid\LanguageProfile\0x00000804\$profile"
$entry = Get-ItemProperty -LiteralPath $key
if ($entry.Description -cne 'Zeta') { throw 'The registered profile name is not exactly Zeta.' }
if ($entry.IconFile -ne (Get-Item -LiteralPath $Dll).FullName) {
    throw 'The profile points to a different icon file.'
}

if (!('Zeta.ProfileIcon' -as [type])) {
    Add-Type -Namespace Zeta -Name ProfileIcon -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("shell32.dll", CharSet=System.Runtime.InteropServices.CharSet.Unicode)]
public static extern uint ExtractIconEx(string file, int index, out IntPtr large, out IntPtr small, uint count);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool DestroyIcon(IntPtr icon);
'@
}
$large = $small = [IntPtr]::Zero
try {
    $count = [Zeta.ProfileIcon]::ExtractIconEx($entry.IconFile, $entry.IconIndex, [ref]$large, [ref]$small, 1)
    if ($count -ne 2 -or !$large -or !$small) { throw 'Cannot extract both sizes of the Zeta profile icon.' }
} finally {
    if ($large) { [void][Zeta.ProfileIcon]::DestroyIcon($large) }
    if ($small) { [void][Zeta.ProfileIcon]::DestroyIcon($small) }
}
