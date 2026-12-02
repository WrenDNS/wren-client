# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Prints the Windows build tools that change the bytes of a program (design 8.3, plan part 1c
  step 14).

.DESCRIPTION
  The linker (link.exe), the static C runtime libraries and the Windows SDK all feed the bytes of
  a Windows program. build-programs.sh puts this output into build-info.txt, so that a difference
  between two builds can be read as "another runner image" instead of a bug. It prints:
    - the Visual Studio version and folder (vswhere),
    - the default VC tools version,
    - the file version of the link.exe of the default VC tools version,
    - the Windows SDK versions that are installed (the Lib folder list),
    - the image name and version of a hosted runner (ImageOS, ImageVersion).
  Every part tolerates a missing piece: it prints "(not found)" or "(failed: ...)" and goes on.
  The script never fails the build. It always exits 0.

  Usage: pwsh -NoProfile -File packaging/repro/toolchain-windows.ps1
#>
[CmdletBinding()]
param()

# A failing part must never stop the rest, so errors do not stop the script.
$ErrorActionPreference = 'Continue'

# Runs one part. A thrown error becomes a line of text.
function Show-Part([string]$Name, [scriptblock]$Body) {
    try {
        $value = & $Body
        if ($null -eq $value -or "$value" -eq '') { $value = '(not found)' }
        Write-Output ("{0}: {1}" -f $Name, $value)
    } catch {
        Write-Output ("{0}: (failed: {1})" -f $Name, $_.Exception.Message)
    }
}

$pf86 = ${env:ProgramFiles(x86)}
$vswhere = $null
if ($pf86) { $vswhere = Join-Path $pf86 'Microsoft Visual Studio\Installer\vswhere.exe' }
$haveVswhere = $vswhere -and (Test-Path -LiteralPath $vswhere)

$vsPath = $null
if ($haveVswhere) {
    try {
        $vsPath = (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null | Select-Object -First 1)
    } catch { $vsPath = $null }
}

Write-Output '== Windows toolchain'
Show-Part 'vswhere' { if ($haveVswhere) { 'present' } else { $null } }
Show-Part 'Visual Studio version' {
    if ($haveVswhere) { (& $vswhere -latest -products * -property installationVersion 2>$null | Select-Object -First 1) }
}
Show-Part 'Visual Studio folder' { $vsPath }
Show-Part 'VC tools default' {
    if ($vsPath) {
        $f = Join-Path $vsPath 'VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt'
        if (Test-Path -LiteralPath $f) { (Get-Content -LiteralPath $f -TotalCount 1).Trim() }
    }
}
Show-Part 'link.exe' {
    if ($vsPath) {
        $dir = Join-Path $vsPath 'VC\Tools\MSVC'
        $link = $null
        $verFile = Join-Path $vsPath 'VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt'
        # rustc uses the default tools version, so name that link.exe first.
        if (Test-Path -LiteralPath $verFile) {
            $ver = (Get-Content -LiteralPath $verFile -TotalCount 1).Trim()
            $cand = Join-Path $dir "$ver\bin\Hostx64\x64\link.exe"
            if (Test-Path -LiteralPath $cand) { $link = Get-Item -LiteralPath $cand }
        }
        $how = 'default version'
        if (-not $link -and (Test-Path -LiteralPath $dir)) {
            # Fallback: the highest folder name. It may not be the one rustc uses.
            $how = 'fallback, newest folder'
            $link = Get-ChildItem -Path (Join-Path $dir '*\bin\Hostx64\x64\link.exe') -ErrorAction SilentlyContinue |
                Sort-Object FullName | Select-Object -Last 1
        }
        if ($link) { "{0} {1} ({2})" -f $link.VersionInfo.FileVersion, $link.FullName, $how }
    }
}
Show-Part 'Windows SDK libs' {
    $k = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -ErrorAction SilentlyContinue).KitsRoot10
    if ($k) {
        $lib = Join-Path $k 'Lib'
        if (Test-Path -LiteralPath $lib) {
            (Get-ChildItem -LiteralPath $lib -Directory -ErrorAction SilentlyContinue | Sort-Object Name | ForEach-Object { $_.Name }) -join ' '
        }
    }
}
Show-Part 'ImageOS' { $env:ImageOS }
Show-Part 'ImageVersion' { $env:ImageVersion }
exit 0
