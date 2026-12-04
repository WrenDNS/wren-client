# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Tests of the Windows Artifact Signing scripts (packaging/windows/sign.ps1 and lib-sign.ps1;
  design sections 8.2, 8.3, 8.6 and 12 step 11). Uses no Azure credential and makes no network call.

.DESCRIPTION
  Runs:
    W01  PowerShell AST syntax checks across packaging/windows/*.ps1 and test/*.ps1.
    W02  Static security checks on sign.ps1 and lib-sign.ps1 (single signtool sign helper,
         required SHA256/timestamp/dlib/dmdf flags, no AccessToken, no hardcoded account/profile/
         endpoint/company strings, no local PFX flags, no web download commands).
    W03  Metadata generation tests (New-ArtifactSigningMetadata): exact JSON shape, no AccessToken,
         and ExcludeCredentials excludes every DefaultAzureCredential provider except the chosen one.
    W04  ACL safety check tests (Test-FileAclSafe): locked-down folder passes; Users-writable fails.
    W05  Adversarial PE32+ signature-only tests (Test-PeSignatureOnly): valid x64 & arm64 binaries
         (0..7 alignment bytes, aligned & unaligned WIN_CERTIFICATE) pass; tampered code, tampered
         headers, tampered import directory, non-zero alignment padding, >=8 zero padding, trailing
         bytes after signature, overlapping Security Directory, wrong WIN_CERTIFICATE type/revision,
         non-zero padding inside WIN_CERTIFICATE, already-signed input, unsigned-as-signed, and
         32-bit PE32 are all refused.
    W06  Argument and environment refusal tests against the real sign.ps1 (exit 64, creates nothing).
    W07  End-to-end stubbed sign.ps1 tests (when -ProgramsDir and -WixBin are provided, using real
         wren.exe, wren_msi_ca.dll and WiX 3.14): -PlanOnly dry run (0 signtool calls), full 3-call
         sign run (exact call order & flags, real MSI assembly + msi.dll extraction + expand.exe +
         PE signature-only proof + sanitized sign-record.txt), verify mode (pass + wrong-version
         refusal), and tamper refusal when stub signtool flips 1 byte in wren.exe or wren_msi_ca.dll.

  Exit codes: 0 all checks passed, 1 one or more checks failed.
#>
[CmdletBinding()]
param(
    [string]$ProgramsDir = '',
    [string]$WixBin = '',
    [string]$Version = '0.1.0.1'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$WinDir = Split-Path -Parent $PSScriptRoot
$RootDir = [System.IO.Path]::GetFullPath((Join-Path $WinDir '..\..'))
$SignPs1 = Join-Path $WinDir 'sign.ps1'
$LibSignPs1 = Join-Path $WinDir 'lib-sign.ps1'

. $LibSignPs1

$script:Total = 0
$script:Failed = 0
$script:Skipped = 0
$script:FailList = New-Object System.Collections.Generic.List[string]

function Pass {
    param([string]$Group, [string]$Detail)
    $script:Total++
    Write-Output "PASS ${Group}: $Detail"
}

function Fail {
    param([string]$Group, [string]$Detail)
    $script:Total++
    $script:Failed++
    $msg = "FAIL ${Group}: $Detail"
    $script:FailList.Add($msg)
    Write-Output $msg
}

function Skip {
    param([string]$Group, [string]$Detail)
    $script:Skipped++
    Write-Output "SKIP ${Group}: $Detail"
}

# Builds a minimal, structurally valid PE32+ (x64 or arm64) binary for Test-PeSignatureOnly tests.
function New-SyntheticPe {
    param(
        [uint16]$Machine = 0x8664,
        [uint16]$Magic = 0x020B,
        [int]$ExtraTail = 0,
        [int]$SectionRawSize = 512,
        [int]$PadBeforeSig = 0,
        [byte[]]$CertPayload = $null,
        [uint16]$CertRev = 0x0200,
        [uint16]$CertType = 0x0002,
        [int]$CertDwLenOverride = -1,
        [int]$SecOffOverride = -1,
        [int]$SecSizeOverride = -1,
        [byte[]]$TrailingAfterSig = $null,
        [uint32]$CheckSum = 0
    )
    $peOff = 0x80
    $optSize = 240
    $secTableOff = $peOff + 24 + $optSize # 0x188
    $headersEnd = 0x200
    $rawPtr = $headersEnd
    $baseLen = $rawPtr + $SectionRawSize + $ExtraTail

    $secFileOff = 0
    $secSize = 0
    $totalLen = $baseLen
    $certEntry = $null
    if ($null -ne $CertPayload) {
        $dwLen = if ($CertDwLenOverride -ge 0) { $CertDwLenOverride } else { 8 + $CertPayload.Length }
        $certEntry = New-Object byte[] (8 + $CertPayload.Length)
        [Array]::Copy([BitConverter]::GetBytes([uint32]$dwLen), 0, $certEntry, 0, 4)
        [Array]::Copy([BitConverter]::GetBytes([uint16]$CertRev), 0, $certEntry, 4, 2)
        [Array]::Copy([BitConverter]::GetBytes([uint16]$CertType), 0, $certEntry, 6, 2)
        [Array]::Copy($CertPayload, 0, $certEntry, 8, $CertPayload.Length)
        $secFileOff = if ($SecOffOverride -ge 0) { $SecOffOverride } else { $baseLen + $PadBeforeSig }
        $secSize = if ($SecSizeOverride -ge 0) { $SecSizeOverride } else { $certEntry.Length }
        $totalLen = [Math]::Max($baseLen, $secFileOff + $certEntry.Length)
    }
    $extraEnd = if ($null -ne $TrailingAfterSig) { $TrailingAfterSig.Length } else { 0 }
    $buf = New-Object byte[] ($totalLen + $extraEnd)

    # DOS header
    $buf[0] = 0x4D; $buf[1] = 0x5A
    [Array]::Copy([BitConverter]::GetBytes([int]$peOff), 0, $buf, 0x3C, 4)
    # PE signature + COFF header
    [Array]::Copy([BitConverter]::GetBytes([uint32]0x00004550), 0, $buf, $peOff, 4)
    [Array]::Copy([BitConverter]::GetBytes([uint16]$Machine), 0, $buf, $peOff + 4, 2)
    [Array]::Copy([BitConverter]::GetBytes([uint16]1), 0, $buf, $peOff + 6, 2) # 1 section
    [Array]::Copy([BitConverter]::GetBytes([uint16]$optSize), 0, $buf, $peOff + 20, 2)
    # Optional header (PE32+)
    $opt = $peOff + 24
    [Array]::Copy([BitConverter]::GetBytes([uint16]$Magic), 0, $buf, $opt, 2)
    [Array]::Copy([BitConverter]::GetBytes([uint32]$headersEnd), 0, $buf, $opt + 60, 4) # SizeOfHeaders
    [Array]::Copy([BitConverter]::GetBytes([uint32]$CheckSum), 0, $buf, $opt + 64, 4)
    [Array]::Copy([BitConverter]::GetBytes([uint32]16), 0, $buf, $opt + 108, 4) # NumberOfRvaAndSizes
    if ($secFileOff -gt 0 -or $secSize -gt 0) {
        [Array]::Copy([BitConverter]::GetBytes([uint32]$secFileOff), 0, $buf, $opt + 144, 4)
        [Array]::Copy([BitConverter]::GetBytes([uint32]$secSize), 0, $buf, $opt + 148, 4)
    }
    # Section header 0 (.text)
    $secName = [System.Text.Encoding]::ASCII.GetBytes(".text`0`0`0")
    [Array]::Copy($secName, 0, $buf, $secTableOff, 8)
    [Array]::Copy([BitConverter]::GetBytes([uint32]$SectionRawSize), 0, $buf, $secTableOff + 8, 4)
    [Array]::Copy([BitConverter]::GetBytes([uint32]0x1000), 0, $buf, $secTableOff + 12, 4)
    [Array]::Copy([BitConverter]::GetBytes([uint32]$SectionRawSize), 0, $buf, $secTableOff + 16, 4)
    [Array]::Copy([BitConverter]::GetBytes([uint32]$rawPtr), 0, $buf, $secTableOff + 20, 4)
    # Code payload inside .text
    for ($i = 0; $i -lt $SectionRawSize; $i++) { $buf[$rawPtr + $i] = [byte](($i * 31 + 7) -band 0xFF) }
    if ($null -ne $certEntry) {
        [Array]::Copy($certEntry, 0, $buf, $secFileOff, $certEntry.Length)
    }
    if ($null -ne $TrailingAfterSig) {
        [Array]::Copy($TrailingAfterSig, 0, $buf, $totalLen, $TrailingAfterSig.Length)
    }
    return $buf
}

# Detects which PowerShell host we are running in so child invocations match.
$PsExe = if ($PSVersionTable.PSEdition -eq 'Core') { 'pwsh' } else { 'powershell.exe' }

function Invoke-SignScript {
    param(
        [string]$ScriptPath,
        [string[]]$ArgList,
        [hashtable]$EnvOverrides = @{}
    )
    $saved = @{}
    foreach ($k in $EnvOverrides.Keys) {
        $saved[$k] = [System.Environment]::GetEnvironmentVariable($k, 'Process')
        if ($null -eq $EnvOverrides[$k]) {
            [System.Environment]::SetEnvironmentVariable($k, $null, 'Process')
        } else {
            [System.Environment]::SetEnvironmentVariable($k, [string]$EnvOverrides[$k], 'Process')
        }
    }
    try {
        $allArgs = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $ScriptPath) + $ArgList
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            $out = & $PsExe @allArgs 2>&1
            $rc = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevEap
        }
        return @{ ExitCode = $rc; Output = ($out | Out-String) }
    }
    finally {
        foreach ($k in $saved.Keys) {
            [System.Environment]::SetEnvironmentVariable($k, $saved[$k], 'Process')
        }
    }
}

$Work = Join-Path ([System.IO.Path]::GetTempPath()) ('wren-win-sign-tests-' + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Work | Out-Null

try {
    # --- W01: PowerShell AST syntax checks ---
    $psFiles = @(Get-ChildItem -LiteralPath $WinDir -Recurse -Filter '*.ps1' | Select-Object -ExpandProperty FullName)
    foreach ($f in $psFiles) {
        $tokens = $null
        $errors = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile($f, [ref]$tokens, [ref]$errors)
        $rel = $f.Substring($RootDir.Length + 1)
        if ($errors.Count -eq 0) {
            Pass 'W01' "AST syntax ok: $rel"
        } else {
            Fail 'W01' "AST syntax errors in ${rel}: $(($errors | ForEach-Object { $_.Message }) -join '; ')"
        }
    }

    # --- W02: Static security checks on sign.ps1 and lib-sign.ps1 (strip comments via AST) ---
    function Get-NonCommentSource {
        param([string]$FilePath)
        $raw = [System.IO.File]::ReadAllText($FilePath)
        $toks = $null; $errs = $null
        [void][System.Management.Automation.Language.Parser]::ParseInput($raw, [ref]$toks, [ref]$errs)
        $sb = New-Object System.Text.StringBuilder
        $cursor = 0
        foreach ($t in $toks) {
            if ($t.Kind -eq [System.Management.Automation.Language.TokenKind]::Comment) {
                $s = $t.Extent.StartOffset
                $e = $t.Extent.EndOffset
                if ($s -gt $cursor) { [void]$sb.Append($raw.Substring($cursor, $s - $cursor)) }
                $cursor = $e
            }
        }
        if ($cursor -lt $raw.Length) { [void]$sb.Append($raw.Substring($cursor)) }
        return $sb.ToString()
    }
    $signCode = Get-NonCommentSource -FilePath $SignPs1
    $libCode = Get-NonCommentSource -FilePath $LibSignPs1
    $bothCode = $signCode + "`n" + $libCode

    $signHelperMatches = [regex]::Matches($signCode, 'function\s+Invoke-SignToolSign\b')
    if ($signHelperMatches.Count -eq 1) {
        Pass 'W02' 'exactly one Invoke-SignToolSign helper in sign.ps1'
    } else {
        Fail 'W02' "expected 1 Invoke-SignToolSign helper, found $($signHelperMatches.Count)"
    }
    if ($signCode -match '''sign'',\s*''/v'',\s*''/fd'',\s*''SHA256''' -and
        $signCode -match '''/tr'',\s*\$timestampUrl,\s*''/td'',\s*''SHA256''' -and
        $signCode -match '''/dlib'',\s*\$dlib' -and
        $signCode -match '''/dmdf'',\s*\$MetadataPath') {
        Pass 'W02' 'Invoke-SignToolSign enforces /fd SHA256, /tr, /td SHA256, /dlib, /dmdf'
    } else {
        Fail 'W02' 'Invoke-SignToolSign is missing required Artifact Signing or timestamp flags'
    }
    foreach ($forbid in @(
            @{ Name = 'AccessToken in code'; Pattern = '\bAccessToken\b' },
            @{ Name = 'local PFX flag /f or /p'; Pattern = "['""]/(?:f|p|sha1)['""]" },
            @{ Name = 'web download cmdlet'; Pattern = '\b(Invoke-WebRequest|Invoke-RestMethod|curl|wget)\b' },
            @{ Name = 'hardcoded Artifact Signing endpoint URL'; Pattern = 'https://[a-z0-9-]+\.codesigning\.azure\.net' },
            @{ Name = 'cargo or rustc call'; Pattern = '\b(cargo|rustc)\b' })) {
        if ($bothCode -match $forbid.Pattern) {
            Fail 'W02' "forbidden $($forbid.Name) found in signing scripts"
        } else {
            Pass 'W02' "no $($forbid.Name)"
        }
    }

    # --- W03: Artifact Signing metadata generation ---
    foreach ($cred in @('EnvironmentCredential', 'WorkloadIdentityCredential', 'ManagedIdentityCredential', 'AzureCliCredential')) {
        $json = New-ArtifactSigningMetadata -Endpoint 'https://cus.codesigning.azure.net/' `
            -Account 'example-sign' -Profile 'example-pub' -Credential $cred
        $parsed = $json | ConvertFrom-Json
        $keys = @($parsed.PSObject.Properties | ForEach-Object { $_.Name } | Sort-Object) -join ','
        if ($keys -ceq 'CertificateProfileName,CodeSigningAccountName,Endpoint,ExcludeCredentials' -and
            $parsed.Endpoint -ceq 'https://cus.codesigning.azure.net' -and
            $parsed.ExcludeCredentials.Count -eq 9 -and
            ($parsed.ExcludeCredentials -cnotcontains $cred)) {
            Pass 'W03' "metadata for $cred excludes the other 9 providers and omits AccessToken"
        } else {
            Fail 'W03' "metadata for $cred unexpected: keys=$keys excludeCount=$($parsed.ExcludeCredentials.Count)"
        }
    }

    # --- W04: ACL safety checks (Test-FileAclSafe) ---
    function Set-PathAclCompat {
        param([string]$Path, $Acl)
        $item = Get-Item -LiteralPath $Path -Force
        if ($PSVersionTable.PSEdition -eq 'Core') {
            if ($item -is [System.IO.DirectoryInfo]) {
                [System.IO.FileSystemAclExtensions]::SetAccessControl($item, $Acl)
            } else {
                [System.IO.FileSystemAclExtensions]::SetAccessControl([System.IO.FileInfo]$item, $Acl)
            }
        } else {
            if ($item -is [System.IO.DirectoryInfo]) {
                [System.IO.Directory]::SetAccessControl($Path, $Acl)
            } else {
                [System.IO.File]::SetAccessControl($Path, $Acl)
            }
        }
    }

    $aclGoodDir = Join-Path $Work 'acl-good'
    New-Item -ItemType Directory -Path $aclGoodDir | Out-Null
    $aclGoodFile = Join-Path $aclGoodDir 'script.ps1'
    Write-Utf8NoBom -Path $aclGoodFile -Content "# test`n"
    $goodAcl = Get-PathAcl -Path $aclGoodFile
    $goodAcl.SetAccessRuleProtection($true, $false)
    $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User
    $goodAcl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($me, 'FullControl', 'Allow')))
    $goodAcl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule((New-Object System.Security.Principal.SecurityIdentifier('S-1-5-18')), 'FullControl', 'Allow')))
    $goodAcl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule((New-Object System.Security.Principal.SecurityIdentifier('S-1-5-32-544')), 'FullControl', 'Allow')))
    Set-PathAclCompat -Path $aclGoodFile -Acl $goodAcl
    $errGood = Test-FileAclSafe -Path $aclGoodFile
    if ($null -eq $errGood) {
        Pass 'W04' 'locked-down file (current user + SYSTEM + Administrators) passes Test-FileAclSafe'
    } else {
        Fail 'W04' "locked-down file failed Test-FileAclSafe: $errGood"
    }

    $aclBadFile = Join-Path $aclGoodDir 'bad.ps1'
    Write-Utf8NoBom -Path $aclBadFile -Content "# test`n"
    $badAcl = Get-PathAcl -Path $aclBadFile
    $badAcl.SetAccessRuleProtection($true, $false)
    $badAcl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($me, 'FullControl', 'Allow')))
    $badAcl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule((New-Object System.Security.Principal.SecurityIdentifier('S-1-5-32-545')), 'Modify', 'Allow')))
    Set-PathAclCompat -Path $aclBadFile -Acl $badAcl
    $errBad = Test-FileAclSafe -Path $aclBadFile
    if ($null -ne $errBad -and $errBad -match 'S-1-5-32-545') {
        Pass 'W04' 'Users-writable file is refused by Test-FileAclSafe'
    } else {
        Fail 'W04' "Users-writable file was not refused: '$errBad'"
    }

    # --- W05: Adversarial PE32+ signature-only verification ---
    $peDir = Join-Path $Work 'pe'
    New-Item -ItemType Directory -Path $peDir | Out-Null
    $certBytesAligned = New-Object byte[] 64
    for ($i = 0; $i -lt 64; $i++) { $certBytesAligned[$i] = [byte](0xA0 + ($i % 16)) }
    $certBytesUnaligned = New-Object byte[] 61
    for ($i = 0; $i -lt 61; $i++) { $certBytesUnaligned[$i] = [byte](0xB0 + ($i % 16)) }

    function Check-PeCase {
        param([string]$Name, [byte[]]$SignedBytes, [byte[]]$UnsignedBytes, [bool]$WantPass)
        $sp = Join-Path $peDir 's.exe'
        $up = Join-Path $peDir 'u.exe'
        [System.IO.File]::WriteAllBytes($sp, $SignedBytes)
        [System.IO.File]::WriteAllBytes($up, $UnsignedBytes)
        $res = Test-PeSignatureOnly -SignedPath $sp -UnsignedPath $up
        $passed = ($null -eq $res)
        if ($passed -eq $WantPass) {
            $note = if ($passed) { 'accepted' } else { $res }
            Pass 'W05' "${Name}: $note"
        } else {
            Fail 'W05' "${Name}: wantPass=$WantPass, gotPass=$passed (err='$res')"
        }
    }

    # Valid cases
    $uX64 = New-SyntheticPe -Machine 0x8664 -ExtraTail 0
    $sX64 = New-SyntheticPe -Machine 0x8664 -ExtraTail 0 -CertPayload $certBytesAligned -CheckSum 0x12345678
    Check-PeCase 'x64 valid aligned' $sX64 $uX64 $true

    $uX64Odd = New-SyntheticPe -Machine 0x8664 -ExtraTail 3
    $sX64Odd = New-SyntheticPe -Machine 0x8664 -ExtraTail 3 -PadBeforeSig 5 -CertPayload $certBytesAligned -CheckSum 0x12345678
    Check-PeCase 'x64 valid unaligned input with 5 zero pad bytes' $sX64Odd $uX64Odd $true

    $sX64UnalignCert = New-SyntheticPe -Machine 0x8664 -ExtraTail 0 -CertPayload $certBytesUnaligned -CheckSum 0x12345678
    Check-PeCase 'x64 valid unaligned final WIN_CERTIFICATE' $sX64UnalignCert $uX64 $true

    $uArm64 = New-SyntheticPe -Machine 0xAA64 -ExtraTail 0
    $sArm64 = New-SyntheticPe -Machine 0xAA64 -ExtraTail 0 -CertPayload $certBytesAligned -CheckSum 0x76543210
    Check-PeCase 'arm64 valid aligned' $sArm64 $uArm64 $true

    # Tamper / refusal cases
    $badText = [byte[]]$sX64.Clone(); $badText[0x210] = $badText[0x210] -bxor 0x01
    Check-PeCase 'tampered 1 byte in .text' $badText $uX64 $false

    $badHdr = [byte[]]$sX64.Clone(); $badHdr[0x80 + 24 + 16] = $badHdr[0x80 + 24 + 16] -bxor 0x01
    Check-PeCase 'tampered 1 byte in optional header outside CheckSum' $badHdr $uX64 $false

    $badImp = [byte[]]$sX64.Clone(); $badImp[0x80 + 24 + 112 + 8] = $badImp[0x80 + 24 + 112 + 8] -bxor 0x01
    Check-PeCase 'tampered 1 byte in Import DataDirectory' $badImp $uX64 $false

    $badPad = [byte[]]$sX64Odd.Clone(); $badPad[$uX64Odd.Length + 2] = 0xFF
    Check-PeCase 'non-zero byte (0xFF) in alignment padding before signature' $badPad $uX64Odd $false

    $bigPad = New-SyntheticPe -Machine 0x8664 -ExtraTail 0 -PadBeforeSig 8 -CertPayload $certBytesAligned
    Check-PeCase '8 bytes zero padding before signature (>= 8)' $bigPad $uX64 $false

    $trail = New-SyntheticPe -Machine 0x8664 -ExtraTail 0 -CertPayload $certBytesAligned -TrailingAfterSig ([byte[]]@(0x58))
    Check-PeCase 'trailing byte after Security Directory' $trail $uX64 $false

    $overlap = New-SyntheticPe -Machine 0x8664 -ExtraTail 0 -CertPayload $certBytesAligned -SecOffOverride ($uX64.Length - 8)
    Check-PeCase 'Security Directory overlaps unsigned PE' $overlap $uX64 $false

    $badType = New-SyntheticPe -Machine 0x8664 -ExtraTail 0 -CertPayload $certBytesAligned -CertType 0x0001
    Check-PeCase 'wrong WIN_CERTIFICATE wCertificateType (0x0001)' $badType $uX64 $false

    $badRev = New-SyntheticPe -Machine 0x8664 -ExtraTail 0 -CertPayload $certBytesAligned -CertRev 0x0100
    Check-PeCase 'wrong WIN_CERTIFICATE wRevision (0x0100)' $badRev $uX64 $false

    $badCertPad = New-SyntheticPe -Machine 0x8664 -ExtraTail 0 -CertPayload $certBytesAligned -CertDwLenOverride (8 + 60)
    Check-PeCase 'non-zero padding inside WIN_CERTIFICATE slot' $badCertPad $uX64 $false

    Check-PeCase 'unsigned PE passed as signed' $uX64 $uX64 $false
    Check-PeCase 'already-signed PE passed as unsigned' $sX64 $sX64 $false

    $pe32 = New-SyntheticPe -Machine 0x014C -Magic 0x010B
    Check-PeCase '32-bit PE32 rejected' $pe32 $pe32 $false

    # --- W06: Argument and environment refusal tests against real sign.ps1 (exit 64, creates nothing) ---
    $refDir = Join-Path $Work 'refusals'
    $refProg = Join-Path $refDir 'programs'
    $refWix = Join-Path $refDir 'wix'
    $refNever = Join-Path $refDir 'never-out'
    $refNonEmpty = Join-Path $refDir 'nonempty'
    New-Item -ItemType Directory -Path $refProg, $refWix, $refNonEmpty | Out-Null
    Write-Utf8NoBom -Path (Join-Path $refWix 'candle.exe') -Content ''
    Write-Utf8NoBom -Path (Join-Path $refWix 'light.exe') -Content ''
    Write-Utf8NoBom -Path (Join-Path $refNonEmpty 'existing.txt') -Content 'x'
    $refCiSums = Join-Path $refDir 'ci-SHA256SUMS.txt'
    Write-Utf8NoBom -Path $refCiSums -Content ''
    $refInSums = Join-Path $refProg 'SHA256SUMS'
    Write-Utf8NoBom -Path $refInSums -Content ''

    $baseEnv = @{
        WREN_WIN_SIGN_ENDPOINT      = 'https://cus.codesigning.azure.net'
        WREN_WIN_SIGN_ACCOUNT       = 'example-acct'
        WREN_WIN_SIGN_PROFILE       = 'example-profile'
        WREN_WIN_SIGN_PUBLISHER     = 'Example Publisher, LLC.'
        WREN_WIN_SIGN_CREDENTIAL    = 'EnvironmentCredential'
        WREN_WIN_SIGN_TIMESTAMP_URL = 'http://timestamp.acs.microsoft.com'
        WREN_WIN_SIGN_OUT           = $refNever
    }
    $baseArgs = @('-Mode', 'sign', '-Version', '0.1.0.1', '-Manufacturer', 'Wren',
        '-ProgramsDir', $refProg, '-CiSums', $refCiSums, '-WixBin', $refWix)

    function Check-Refusal {
        param([string]$Name, [string[]]$ScriptArgs, [hashtable]$EnvDelta, [string]$WantSub)
        $envMap = @{}
        foreach ($k in $baseEnv.Keys) { $envMap[$k] = $baseEnv[$k] }
        foreach ($k in $EnvDelta.Keys) { $envMap[$k] = $EnvDelta[$k] }
        $r = Invoke-SignScript -ScriptPath $SignPs1 -ArgList $ScriptArgs -EnvOverrides $envMap
        if ($r.ExitCode -eq 64 -and $r.Output -match [regex]::Escape($WantSub)) {
            Pass 'W06' "sign.ps1 refuses ($Name) with 64 and '$WantSub'"
        } else {
            Fail 'W06' "sign.ps1 ($Name): exit=$($r.ExitCode), want 64 and '$WantSub', out=$($r.Output.Trim())"
        }
    }

    Check-Refusal 'unknown mode' @('-Mode', 'bogus', '-Version', '0.1.0') @{} 'unknown mode'
    Check-Refusal 'bad version leading zero' @('-Mode', 'sign', '-Version', '01.0.0', '-Manufacturer', 'Wren') @{} 'bad version'
    Check-Refusal 'bad version > 255' @('-Mode', 'sign', '-Version', '256.0.0', '-Manufacturer', 'Wren') @{} 'bad version'
    Check-Refusal 'bad manufacturer angle bracket' @('-Mode', 'sign', '-Version', '0.1.0', '-Manufacturer', 'Bad<Name') @{} 'Manufacturer'
    if (-not (Test-ValidManufacturer -Manufacturer 'Bad"Name')) {
        Pass 'W06' 'Test-ValidManufacturer refuses embedded double quote'
    } else {
        Fail 'W06' 'Test-ValidManufacturer accepted embedded double quote'
    }
    Check-Refusal '-PlanOnly with verify' @('-Mode', 'verify', '-Version', '0.1.0', '-PlanOnly') @{} '-PlanOnly'
    Check-Refusal 'endpoint unset' $baseArgs @{ WREN_WIN_SIGN_ENDPOINT = $null } 'WREN_WIN_SIGN_ENDPOINT'
    Check-Refusal 'endpoint plain http' $baseArgs @{ WREN_WIN_SIGN_ENDPOINT = 'http://cus.codesigning.azure.net' } 'WREN_WIN_SIGN_ENDPOINT'
    Check-Refusal 'endpoint wrong host' $baseArgs @{ WREN_WIN_SIGN_ENDPOINT = 'https://evil.example.test' } 'WREN_WIN_SIGN_ENDPOINT'
    Check-Refusal 'endpoint with query' $baseArgs @{ WREN_WIN_SIGN_ENDPOINT = 'https://cus.codesigning.azure.net/?x=1' } 'WREN_WIN_SIGN_ENDPOINT'
    Check-Refusal 'account unset' $baseArgs @{ WREN_WIN_SIGN_ACCOUNT = $null } 'WREN_WIN_SIGN_ACCOUNT'
    Check-Refusal 'profile unset' $baseArgs @{ WREN_WIN_SIGN_PROFILE = $null } 'WREN_WIN_SIGN_PROFILE'
    Check-Refusal 'publisher unset' $baseArgs @{ WREN_WIN_SIGN_PUBLISHER = $null } 'WREN_WIN_SIGN_PUBLISHER'
    Check-Refusal 'disallowed credential' $baseArgs @{ WREN_WIN_SIGN_CREDENTIAL = 'InteractiveBrowserCredential' } 'WREN_WIN_SIGN_CREDENTIAL'
    Check-Refusal 'plain http custom timestamp' $baseArgs @{ WREN_WIN_SIGN_TIMESTAMP_URL = 'http://tsa.example.test' } 'WREN_WIN_SIGN_TIMESTAMP_URL'
    Check-Refusal '-CiSums inside -ProgramsDir' @('-Mode', 'sign', '-Version', '0.1.0.1', '-Manufacturer', 'Wren', '-ProgramsDir', $refProg, '-CiSums', $refInSums, '-WixBin', $refWix) @{} 'CI own list'
    Check-Refusal '-ProgramsDir inside checkout' @('-Mode', 'sign', '-Version', '0.1.0.1', '-Manufacturer', 'Wren', '-ProgramsDir', $WinDir, '-CiSums', $refCiSums, '-WixBin', $refWix) @{} 'under the checkout'
    Check-Refusal 'non-empty output folder' $baseArgs @{ WREN_WIN_SIGN_OUT = $refNonEmpty } 'not empty'
    Check-Refusal 'verify missing -Msi' @('-Mode', 'verify', '-Version', '0.1.0') @{} 'verify needs -Msi'

    if (Test-Path -LiteralPath $refNever) {
        Fail 'W06' 'a refusing sign.ps1 created its output folder'
    } else {
        Pass 'W06' 'no refusing sign.ps1 created the output folder'
    }

    # --- W07: End-to-end stubbed sign.ps1 & verify tests (when ProgramsDir & WixBin provided) ---
    if ([string]::IsNullOrWhiteSpace($ProgramsDir) -or [string]::IsNullOrWhiteSpace($WixBin)) {
        Skip 'W07' 'end-to-end MSI stub tests require -ProgramsDir and -WixBin (run in Windows MSI workflow)'
    } else {
        $e2e = Join-Path $Work 'e2e'
        $fakeRepo = Join-Path $e2e 'repo'
        $fakeWin = Join-Path $fakeRepo 'packaging\windows'
        $fakeWix = Join-Path $fakeWin 'wix'
        $stubIn = Join-Path $e2e 'in-programs'
        New-Item -ItemType Directory -Path $fakeWix, $stubIn | Out-Null

        # Copy signing scripts into a locked-down temp repo so ACL checks pass on any drive, and
        # copy the real build outputs into stubIn outside fakeRepo.
        Copy-Item -LiteralPath (Join-Path $RootDir 'LICENSE') -Destination (Join-Path $fakeRepo 'LICENSE')
        foreach ($f in @('sign.ps1', 'lib-sign.ps1', 'build.ps1', 'check-imports.ps1')) {
            Copy-Item -LiteralPath (Join-Path $WinDir $f) -Destination (Join-Path $fakeWin $f)
        }
        Copy-Item -LiteralPath (Join-Path $WinDir 'wix\Product.wxs') -Destination (Join-Path $fakeWix 'Product.wxs')

        # Lock ACLs on the temporary signing checkout (current user + SYSTEM + Administrators only).
        $meSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User
        $sysSid = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-18')
        $admSid = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-32-544')
        foreach ($p in @(
                $fakeRepo, $fakeWin, $fakeWix,
                (Join-Path $fakeRepo 'LICENSE'),
                (Join-Path $fakeWin 'sign.ps1'),
                (Join-Path $fakeWin 'lib-sign.ps1'),
                (Join-Path $fakeWin 'build.ps1'),
                (Join-Path $fakeWin 'check-imports.ps1'),
                (Join-Path $fakeWix 'Product.wxs'))) {
            $acl = Get-PathAcl -Path $p
            $acl.SetAccessRuleProtection($true, $false)
            foreach ($sid in @($meSid, $sysSid, $admSid)) {
                $acl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($sid, 'FullControl', 'Allow')))
            }
            Set-PathAclCompat -Path $p -Acl $acl
        }

        # Patch only the temp copy's lib-sign.ps1 so Get-AuthenticodeSignature is skipped in stub mode
        # (signtool verify /pa /v output parsing and Test-PeSignatureOnly still run in full!).
        $tempLib = Join-Path $fakeWin 'lib-sign.ps1'
        $libTxt = [System.IO.File]::ReadAllText($tempLib)
        $libTxt = $libTxt.Replace("Get-Command -Name 'Get-AuthenticodeSignature'", "Get-Command -Name 'WrenStubDisabledAuthCmd'")
        Write-Utf8NoBom -Path $tempLib -Content $libTxt
        # Re-apply locked ACL on tempLib after rewrite.
        $tAcl = Get-PathAcl -Path $tempLib
        $tAcl.SetAccessRuleProtection($true, $false)
        foreach ($sid in @($meSid, $sysSid, $admSid)) {
            $tAcl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($sid, 'FullControl', 'Allow')))
        }
        Set-PathAclCompat -Path $tempLib -Acl $tAcl

        Copy-Item -LiteralPath (Join-Path $ProgramsDir 'wren.exe') -Destination (Join-Path $stubIn 'wren.exe')
        Copy-Item -LiteralPath (Join-Path $ProgramsDir 'wren_msi_ca.dll') -Destination (Join-Path $stubIn 'wren_msi_ca.dll')
        $wHash = Get-FileSha256Lower -Path (Join-Path $stubIn 'wren.exe')
        $cHash = Get-FileSha256Lower -Path (Join-Path $stubIn 'wren_msi_ca.dll')
        $sumsTxt = "$wHash  wren.exe`n$cHash  wren_msi_ca.dll`n"
        Write-Utf8NoBom -Path (Join-Path $stubIn 'SHA256SUMS') -Content $sumsTxt
        $ciFile = Join-Path $e2e 'ci-programs-SHA256SUMS.txt'
        Write-Utf8NoBom -Path $ciFile -Content $sumsTxt

        $fakeDlib = Join-Path $e2e 'Azure.CodeSigning.Dlib.dll'
        Write-Utf8NoBom -Path $fakeDlib -Content 'stub-dlib'
        $stubLog = Join-Path $e2e 'stub-signtool.log'
        $stubPs = Join-Path $e2e 'stub-signtool.ps1'
        $stubCmd = Join-Path $e2e 'signtool.cmd'

        Write-Utf8NoBom -Path $stubPs -Content @'
param([Parameter(ValueFromRemainingArguments = $true)][string[]]$Rest)
$ErrorActionPreference = 'Stop'
$logFile = $env:WREN_STUB_LOG
$mode = $Rest[0]
$target = $Rest[$Rest.Count - 1]
$leaf = Split-Path -Leaf $target
Add-Content -LiteralPath $logFile -Value "$mode|$leaf|$($Rest -join ' ')"
if ($mode -ceq 'sign') {
    $dmdfIdx = [Array]::IndexOf($Rest, '/dmdf')
    if ($dmdfIdx -lt 0 -or ($dmdfIdx + 1) -ge $Rest.Count) { Write-Error 'missing /dmdf'; exit 1 }
    $meta = Get-Content -LiteralPath $Rest[$dmdfIdx + 1] -Raw | ConvertFrom-Json
    Add-Content -LiteralPath $logFile -Value "meta|$($meta.Endpoint)|$($meta.CodeSigningAccountName)|$($meta.CertificateProfileName)|excl=$($meta.ExcludeCredentials.Count)"
    if ($leaf -match '\.(exe|dll)$') {
        $bytes = [System.IO.File]::ReadAllBytes($target)
        if ($env:WREN_STUB_TAMPER -and $leaf -ceq $env:WREN_STUB_TAMPER) {
            # Flip 1 byte in the middle of the PE code/data to verify Test-PeSignatureOnly catches it.
            $bytes[0x600] = $bytes[0x600] -bxor 0x01
        }
        $pe = [BitConverter]::ToInt32($bytes, 0x3C)
        $opt = $pe + 24
        $pad = (8 - ($bytes.Length % 8)) % 8
        $secOff = $bytes.Length + $pad
        $certLen = 72
        $out = New-Object byte[] ($secOff + $certLen)
        [Array]::Copy($bytes, 0, $out, 0, $bytes.Length)
        [Array]::Copy([BitConverter]::GetBytes([uint32]0x7AFEBABE), 0, $out, $opt + 64, 4)
        [Array]::Copy([BitConverter]::GetBytes([uint32]$secOff), 0, $out, $opt + 144, 4)
        [Array]::Copy([BitConverter]::GetBytes([uint32]$certLen), 0, $out, $opt + 148, 4)
        [Array]::Copy([BitConverter]::GetBytes([uint32]$certLen), 0, $out, $secOff, 4)
        [Array]::Copy([BitConverter]::GetBytes([uint16]0x0200), 0, $out, $secOff + 4, 2)
        [Array]::Copy([BitConverter]::GetBytes([uint16]0x0002), 0, $out, $secOff + 6, 2)
        [System.IO.File]::WriteAllBytes($target, $out)
    }
    Write-Output "Successfully signed: $target"
    exit 0
}
elseif ($mode -ceq 'verify') {
    $pub = $env:WREN_STUB_PUBLISHER
    Write-Output "Verifying: $target"
    Write-Output "Signature Index: 0 (Primary Signature)"
    Write-Output "Hash of file (sha256): 0000000000000000000000000000000000000000000000000000000000000000"
    Write-Output "Signing Certificate Chain:"
    Write-Output "    Issued to: Microsoft Identity Verification Root Certificate Authority 2020"
    Write-Output "        Issued to: $pub"
    Write-Output "The signature is timestamped: Thu Dec 04 12:00:00 2026"
    Write-Output "Timestamp Verified by:"
    Write-Output "    Issued to: Microsoft Public RSA Time Stamping Authority"
    Write-Output "Number of files successfully Verified: 1"
    Write-Output "Number of warnings: 0"
    Write-Output "Number of errors: 0"
    exit 0
}
exit 1
'@
        Write-Utf8NoBom -Path $stubCmd -Content "@echo off`r`n`"$PsExe`" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$stubPs`" %*`r`n"

        $tempSignPs1 = Join-Path $fakeWin 'sign.ps1'
        $planOut = Join-Path $e2e 'out-plan'
        $stubEnv = @{
            WREN_WIN_SIGN_ENDPOINT      = 'https://cus.codesigning.azure.net'
            WREN_WIN_SIGN_ACCOUNT       = 'example-acct'
            WREN_WIN_SIGN_PROFILE       = 'example-profile'
            WREN_WIN_SIGN_PUBLISHER     = 'Example Publisher, LLC.'
            WREN_WIN_SIGN_CREDENTIAL    = 'AzureCliCredential'
            WREN_WIN_SIGN_TIMESTAMP_URL = 'http://timestamp.acs.microsoft.com'
            WREN_WIN_SIGN_TOOL          = $stubCmd
            WREN_WIN_SIGN_DLIB          = $fakeDlib
            WREN_WIN_SIGN_OUT           = $planOut
            WREN_STUB_LOG               = $stubLog
            WREN_STUB_PUBLISHER         = 'Example Publisher, LLC.'
            WREN_STUB_TAMPER            = $null
        }

        # 1. -PlanOnly: must succeed, call signtool 0 times, create nothing in OutDir
        $rPlan = Invoke-SignScript -ScriptPath $tempSignPs1 -ArgList @(
            '-Mode', 'sign', '-Version', $Version, '-Manufacturer', 'Wren',
            '-ProgramsDir', $stubIn, '-CiSums', $ciFile, '-WixBin', $WixBin, '-PlanOnly'
        ) -EnvOverrides $stubEnv
        if ($rPlan.ExitCode -eq 0 -and $rPlan.Output -match 'Signing plan:\s+3 signatures' -and
            -not (Test-Path -LiteralPath $stubLog) -and -not (Test-Path -LiteralPath $planOut)) {
            Pass 'W07' '-PlanOnly rehearses MSI assembly, prints 3-signature plan, calls signtool 0 times, creates no output'
        } else {
            Fail 'W07' "-PlanOnly failed: rc=$($rPlan.ExitCode) out=$($rPlan.Output.Trim())"
        }

        # 2. Full stubbed sign run: must make exactly 3 sign calls (wren.exe, wren_msi_ca.dll, MSI)
        $goodOut = Join-Path $e2e 'out-good'
        $stubEnv['WREN_WIN_SIGN_OUT'] = $goodOut
        $rSign = Invoke-SignScript -ScriptPath $tempSignPs1 -ArgList @(
            '-Mode', 'sign', '-Version', $Version, '-Manufacturer', 'Wren',
            '-ProgramsDir', $stubIn, '-CiSums', $ciFile, '-WixBin', $WixBin
        ) -EnvOverrides $stubEnv
        $logLines = if (Test-Path -LiteralPath $stubLog) { @(Get-Content -LiteralPath $stubLog) } else { @() }
        $signCalls = @($logLines | Where-Object { $_ -like 'sign|*' })
        $verifyCalls = @($logLines | Where-Object { $_ -like 'verify|*' })
        $metaCalls = @($logLines | Where-Object { $_ -like 'meta|*' })
        if ($rSign.ExitCode -eq 0 -and $signCalls.Count -eq 3 -and $verifyCalls.Count -eq 3 -and
            $signCalls[0] -like 'sign|wren.exe|*' -and
            $signCalls[1] -like 'sign|wren_msi_ca.dll|*' -and
            $signCalls[2] -like "sign|wren-$Version.msi|*" -and
            $metaCalls.Count -eq 3 -and $metaCalls[0] -ceq 'meta|https://cus.codesigning.azure.net|example-acct|example-profile|excl=9') {
            Pass 'W07' 'full stubbed sign made exact 3 sign + 3 verify calls in order with 9 excluded credentials'
        } else {
            Fail 'W07' "full stubbed sign failed: rc=$($rSign.ExitCode) signs=$($signCalls.Count) verifies=$($verifyCalls.Count) out=$($rSign.Output.Trim())"
        }

        $outMsi = Join-Path $goodOut "wren-$Version.msi"
        $outRec = Join-Path $goodOut 'sign-record.txt'
        if ((Test-Path -LiteralPath $outMsi) -and
            (Test-Path -LiteralPath (Join-Path $goodOut 'SHA256SUMS')) -and
            (Test-Path -LiteralPath (Join-Path $goodOut 'unsigned-programs-SHA256SUMS.txt')) -and
            (Test-Path -LiteralPath (Join-Path $goodOut 'signed-programs-SHA256SUMS.txt')) -and
            (Test-Path -LiteralPath $outRec)) {
            $recText = [System.IO.File]::ReadAllText($outRec)
            if ($recText -notmatch [regex]::Escape($e2e) -and $recText -notmatch [regex]::Escape($env:USERPROFILE)) {
                Pass 'W07' 'all output files written and sign-record.txt holds no local machine paths'
            } else {
                Fail 'W07' 'sign-record.txt leaked a local machine path'
            }
        } else {
            Fail 'W07' 'missing expected output files in signed output folder'
        }

        # 3. Verify mode against the signed MSI + unsigned ProgramsDir + CiSums
        $rVer = Invoke-SignScript -ScriptPath $tempSignPs1 -ArgList @(
            '-Mode', 'verify', '-Msi', $outMsi, '-Version', $Version, '-Manufacturer', 'Wren',
            '-ProgramsDir', $stubIn, '-CiSums', $ciFile
        ) -EnvOverrides $stubEnv
        if ($rVer.ExitCode -eq 0 -and $rVer.Output -match 'verified: wren-.* \(MSI \+ wren\.exe \+ wren_msi_ca\.dll\)') {
            Pass 'W07' 'verify mode validates signed MSI, embedded wren.exe and wren_msi_ca.dll against unsigned build and CI sums'
        } else {
            Fail 'W07' "verify mode failed: rc=$($rVer.ExitCode) out=$($rVer.Output.Trim())"
        }

        # 4. Tamper during signing: stub flips 1 byte in wren.exe -> must fail S2 before writing output
        foreach ($tamperTarget in @('wren.exe', 'wren_msi_ca.dll')) {
            Remove-Item -LiteralPath $stubLog -Force -ErrorAction SilentlyContinue
            $tamperOut = Join-Path $e2e "out-tamper-$tamperTarget"
            $stubEnv['WREN_WIN_SIGN_OUT'] = $tamperOut
            $stubEnv['WREN_STUB_TAMPER'] = $tamperTarget
            $rTamp = Invoke-SignScript -ScriptPath $tempSignPs1 -ArgList @(
                '-Mode', 'sign', '-Version', $Version, '-Manufacturer', 'Wren',
                '-ProgramsDir', $stubIn, '-CiSums', $ciFile, '-WixBin', $WixBin
            ) -EnvOverrides $stubEnv
            if ($rTamp.ExitCode -eq 1 -and $rTamp.Output -match 'changed beyond its signature' -and -not (Test-Path -LiteralPath $tamperOut)) {
                Pass 'W07' "tampering 1 byte in $tamperTarget during signing is refused and writes nothing to OutDir"
            } else {
                Fail 'W07' "tamper check for $tamperTarget failed: rc=$($rTamp.ExitCode) out=$($rTamp.Output.Trim())"
            }
        }
    }
}
finally {
    Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Output "checks $($script:Total), failed $($script:Failed), skipped $($script:Skipped)"
if ($script:Failed -gt 0) {
    Write-Output 'FAILED:'
    foreach ($line in $script:FailList) { Write-Output "  $line" }
    exit 1
}
exit 0
