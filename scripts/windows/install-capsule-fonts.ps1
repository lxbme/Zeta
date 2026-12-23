# Optional development setup for matching the Linux preset. Supply the
# directory containing the same Noto Sans CJK TTCs used on the Linux desktop.
# Only the current user's font list is changed. Sign out and back in to apply.
[CmdletBinding(DefaultParameterSetName='Install')]
param(
    [Parameter(Mandatory, Position=0, ParameterSetName='Install')]
    [string] $Source,
    [Parameter(Mandatory, ParameterSetName='Remove')]
    [switch] $Uninstall
)

$ErrorActionPreference = 'Stop'
$fonts = Join-Path $env:LOCALAPPDATA 'Microsoft\Windows\Fonts'
$key = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Fonts'
$files = foreach ($weight in 'Regular', 'Medium') {
    $name = "NotoSansCJK-$weight.ttc"
    $path = Join-Path $fonts "Zeta-$name"
    $label = "Zeta Noto Sans CJK $weight (OpenType)"
    $registered = if (Test-Path -LiteralPath $key) { (Get-Item -LiteralPath $key).GetValue($label) }
    if ($registered -and $registered -ne $path) {
        throw "Font value already in use: $label"
    }
    if ($Uninstall) {
        if ($registered) {
            # Files copied from read-only installation media keep that attribute.
            if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Force }
            Remove-ItemProperty -LiteralPath $key -Name $label
        }
        continue
    }
    $inputFile = Get-Item -LiteralPath (Join-Path $Source $name)
    if (Test-Path -LiteralPath $path) {
        if (!$registered -or (Get-FileHash -LiteralPath $path).Hash -ne (Get-FileHash -LiteralPath $inputFile.FullName).Hash) {
            throw "Refusing to overwrite an existing font: $path"
        }
        continue
    }
    [pscustomobject]@{ Source=$inputFile.FullName; Path=$path; Label=$label }
}

if ($files) {
    New-Item -ItemType Directory -Path $fonts -Force | Out-Null
    if (!(Test-Path -LiteralPath $key)) { New-Item -Path $key | Out-Null }
    foreach ($file in $files) {
        [IO.File]::Copy($file.Source, $file.Path)
        New-ItemProperty -LiteralPath $key -Name $file.Label -Value $file.Path -PropertyType String -Force | Out-Null
    }
}
Write-Output 'Sign out and back in to refresh the Windows font list.'
