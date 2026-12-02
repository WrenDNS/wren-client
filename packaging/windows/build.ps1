# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Builds the unsigned per-machine MSI of the Wren program (design sections 7.1 and 12 step 9).

.DESCRIPTION
  Runs the WiX Toolset 3.14 compiler and linker on packaging/windows/wix/Product.wxs. The inputs are
  the release program and the custom-action DLL built by cargo with the MSVC target, and the
  licence file. Nothing is signed here: signing is step 11 and belongs to the owner.

  Every value has NO default and must be given: the version, the publisher (Manufacturer), the
  paths and the WiX folder. The script refuses a value that the MSI tables or the WiX source could
  not carry safely.

.PARAMETER Version
  The product version: major.minor.build, or major.minor.build.revision (owner decision of
  2026-12-02: the first three from the Cargo workspace version, the fourth the CI run number).
  Ranges: 255.255.65535.65535. Windows Installer shows the fourth number but ignores it when it
  compares versions, so only the first three tell an upgrade from a downgrade. Two builds of the
  same three numbers replace each other, in either order (owner decision of 2026-12-02).

  light reports the warning ICE61 for every package: the upgrade row includes the package's own
  version, so that a build of the same three numbers is removed. That is intended. Warnings do not
  fail the build: light is run without -wx, and only its exit code is checked.

.PARAMETER Manufacturer
  The publisher name the installer shows (Add or remove programs): Wren (owner decision of
  2026-12-02). One line, no quote, no angle bracket, no ampersand, no percent sign.

.PARAMETER ProgramPath
  The release wren.exe, built by packaging/repro/build-programs.sh.

.PARAMETER CustomActionPath
  The release custom-action DLL wren_msi_ca.dll, built by packaging/repro/build-programs.sh.

.PARAMETER LicensePath
  The licence file to install beside the program (the repository's LICENSE).

.PARAMETER WixBin
  The folder that holds candle.exe and light.exe (WiX Toolset 3.14 binaries).

.PARAMETER OutFile
  The MSI to write.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$Manufacturer,
    [Parameter(Mandatory = $true)][string]$ProgramPath,
    [Parameter(Mandatory = $true)][string]$CustomActionPath,
    [Parameter(Mandatory = $true)][string]$LicensePath,
    [Parameter(Mandatory = $true)][string]$WixBin,
    [Parameter(Mandatory = $true)][string]$OutFile
)

$ErrorActionPreference = 'Stop'

# A version the Windows Installer accepts: major and minor up to 255, build up to 65535, and an
# optional fourth number up to 65535, which the installer shows but does not compare.
if ($Version -cnotmatch '^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,5})(?:\.([0-9]{1,5}))?\z') {
    throw 'Version must be major.minor.build or major.minor.build.revision, numbers only.'
}
$revision = if ($Matches[4]) { [int]$Matches[4] } else { 0 }
if ([int]$Matches[1] -gt 255 -or [int]$Matches[2] -gt 255 -or [int]$Matches[3] -gt 65535 -or $revision -gt 65535) {
    throw 'Version is out of the range the Windows Installer accepts (255.255.65535.65535).'
}

# The publisher goes into the Product element and the uninstall entry: one line, no character
# that would end an XML attribute or a Windows Installer string early.
if ([string]::IsNullOrWhiteSpace($Manufacturer) -or $Manufacturer.Length -gt 255) {
    throw 'Manufacturer must be given and at most 255 characters.'
}
if ($Manufacturer -match '["<>&%\r\n\t]' -or $Manufacturer -match '[\x00-\x1f]') {
    throw 'Manufacturer holds a character that the package cannot carry.'
}

foreach ($pair in @(
        @('ProgramPath', $ProgramPath),
        @('CustomActionPath', $CustomActionPath),
        @('LicensePath', $LicensePath))) {
    if (-not (Test-Path -LiteralPath $pair[1] -PathType Leaf)) {
        throw "$($pair[0]) is not a file: it must exist before the build."
    }
}

$candle = Join-Path $WixBin 'candle.exe'
$light = Join-Path $WixBin 'light.exe'
foreach ($tool in @($candle, $light)) {
    if (-not (Test-Path -LiteralPath $tool -PathType Leaf)) {
        throw "WiX tool not found: $tool"
    }
}

$source = Join-Path $PSScriptRoot 'wix\Product.wxs'
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("wren-msi-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$wixobj = Join-Path $work 'Product.wixobj'

try {
    & $candle -nologo -arch x64 `
        "-dVersion=$Version" "-dManufacturer=$Manufacturer" `
        "-dProgramPath=$ProgramPath" "-dCustomActionPath=$CustomActionPath" `
        "-dLicensePath=$LicensePath" `
        -out $wixobj $source
    if ($LASTEXITCODE -ne 0) { throw "candle failed with exit code $LASTEXITCODE" }

    $outDir = Split-Path -Parent $OutFile
    if ($outDir -and -not (Test-Path -LiteralPath $outDir)) {
        New-Item -ItemType Directory -Path $outDir | Out-Null
    }
    # No -wx: the expected ICE61 warning (see the help above) must not fail the build.
    & $light -nologo -out $OutFile $wixobj
    if ($LASTEXITCODE -ne 0) { throw "light failed with exit code $LASTEXITCODE" }
}
finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Output "Built $OutFile (unsigned)."
