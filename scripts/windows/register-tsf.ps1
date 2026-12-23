# Development registration for a matching 64-bit build. Keep the DLL at this
# path while registered. Close test editors before replacing or removing it.
# Use -Refresh when upgrading a cached name or icon. Windows may move the
# re-enabled Zeta layout to the end of the user's switcher.
[CmdletBinding(DefaultParameterSetName='Register')]
param(
    [Parameter(Mandatory, Position=0)]
    [string] $Dll,
    [Parameter(ParameterSetName='Register')]
    [switch] $Refresh,
    [Parameter(ParameterSetName='Unregister')]
    [switch] $Unregister
)

$ErrorActionPreference = 'Stop'
if (![Environment]::Is64BitProcess) { throw 'Run this script in 64-bit PowerShell.' }
$path = (Get-Item -LiteralPath $Dll -ErrorAction Stop).FullName
if ([IO.Path]::GetFileName($path) -ne 'zeta_tsf.dll') { throw 'Expected zeta_tsf.dll.' }

# regsvr32 handles the machine registration. The language list must be
# updated in the original user's session, even when elevation uses another account.
if (!('Zeta.InputProfile' -as [type])) {
    Add-Type -Namespace Zeta -Name InputProfile -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("input.dll", CharSet=System.Runtime.InteropServices.CharSet.Unicode, ExactSpelling=true)]
public static extern bool InstallLayoutOrTip(string profile, uint flags);
'@
}
$profile = '0804:{C7467881-C6B9-4A50-93A0-A6EE038782EB}{93E89F6D-3E93-4F10-9A3A-128AB3F1592F}'
$flags = '/s'
if ($Unregister) {
    if (![Zeta.InputProfile]::InstallLayoutOrTip($profile, 1)) {
        throw 'Could not disable the Zeta profile.'
    }
    $flags += ' /u'
}
$process = Start-Process -FilePath "$env:SystemRoot\System32\regsvr32.exe" -Verb RunAs -Wait -PassThru -ArgumentList ($flags + ' "' + $path + '"')
if ($process.ExitCode -ne 0) { throw "regsvr32 failed with exit code $($process.ExitCode)" }
if (!$Unregister) {
    try {
        # Win+Space can coalesce back-to-back changes and retain the old name
        # and icon. Give the shell time to observe removal during an upgrade.
        if ($Refresh -and [Zeta.InputProfile]::InstallLayoutOrTip($profile, 1)) {
            Start-Sleep -Seconds 1
        }
    } finally {
        if (![Zeta.InputProfile]::InstallLayoutOrTip($profile, 0)) {
            throw 'Zeta is registered but could not be enabled for the current user.'
        }
    }
}
