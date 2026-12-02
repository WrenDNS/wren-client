# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Fails when a Windows program or DLL needs a DLL of the Visual C++ runtime (packaging README,
  "C runtime").

.DESCRIPTION
  Reads the import table and the delay-load import table of each file (a PE file) and prints the
  names of the DLLs it needs. The run fails when one of them is a DLL of the Visual C++
  redistributable (vcruntime*, msvcp*, msvcr* with a number, concrt*, vcomp*): a clean Windows
  install does not have them. The Universal C runtime (ucrtbase.dll and the api-ms-win-crt-*
  names) is part of Windows 10 and later, so it is not refused. Only the tables are read, so a
  DLL name that is only text in the file (a message, a path) does not count.

.PARAMETER Path
  The files to check.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string[]]$Path
)

$ErrorActionPreference = 'Stop'
$Refused = '(?i)^(vcruntime\d|msvcp\d|msvcr\d|concrt\d|vcomp\d)'

# The DLL names of the import table (directory 1, 20-byte entries, name at offset 12) and of the
# delay-load import table (directory 13, 32-byte entries, name at offset 4) of one PE file.
function Get-ImportedDlls([string]$File) {
    $bytes = [System.IO.File]::ReadAllBytes($File)
    $pe = [BitConverter]::ToInt32($bytes, 0x3C)
    if ([BitConverter]::ToUInt32($bytes, $pe) -ne 0x00004550) { throw "$File is not a PE file" }
    $sectionCount = [BitConverter]::ToUInt16($bytes, $pe + 6)
    $optionalSize = [BitConverter]::ToUInt16($bytes, $pe + 20)
    $optional = $pe + 24
    $magic = [BitConverter]::ToUInt16($bytes, $optional)
    $directories = switch ($magic) { 0x20B { $optional + 112 } 0x10B { $optional + 96 } default { throw "$File has an unknown optional header" } }
    $sections = $optional + $optionalSize
    # The file offset of a relative virtual address, from the section that holds it.
    $toOffset = {
        param([uint32]$Rva)
        for ($i = 0; $i -lt $sectionCount; $i++) {
            $s = $sections + 40 * $i
            $virtualSize = [BitConverter]::ToUInt32($bytes, $s + 8)
            $virtualAddress = [BitConverter]::ToUInt32($bytes, $s + 12)
            $rawSize = [BitConverter]::ToUInt32($bytes, $s + 16)
            $rawPointer = [BitConverter]::ToUInt32($bytes, $s + 20)
            $size = [Math]::Max($virtualSize, $rawSize)
            if ($Rva -ge $virtualAddress -and $Rva -lt $virtualAddress + $size) { return [int]($Rva - $virtualAddress + $rawPointer) }
        }
        throw "$File has an address outside its sections"
    }
    $readName = {
        param([uint32]$Rva)
        $at = & $toOffset $Rva
        $end = [Array]::IndexOf($bytes, [byte]0, $at)
        return [System.Text.Encoding]::ASCII.GetString($bytes, $at, $end - $at)
    }
    $names = @()
    foreach ($table in @(@{ Index = 1; Entry = 20; Name = 12 }, @{ Index = 13; Entry = 32; Name = 4 })) {
        $rva = [BitConverter]::ToUInt32($bytes, $directories + 8 * $table.Index)
        if ($rva -eq 0) { continue }
        $at = & $toOffset $rva
        while ($true) {
            $nameRva = [BitConverter]::ToUInt32($bytes, $at + $table.Name)
            if ($nameRva -eq 0) { break }
            $names += & $readName $nameRva
            $at += $table.Entry
        }
    }
    return $names
}

$failed = $false
foreach ($file in $Path) {
    $name = Split-Path -Leaf $file
    $dlls = @(Get-ImportedDlls $file)
    Write-Output "$name imports: $($dlls -join ', ')"
    $bad = @($dlls | Where-Object { $_ -match $Refused })
    if ($bad.Count -gt 0) {
        Write-Output "$name needs the Visual C++ runtime: $($bad -join ', ')"
        $failed = $true
    } else {
        Write-Output "$name has no Visual C++ runtime import"
    }
}
if ($failed) { exit 1 }
exit 0
