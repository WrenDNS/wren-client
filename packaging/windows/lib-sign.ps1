# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Shared helpers for Windows Artifact Signing and PE signature verification (design sections 8.2,
  8.3, 8.6 and 12 step 11). Dot-source this file; do not run it directly.
#>

Set-StrictMode -Version Latest

# The full DefaultAzureCredential provider list (Azure.Identity). New-ArtifactSigningMetadata
# excludes every provider except the one explicitly selected by WREN_WIN_SIGN_CREDENTIAL so that
# signing never falls back to an unintended ambient sign-in.
$script:AllAzureCredentials = @(
    'EnvironmentCredential',
    'WorkloadIdentityCredential',
    'ManagedIdentityCredential',
    'SharedTokenCacheCredential',
    'VisualStudioCredential',
    'VisualStudioCodeCredential',
    'AzureCliCredential',
    'AzurePowerShellCredential',
    'AzureDeveloperCliCredential',
    'InteractiveBrowserCredential'
)

# Providers permitted for signing runs: explicit service-principal environment credentials,
# federated workload identity, managed identity, or an isolated Azure CLI profile (AZURE_CONFIG_DIR).
$script:AllowedSignCredentials = @(
    'EnvironmentCredential',
    'WorkloadIdentityCredential',
    'ManagedIdentityCredential',
    'AzureCliCredential'
)

$script:DefaultTimestampUrl = 'http://timestamp.acs.microsoft.com'
$script:ExpectedUpgradeCode = '{76F2E93A-9198-4EF6-8D6D-3FEF78D0D4DB}'

# Well-known SIDs allowed to hold write rights on the signing scripts in the signing checkout.
$script:AdminWriteSids = @(
    'S-1-5-32-544',   # Administrators
    'S-1-5-18',       # SYSTEM
    'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464', # TrustedInstaller
    'S-1-3-0'         # CREATOR OWNER
)

$script:WriteMask = [uint32](
    [System.Security.AccessControl.FileSystemRights]::WriteData -bor
    [System.Security.AccessControl.FileSystemRights]::AppendData -bor
    [System.Security.AccessControl.FileSystemRights]::WriteAttributes -bor
    [System.Security.AccessControl.FileSystemRights]::WriteExtendedAttributes -bor
    [System.Security.AccessControl.FileSystemRights]::Delete -bor
    [System.Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles -bor
    [System.Security.AccessControl.FileSystemRights]::ChangePermissions -bor
    [System.Security.AccessControl.FileSystemRights]::TakeOwnership -bor
    0x40000000 -bor # GENERIC_WRITE
    0x10000000      # GENERIC_ALL
)

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][AllowEmptyString()][string]$Content
    )
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $utf8)
}

function Get-FileSha256Lower {
    param([Parameter(Mandatory = $true)][string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Test-ValidMsiVersion {
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Version)
    if ($Version -cnotmatch '^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,4})(?:\.(0|[1-9][0-9]{0,4}))?\z') {
        return $false
    }
    $major = [int]$Matches[1]
    $minor = [int]$Matches[2]
    $build = [int]$Matches[3]
    $rev = if ($Matches[4]) { [int]$Matches[4] } else { 0 }
    return ($major -le 255 -and $minor -le 255 -and $build -le 65535 -and $rev -le 65535)
}

function Test-ValidManufacturer {
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Manufacturer)
    if ([string]::IsNullOrWhiteSpace($Manufacturer) -or $Manufacturer.Length -gt 255) {
        return $false
    }
    if ($Manufacturer -match '["<>&%\r\n\t]' -or $Manufacturer -match '[\x00-\x1f]') {
        return $false
    }
    return $true
}

function Test-ArtifactSigningConfig {
    param(
        [AllowEmptyString()][string]$Endpoint,
        [AllowEmptyString()][string]$Account,
        [AllowEmptyString()][string]$Profile,
        [AllowEmptyString()][string]$Publisher,
        [AllowEmptyString()][string]$Credential,
        [AllowEmptyString()][string]$TimestampUrl
    )
    if ([string]::IsNullOrWhiteSpace($Endpoint)) {
        return 'WREN_WIN_SIGN_ENDPOINT is not set'
    }
    $uri = $null
    if (-not [System.Uri]::TryCreate($Endpoint, [System.UriKind]::Absolute, [ref]$uri)) {
        return 'WREN_WIN_SIGN_ENDPOINT is not a valid URL'
    }
    if ($uri.Scheme -cne 'https' -or -not [string]::IsNullOrEmpty($uri.UserInfo) -or
        -not [string]::IsNullOrEmpty($uri.Query) -or -not [string]::IsNullOrEmpty($uri.Fragment) -or
        ($uri.AbsolutePath -ne '/' -and $uri.AbsolutePath -ne '') -or
        $uri.Host -cnotmatch '^[a-z0-9][a-z0-9-]*\.codesigning\.azure\.net\z') {
        return 'WREN_WIN_SIGN_ENDPOINT must be https://<region>.codesigning.azure.net with no path, query, fragment or credentials'
    }
    if ([string]::IsNullOrWhiteSpace($Account) -or $Account -cnotmatch '^[A-Za-z0-9][A-Za-z0-9-]{1,22}[A-Za-z0-9]\z') {
        return 'WREN_WIN_SIGN_ACCOUNT is not set or malformed'
    }
    if ([string]::IsNullOrWhiteSpace($Profile) -or $Profile -cnotmatch '^[A-Za-z0-9][A-Za-z0-9-]{0,62}\z') {
        return 'WREN_WIN_SIGN_PROFILE is not set or malformed'
    }
    if ([string]::IsNullOrWhiteSpace($Publisher) -or $Publisher.Length -gt 255 -or $Publisher -match '[\x00-\x1f]') {
        return 'WREN_WIN_SIGN_PUBLISHER is not set or holds a control character'
    }
    if ($script:AllowedSignCredentials -cnotcontains $Credential) {
        return "WREN_WIN_SIGN_CREDENTIAL must be one of: $($script:AllowedSignCredentials -join ', ')"
    }
    if ([string]::IsNullOrWhiteSpace($TimestampUrl)) {
        return 'WREN_WIN_SIGN_TIMESTAMP_URL is empty'
    }
    $tsUri = $null
    if (-not [System.Uri]::TryCreate($TimestampUrl, [System.UriKind]::Absolute, [ref]$tsUri)) {
        return 'WREN_WIN_SIGN_TIMESTAMP_URL is not a valid URL'
    }
    if ($TimestampUrl -cne $script:DefaultTimestampUrl -and $tsUri.Scheme -cne 'https') {
        return "WREN_WIN_SIGN_TIMESTAMP_URL must be $($script:DefaultTimestampUrl) or an https:// timestamp URL"
    }
    if (-not [string]::IsNullOrEmpty($tsUri.UserInfo) -or -not [string]::IsNullOrEmpty($tsUri.Fragment)) {
        return 'WREN_WIN_SIGN_TIMESTAMP_URL must not carry credentials or a fragment'
    }
    return $null
}

function New-ArtifactSigningMetadata {
    param(
        [Parameter(Mandatory = $true)][string]$Endpoint,
        [Parameter(Mandatory = $true)][string]$Account,
        [Parameter(Mandatory = $true)][string]$Profile,
        [Parameter(Mandatory = $true)][string]$Credential
    )
    if ($script:AllowedSignCredentials -cnotcontains $Credential) {
        throw "Unsupported credential provider: $Credential"
    }
    $exclude = @($script:AllAzureCredentials | Where-Object { $_ -cne $Credential })
    $obj = [ordered]@{
        Endpoint               = $Endpoint.TrimEnd('/')
        CodeSigningAccountName = $Account
        CertificateProfileName = $Profile
        ExcludeCredentials     = $exclude
    }
    return ($obj | ConvertTo-Json -Depth 4)
}

# Reads a SHA256SUMS file ("<64 hex>  <name>" or "<64 hex> <name>"). Returns a hashtable of
# filename -> lowercase 64-hex hash. Rejects malformed or duplicate entries.
function Read-Sha256Sums {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "hash list not found: $Path"
    }
    $map = @{}
    $lines = [System.IO.File]::ReadAllLines($Path)
    foreach ($raw in $lines) {
        $line = $raw.Trim()
        if ([string]::IsNullOrEmpty($line)) { continue }
        if ($line -cnotmatch '^([0-9a-fA-F]{64})[ \t]+\*?(.+)\z') {
            throw "malformed line in hash list: $Path"
        }
        $hash = $Matches[1].ToLowerInvariant()
        $name = $Matches[2].Trim()
        if ($map.ContainsKey($name)) {
            throw "duplicate entry '$name' in hash list: $Path"
        }
        $map[$name] = $hash
    }
    return $map
}

function Test-PathUnder {
    param(
        [Parameter(Mandatory = $true)][string]$Child,
        [Parameter(Mandatory = $true)][string]$Parent
    )
    $c = [System.IO.Path]::GetFullPath($Child).TrimEnd('\', '/')
    $p = [System.IO.Path]::GetFullPath($Parent).TrimEnd('\', '/')
    if ($c.Equals($p, [System.StringComparison]::OrdinalIgnoreCase)) { return $true }
    return $c.StartsWith($p + '\', [System.StringComparison]::OrdinalIgnoreCase)
}

function Get-PathAcl {
    param([Parameter(Mandatory = $true)][string]$Path)
    $item = Get-Item -LiteralPath $Path -Force
    if ($PSVersionTable.PSEdition -eq 'Core') {
        if ($item -is [System.IO.DirectoryInfo]) {
            return [System.IO.FileSystemAclExtensions]::GetAccessControl($item)
        }
        return [System.IO.FileSystemAclExtensions]::GetAccessControl([System.IO.FileInfo]$item)
    }
    return $item.GetAccessControl()
}

function Test-FileAclSafe {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [string]$CurrentUserSid
    )
    if (-not (Test-Path -LiteralPath $Path)) {
        return "path does not exist: $Path"
    }
    if (-not $CurrentUserSid) {
        $CurrentUserSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    }
    $allowed = @($script:AdminWriteSids) + @($CurrentUserSid)
    $acl = Get-PathAcl -Path $Path
    $ownerSid = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    if ($allowed -notcontains $ownerSid) {
        return "owner ($ownerSid) is not the current user, Administrators, SYSTEM or TrustedInstaller: $Path"
    }
    $rules = $acl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])
    foreach ($rule in $rules) {
        if ($rule.AccessControlType -ne [System.Security.AccessControl.AccessControlType]::Allow) { continue }
        if (($rule.PropagationFlags -band [System.Security.AccessControl.PropagationFlags]::InheritOnly) -ne 0) { continue }
        $rights = [uint32]$rule.FileSystemRights
        if (($rights -band $script:WriteMask) -eq 0) { continue }
        $sid = $rule.IdentityReference.Value
        if ($allowed -notcontains $sid) {
            return "write right granted to $sid on $Path"
        }
    }
    return $null
}

# Parses a PE32+ (64-bit) Windows executable or DLL from raw bytes. Returns a hashtable with header
# offsets, section bounds, and the IMAGE_DIRECTORY_ENTRY_SECURITY table (file offset and size).
# Returns $null (setting OutError) on any structural fault.
function Get-PeInfo {
    param(
        [Parameter(Mandatory = $true)][byte[]]$Bytes,
        [ref]$OutError
    )
    $len = $Bytes.Length
    if ($len -lt 0x40) {
        $OutError.Value = 'file is shorter than the DOS header'
        return $null
    }
    if ($Bytes[0] -ne 0x4D -or $Bytes[1] -ne 0x5A) {
        $OutError.Value = 'missing MZ signature'
        return $null
    }
    $pe = [BitConverter]::ToInt32($Bytes, 0x3C)
    if ($pe -lt 0x40 -or $pe + 24 -gt $len) {
        $OutError.Value = 'PE header offset is out of range'
        return $null
    }
    if ([BitConverter]::ToUInt32($Bytes, $pe) -ne 0x00004550) {
        $OutError.Value = 'missing PE signature'
        return $null
    }
    $machine = [BitConverter]::ToUInt16($Bytes, $pe + 4)
    if ($machine -ne 0x8664 -and $machine -ne 0xAA64) {
        $OutError.Value = ("unsupported PE machine 0x{0:X4} (expected x64 or arm64)" -f $machine)
        return $null
    }
    $numSections = [BitConverter]::ToUInt16($Bytes, $pe + 6)
    $optSize = [BitConverter]::ToUInt16($Bytes, $pe + 20)
    $opt = $pe + 24
    if ($optSize -lt 152 -or $opt + $optSize -gt $len) {
        $OutError.Value = 'optional header size is out of range'
        return $null
    }
    $magic = [BitConverter]::ToUInt16($Bytes, $opt)
    if ($magic -ne 0x020B) {
        $OutError.Value = ("not a PE32+ (64-bit) image (magic 0x{0:X4})" -f $magic)
        return $null
    }
    $numDirs = [BitConverter]::ToUInt32($Bytes, $opt + 108)
    if ($numDirs -lt 5 -or (112 + ($numDirs * 8)) -gt $optSize) {
        $OutError.Value = 'data directory count is out of range'
        return $null
    }
    $secTableOff = $opt + $optSize
    $secTableEnd = $secTableOff + ($numSections * 40)
    if ($secTableEnd -gt $len) {
        $OutError.Value = 'section table exceeds file length'
        return $null
    }
    $maxRawEnd = [int64]$secTableEnd
    for ($i = 0; $i -lt $numSections; $i++) {
        $s = $secTableOff + ($i * 40)
        $rawSize = [int64][BitConverter]::ToUInt32($Bytes, $s + 16)
        $rawPtr = [int64][BitConverter]::ToUInt32($Bytes, $s + 20)
        if ($rawSize -gt 0) {
            $end = $rawPtr + $rawSize
            if ($end -gt $len) {
                $OutError.Value = "section $i exceeds file length"
                return $null
            }
            if ($end -gt $maxRawEnd) { $maxRawEnd = $end }
        }
    }
    $checksumOff = $opt + 64
    $secDirOff = $opt + 144 # opt + 112 + (4 * 8)
    $secFileOff = [int64][BitConverter]::ToUInt32($Bytes, $secDirOff)
    $secSize = [int64][BitConverter]::ToUInt32($Bytes, $secDirOff + 4)

    return @{
        Length       = [int64]$len
        PeOffset     = $pe
        Machine      = $machine
        NumSections  = $numSections
        OptOffset    = $opt
        OptSize      = $optSize
        ChecksumOff  = $checksumOff
        SecDirOff    = $secDirOff
        SecFileOff   = $secFileOff
        SecSize      = $secSize
        MaxRawEnd    = $maxRawEnd
    }
}

# Proves that a signed PE32+ file differs from its unsigned input ONLY in Authenticode signing:
#   1. Both are valid PE32+ (x64 or arm64) binaries.
#   2. The unsigned binary carries no Security Directory (offset=0, size=0).
#   3. The signed binary carries a Security Directory starting at or after the unsigned file end
#      (and after all sections), 8-byte aligned, with 0..7 zero alignment bytes at most, and ending
#      exactly at EOF (nothing hides after the certificate table).
#   4. Every WIN_CERTIFICATE entry in the Security Directory has revision 0x0200 and type 0x0002
#      (WIN_CERT_TYPE_PKCS_SIGNED_DATA), and walking the 8-byte-padded entries reaches EOF exactly.
#   5. Every byte of [0 .. unsigned.Length) is byte-for-byte identical between signed and unsigned
#      except the 4-byte PE CheckSum and the 8-byte Security Directory entry.
# Returns $null on pass, or a plain error string on failure.
function Test-PeSignatureOnly {
    param(
        [Parameter(Mandatory = $true)][string]$SignedPath,
        [Parameter(Mandatory = $true)][string]$UnsignedPath
    )
    if (-not (Test-Path -LiteralPath $SignedPath -PathType Leaf)) { return "signed file missing: $SignedPath" }
    if (-not (Test-Path -LiteralPath $UnsignedPath -PathType Leaf)) { return "unsigned file missing: $UnsignedPath" }
    $sBytes = [System.IO.File]::ReadAllBytes($SignedPath)
    $uBytes = [System.IO.File]::ReadAllBytes($UnsignedPath)

    $err = $null
    $sInfo = Get-PeInfo -Bytes $sBytes -OutError ([ref]$err)
    if ($null -eq $sInfo) { return "signed file is not a valid PE32+: $err" }
    $uInfo = Get-PeInfo -Bytes $uBytes -OutError ([ref]$err)
    if ($null -eq $uInfo) { return "unsigned file is not a valid PE32+: $err" }

    if ($uInfo.SecFileOff -ne 0 -or $uInfo.SecSize -ne 0) {
        return 'the unsigned PE already carries a Security Directory'
    }
    if ($sInfo.SecFileOff -eq 0 -or $sInfo.SecSize -lt 8) {
        return 'the signed PE carries no Authenticode Security Directory'
    }
    if ($sInfo.Machine -ne $uInfo.Machine -or $sInfo.PeOffset -ne $uInfo.PeOffset -or $sInfo.OptSize -ne $uInfo.OptSize) {
        return 'the PE header layout changed during signing'
    }
    if (($sInfo.SecFileOff % 8) -ne 0) {
        return 'the Security Directory offset is not 8-byte aligned'
    }
    if ($sInfo.SecFileOff -lt $uInfo.Length -or $sInfo.SecFileOff -lt $sInfo.MaxRawEnd) {
        return 'the Security Directory overlaps the unsigned PE content'
    }
    $padLen = $sInfo.SecFileOff - $uInfo.Length
    if ($padLen -ge 8) {
        return "alignment padding before the Security Directory is $padLen bytes (must be under 8)"
    }
    if (($sInfo.SecFileOff + $sInfo.SecSize) -ne $sInfo.Length) {
        return 'the Security Directory does not end at EOF'
    }

    # Check any alignment padding bytes [unsigned.Length .. SecFileOff) are all zero.
    for ($p = $uInfo.Length; $p -lt $sInfo.SecFileOff; $p++) {
        if ($sBytes[$p] -ne 0) {
            return "non-zero byte in alignment padding before the Security Directory at offset $p"
        }
    }

    # Walk WIN_CERTIFICATE entries inside [SecFileOff .. Length): each must be PKCS#7 SignedData.
    $pos = $sInfo.SecFileOff
    $certCount = 0
    while ($pos -lt $sInfo.Length) {
        if (($pos + 8) -gt $sInfo.Length) {
            return 'truncated WIN_CERTIFICATE entry in the Security Directory'
        }
        $dwLen = [int64][BitConverter]::ToUInt32($sBytes, [int]$pos)
        $wRev = [BitConverter]::ToUInt16($sBytes, [int]$pos + 4)
        $wType = [BitConverter]::ToUInt16($sBytes, [int]$pos + 6)
        if ($dwLen -lt 8 -or ($pos + $dwLen) -gt $sInfo.Length) {
            return 'WIN_CERTIFICATE dwLength is out of range'
        }
        if ($wRev -ne 0x0200 -or $wType -ne 0x0002) {
            return ("unexpected WIN_CERTIFICATE revision/type (0x{0:X4}/0x{1:X4})" -f $wRev, $wType)
        }
        if (($pos + $dwLen) -eq $sInfo.Length) {
            $pos = $sInfo.Length
            $certCount++
            break
        }
        $padded = ($dwLen + 7) -band (-bnot [int64]7)
        if (($pos + $padded) -gt $sInfo.Length) {
            return 'WIN_CERTIFICATE padded length exceeds Security Directory'
        }
        # Any 8-byte alignment tail inside a WIN_CERTIFICATE slot must be zero.
        for ($z = $pos + $dwLen; $z -lt ($pos + $padded); $z++) {
            if ($sBytes[$z] -ne 0) {
                return "non-zero padding inside WIN_CERTIFICATE slot at offset $z"
            }
        }
        $pos += $padded
        $certCount++
    }
    if ($certCount -lt 1 -or $pos -ne $sInfo.Length) {
        return 'the Security Directory holds no valid WIN_CERTIFICATE entry'
    }

    # Compare every byte of [0 .. unsigned.Length) except CheckSum (4 bytes) and DataDirectory[4] (8 bytes).
    $uNorm = New-Object byte[] $uBytes.Length
    $sNorm = New-Object byte[] $uBytes.Length
    [Array]::Copy($uBytes, 0, $uNorm, 0, $uBytes.Length)
    [Array]::Copy($sBytes, 0, $sNorm, 0, $uBytes.Length)
    for ($k = 0; $k -lt 4; $k++) {
        $uNorm[$uInfo.ChecksumOff + $k] = 0
        $sNorm[$uInfo.ChecksumOff + $k] = 0
    }
    for ($k = 0; $k -lt 8; $k++) {
        $uNorm[$uInfo.SecDirOff + $k] = 0
        $sNorm[$uInfo.SecDirOff + $k] = 0
    }
    if (-not [System.Linq.Enumerable]::SequenceEqual([byte[]]$uNorm, [byte[]]$sNorm)) {
        return 'the signed PE differs from the unsigned PE beyond CheckSum and the Security Directory'
    }
    return $null
}

# Locates x64 signtool.exe from the Windows 10/11 SDK (>= 10.0.22621.0 as Artifact Signing requires).
function Find-SignTool {
    param([string]$ExplicitPath)
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "SignTool not found at specified path: $ExplicitPath"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }
    $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    if (-not (Test-Path -LiteralPath $kitsRoot -PathType Container)) {
        throw "Windows SDK bin folder not found ($kitsRoot); set WREN_WIN_SIGN_TOOL"
    }
    $candidates = @(Get-ChildItem -LiteralPath $kitsRoot -Directory | Where-Object {
        $_.Name -cmatch '^10\.0\.([0-9]+)\.0\z' -and [int]$Matches[1] -ge 22621
    } | Sort-Object { [version]$_.Name } -Descending)
    foreach ($dir in $candidates) {
        $exe = Join-Path $dir.FullName 'x64\signtool.exe'
        if (Test-Path -LiteralPath $exe -PathType Leaf) {
            return $exe
        }
    }
    throw 'x64 signtool.exe (Windows SDK 10.0.22621.0 or newer) not found; install Windows SDK or set WREN_WIN_SIGN_TOOL'
}

function Find-ArtifactSigningDlib {
    param([string]$ExplicitPath)
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "Artifact Signing dlib not found at specified path: $ExplicitPath"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }
    $defaultPath = Join-Path $env:LOCALAPPDATA 'Microsoft\MicrosoftArtifactSigningClientTools\Azure.CodeSigning.Dlib.dll'
    if (Test-Path -LiteralPath $defaultPath -PathType Leaf) {
        return $defaultPath
    }
    throw "Azure.CodeSigning.Dlib.dll not found ($defaultPath); install Microsoft.Azure.ArtifactSigningClientTools or set WREN_WIN_SIGN_DLIB"
}

function Format-SanitizedText {
    param(
        [Parameter(Mandatory = $true)][AllowEmptyString()][string]$Text,
        [string[]]$RedactPaths
    )
    $out = $Text
    foreach ($pair in $RedactPaths) {
        $sep = $pair.IndexOf('=')
        if ($sep -lt 1) { continue }
        $token = $pair.Substring(0, $sep)
        $path = $pair.Substring($sep + 1)
        if (-not [string]::IsNullOrWhiteSpace($path)) {
            $out = $out.Replace($path, $token)
            $out = $out.Replace($path.Replace('\', '/'), $token)
        }
    }
    return $out
}

$script:MsiNativeLoaded = $false

function Initialize-MsiNative {
    if ($script:MsiNativeLoaded) { return }
    if (-not ([System.Management.Automation.PSTypeName]'WrenMsiReader').Type) {
        Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

public static class WrenMsiReader {
    [DllImport("msi.dll", CharSet = CharSet.Unicode)]
    private static extern uint MsiOpenDatabaseW(string szDatabasePath, IntPtr szPersist, out IntPtr phDatabase);

    [DllImport("msi.dll", CharSet = CharSet.Unicode)]
    private static extern uint MsiDatabaseOpenViewW(IntPtr hDatabase, string szQuery, out IntPtr phView);

    [DllImport("msi.dll")]
    private static extern uint MsiViewExecute(IntPtr hView, IntPtr hRecord);

    [DllImport("msi.dll")]
    private static extern uint MsiViewFetch(IntPtr hView, out IntPtr phRecord);

    [DllImport("msi.dll", CharSet = CharSet.Unicode)]
    private static extern uint MsiRecordGetStringW(IntPtr hRecord, uint iField, StringBuilder szValueBuf, ref uint pcchValueBuf);

    [DllImport("msi.dll")]
    private static extern uint MsiRecordReadStream(IntPtr hRecord, uint iField, byte[] szDataBuf, ref uint pcbDataBuf);

    [DllImport("msi.dll")]
    private static extern uint MsiCloseHandle(IntPtr hAny);

    private static string GetString(IntPtr hRec, uint field) {
        uint cch = 256;
        var sb = new StringBuilder((int)cch);
        uint rc = MsiRecordGetStringW(hRec, field, sb, ref cch);
        if (rc == 234) { // ERROR_MORE_DATA
            cch += 1;
            sb = new StringBuilder((int)cch);
            rc = MsiRecordGetStringW(hRec, field, sb, ref cch);
        }
        if (rc != 0) throw new InvalidOperationException("MsiRecordGetStringW failed with " + rc);
        return sb.ToString();
    }

    public static Dictionary<string, string> ReadProperties(string msiPath) {
        IntPtr hDb = IntPtr.Zero;
        IntPtr hView = IntPtr.Zero;
        uint rc = MsiOpenDatabaseW(msiPath, IntPtr.Zero, out hDb);
        if (rc != 0) throw new InvalidOperationException("MsiOpenDatabaseW failed with " + rc);
        try {
            rc = MsiDatabaseOpenViewW(hDb, "SELECT `Property`, `Value` FROM `Property`", out hView);
            if (rc != 0) throw new InvalidOperationException("MsiDatabaseOpenViewW failed with " + rc);
            rc = MsiViewExecute(hView, IntPtr.Zero);
            if (rc != 0) throw new InvalidOperationException("MsiViewExecute failed with " + rc);
            var props = new Dictionary<string, string>(StringComparer.Ordinal);
            while (true) {
                IntPtr hRec = IntPtr.Zero;
                rc = MsiViewFetch(hView, out hRec);
                if (rc == 259) break; // ERROR_NO_MORE_ITEMS
                if (rc != 0) throw new InvalidOperationException("MsiViewFetch failed with " + rc);
                try {
                    props[GetString(hRec, 1)] = GetString(hRec, 2);
                } finally {
                    MsiCloseHandle(hRec);
                }
            }
            return props;
        } finally {
            if (hView != IntPtr.Zero) MsiCloseHandle(hView);
            if (hDb != IntPtr.Zero) MsiCloseHandle(hDb);
        }
    }

    public static void ExtractStream(string msiPath, string query, string outFile) {
        IntPtr hDb = IntPtr.Zero;
        IntPtr hView = IntPtr.Zero;
        IntPtr hRec = IntPtr.Zero;
        uint rc = MsiOpenDatabaseW(msiPath, IntPtr.Zero, out hDb);
        if (rc != 0) throw new InvalidOperationException("MsiOpenDatabaseW failed with " + rc);
        try {
            rc = MsiDatabaseOpenViewW(hDb, query, out hView);
            if (rc != 0) throw new InvalidOperationException("MsiDatabaseOpenViewW failed with " + rc);
            rc = MsiViewExecute(hView, IntPtr.Zero);
            if (rc != 0) throw new InvalidOperationException("MsiViewExecute failed with " + rc);
            rc = MsiViewFetch(hView, out hRec);
            if (rc != 0) throw new InvalidOperationException("MSI stream query returned no row (rc=" + rc + "): " + query);
            byte[] buf = new byte[65536];
            using (var fs = File.Create(outFile)) {
                while (true) {
                    uint cb = (uint)buf.Length;
                    rc = MsiRecordReadStream(hRec, 1, buf, ref cb);
                    if (rc != 0) throw new InvalidOperationException("MsiRecordReadStream failed with " + rc);
                    if (cb == 0) break;
                    fs.Write(buf, 0, (int)cb);
                }
            }
        } finally {
            if (hRec != IntPtr.Zero) MsiCloseHandle(hRec);
            if (hView != IntPtr.Zero) MsiCloseHandle(hView);
            if (hDb != IntPtr.Zero) MsiCloseHandle(hDb);
        }
    }
}
'@
    }
    $script:MsiNativeLoaded = $true
}

# Reads MSI Property values and extracts the embedded WrenMsiCa binary and wren.cab stream using
# msi.dll directly (read-only, raw binary byte stream, no encoding conversion).
function Export-MsiEmbeddedPayload {
    param(
        [Parameter(Mandatory = $true)][string]$MsiPath,
        [Parameter(Mandatory = $true)][string]$DestDir
    )
    Initialize-MsiNative
    New-Item -ItemType Directory -Path $DestDir -Force | Out-Null
    $rawProps = [WrenMsiReader]::ReadProperties($MsiPath)
    $props = @{}
    foreach ($k in $rawProps.Keys) { $props[$k] = $rawProps[$k] }

    $caOut = Join-Path $DestDir 'wren_msi_ca.dll'
    [WrenMsiReader]::ExtractStream($MsiPath, "SELECT ``Data`` FROM ``Binary`` WHERE ``Name``='WrenMsiCa'", $caOut)

    $cabOut = Join-Path $DestDir 'wren.cab'
    [WrenMsiReader]::ExtractStream($MsiPath, "SELECT ``Data`` FROM ``_Streams`` WHERE ``Name``='wren.cab'", $cabOut)

    $cabDir = Join-Path $DestDir 'cab'
    New-Item -ItemType Directory -Path $cabDir -Force | Out-Null
    $expandExe = Join-Path $env:SystemRoot 'System32\expand.exe'
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $expOut = & $expandExe $cabOut -F:* $cabDir 2>&1
        $expRc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    if ($expRc -ne 0) {
        throw "expand.exe failed on wren.cab (exit $expRc): $($expOut -join '; ')"
    }
    $wrenExe = Join-Path $cabDir 'WrenExe'
    if (-not (Test-Path -LiteralPath $wrenExe -PathType Leaf)) {
        throw 'wren.cab did not contain WrenExe'
    }
    return @{
        Properties = $props
        Program    = $wrenExe
        CustomAct  = $caOut
    }
}

# Verifies Authenticode signature on a file (PE or MSI) via signtool verify /pa /v AND
# Get-AuthenticodeSignature (when available). Checks Valid status, SHA256 file hash, RFC3161
# timestamp presence, and publisher match.
function Invoke-VerifySignedFile {
    param(
        [Parameter(Mandatory = $true)][string]$SignTool,
        [Parameter(Mandatory = $true)][string]$FilePath,
        [AllowEmptyString()][string]$ExpectedPublisher
    )
    $leaf = Split-Path -Leaf $FilePath
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $stOut = & $SignTool verify /pa /v $FilePath 2>&1
        $stRc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    $stText = ($stOut | Out-String).Trim()
    if ($stRc -ne 0) {
        throw "signtool verify /pa failed on $leaf (exit $stRc): $stText"
    }
    if ($stText -cnotmatch 'Hash of file \(sha256\):') {
        throw "signtool output for $leaf does not show a SHA-256 digest"
    }
    if ($stText -cnotmatch 'The signature is timestamped:' -or $stText -cnotmatch 'Timestamp Verified by:') {
        throw "signtool output for $leaf does not confirm a verified timestamp"
    }
    if ($stText -cnotmatch 'Number of files successfully Verified:\s*1' -or $stText -cnotmatch 'Number of errors:\s*0') {
        throw "signtool output for $leaf did not confirm 1 verified file and 0 errors"
    }

    $subject = ''
    $thumbprint = ''
    $timestamper = ''
    $notAfter = ''

    $hasAuthCmd = $false
    try {
        if ($null -ne (Get-Command -Name 'Get-AuthenticodeSignature' -ErrorAction Stop)) {
            $hasAuthCmd = $true
        }
    } catch {
        $hasAuthCmd = $false
    }
    if ($hasAuthCmd) {
        $sig = $null
        try {
            $sig = Get-AuthenticodeSignature -LiteralPath $FilePath
        } catch [System.Management.Automation.CommandNotFoundException] {
            $sig = $null
        }
        if ($null -ne $sig) {
            if ($sig.Status -ne 'Valid') {
                throw "Get-AuthenticodeSignature failed on ${leaf}: $($sig.Status) ($($sig.StatusMessage))"
            }
            if ($null -eq $sig.SignerCertificate) {
                throw "no SignerCertificate on $leaf"
            }
            if ($null -eq $sig.TimeStamperCertificate) {
                throw "no timestamp certificate on $leaf (signatures must be timestamped)"
            }
            $subject = [string]$sig.SignerCertificate.Subject
            $thumbprint = [string]$sig.SignerCertificate.Thumbprint
            $timestamper = [string]$sig.TimeStamperCertificate.Subject
            $notAfter = $sig.SignerCertificate.NotAfter.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
            if (-not [string]::IsNullOrWhiteSpace($ExpectedPublisher)) {
                $simple = $sig.SignerCertificate.GetNameInfo([System.Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
                if (-not $subject.Equals($ExpectedPublisher, [System.StringComparison]::Ordinal) -and
                    -not $simple.Equals($ExpectedPublisher, [System.StringComparison]::Ordinal)) {
                    throw "certificate subject '$subject' does not match WREN_WIN_SIGN_PUBLISHER '$ExpectedPublisher'"
                }
            }
        }
    }

    # If Get-AuthenticodeSignature was unavailable, still check the publisher against the leaf
    # "Issued to:" line in signtool's Signing Certificate Chain block.
    if ([string]::IsNullOrWhiteSpace($subject)) {
        $chainBlock = ($stText -split 'The signature is timestamped:', 2)[0]
        $issuedMatches = [regex]::Matches($chainBlock, '(?m)^\s+Issued to:\s*(.+?)\s*$')
        if ($issuedMatches.Count -gt 0) {
            $subject = $issuedMatches[$issuedMatches.Count - 1].Groups[1].Value.Trim()
        }
        if (-not [string]::IsNullOrWhiteSpace($ExpectedPublisher) -and
            -not $subject.Equals($ExpectedPublisher, [System.StringComparison]::Ordinal)) {
            throw "signing chain leaf '$subject' does not match WREN_WIN_SIGN_PUBLISHER '$ExpectedPublisher'"
        }
        $tsBlock = ($stText -split 'Timestamp Verified by:', 2)
        if ($tsBlock.Count -gt 1) {
            $tsMatches = [regex]::Matches($tsBlock[1], '(?m)^\s+Issued to:\s*(.+?)\s*$')
            if ($tsMatches.Count -gt 0) {
                $timestamper = $tsMatches[$tsMatches.Count - 1].Groups[1].Value.Trim()
            }
        }
    }

    return @{
        SignToolOutput = $stText
        Subject        = $subject
        Thumbprint     = $thumbprint
        Timestamper    = $timestamper
        NotAfterUtc    = $notAfter
    }
}
