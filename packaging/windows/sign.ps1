# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Windows Artifact Signing step for the Wren desktop client (design sections 7.1, 8.1, 8.2, 8.3,
  8.6 and 12 step 11; V77, V78).

.DESCRIPTION
  Runs on the Windows signing host only. It never runs cargo, rustc, or any build script: it reads
  only the unsigned build artefacts (wren.exe, wren_msi_ca.dll and their SHA256SUMS), CI's
  independent program hash list (programs-SHA256SUMS.txt), and this checkout's WiX source,
  build.ps1 and LICENSE.

  Modes:
    sign    Checks inputs against both the build list and CI's list, verifies neither PE carries a
            signature or VC++ runtime import, signs wren.exe and wren_msi_ca.dll with Microsoft
            Artifact Signing (SignTool + Azure.CodeSigning.Dlib.dll + timestamp), proves each signed
            PE changed in its Authenticode CheckSum and Security Directory only, rebuilds the MSI
            from the signed binaries via packaging/windows/build.ps1, signs the MSI, verifies the
            MSI and every embedded PE inside it, and writes the signed MSI and hash records.
            Makes exactly 3 Artifact Signing calls per release (for SignTransactions count checks).
    verify  Verifies a signed MSI (signtool verify /pa, Authenticode status, publisher, timestamp,
            MSI properties) and extracts and verifies both wren.exe and wren_msi_ca.dll from inside
            it. With -ProgramsDir, also proves each embedded PE matches the unsigned build except
            for its Authenticode signature.

  Environment variables (all read at run time; no account, profile, endpoint or publisher has a
  default in this repository):
    WREN_WIN_SIGN_ENDPOINT       Required for sign: https://<region>.codesigning.azure.net
    WREN_WIN_SIGN_ACCOUNT        Required for sign: Artifact Signing account name
    WREN_WIN_SIGN_PROFILE        Required for sign: Artifact Signing certificate profile name
    WREN_WIN_SIGN_PUBLISHER      Required for sign (optional for verify): expected signer CN or full
                                 X.509 subject on the signing certificate
    WREN_WIN_SIGN_CREDENTIAL     Optional (default EnvironmentCredential): the single Azure.Identity
                                 credential provider to allow; every other DefaultAzureCredential
                                 provider is placed in ExcludeCredentials
    WREN_WIN_SIGN_TIMESTAMP_URL  Optional (default http://timestamp.acs.microsoft.com)
    WREN_WIN_SIGN_TOOL           Optional path to x64 signtool.exe (Windows SDK >= 10.0.22621.0)
    WREN_WIN_SIGN_DLIB           Optional path to Azure.CodeSigning.Dlib.dll
    WREN_WIN_SIGN_OUT            Optional output folder (default <repo>\dist\windows-signed)

  Exit codes:
    0   done
    1   a tool or check failed after signing started (or verification failed)
    2   the operator declined confirmation (-Prompt)
    64  usage, bad input or failed precondition (nothing was signed, output folder not created)
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Mode,
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Manufacturer = '',
    [string]$ProgramsDir = '',
    [string]$CiSums = '',
    [string]$WixBin = '',
    [string]$Msi = '',
    [string]$OutDir = '',
    [switch]$PlanOnly,
    [switch]$Prompt
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# --- constants ---
$script:WinDir = $PSScriptRoot
$script:RootDir = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$script:LibSign = Join-Path $script:WinDir 'lib-sign.ps1'
$script:BuildPs1 = Join-Path $script:WinDir 'build.ps1'
$script:CheckImportsPs1 = Join-Path $script:WinDir 'check-imports.ps1'
$script:ProductWxs = Join-Path $script:WinDir 'wix\Product.wxs'
$script:LicenseFile = Join-Path $script:RootDir 'LICENSE'
# --- end constants ---

$script:Step = 'P0'
$script:Record = New-Object System.Collections.Generic.List[string]

function Write-Die {
    param([string]$Message)
    [Console]::Error.WriteLine("wren-win-sign: $Message")
    exit 64
}

function Write-Fail {
    param([string]$Message)
    [Console]::Error.WriteLine("wren-win-sign: step $($script:Step) failed: $Message")
    exit 1
}

function Enter-Step {
    param([string]$Id, [string]$Label)
    $script:Step = $Id
    Write-Output "wren-win-sign: step ${Id}: $Label"
}

function Add-Record {
    param([string]$Line, [string[]]$Redact)
    $clean = if ($Redact) { Format-SanitizedText -Text $Line -RedactPaths $Redact } else { $Line }
    $script:Record.Add($clean)
}

# --- P0: validate arguments and environment before touching files ---
if ($Mode -cne 'sign' -and $Mode -cne 'verify') {
    Write-Die "unknown mode '$Mode' (expected 'sign' or 'verify')"
}

if (-not (Test-Path -LiteralPath $script:LibSign -PathType Leaf)) {
    Write-Die "missing helper script: $script:LibSign"
}
. $script:LibSign

if (-not (Test-ValidMsiVersion -Version $Version)) {
    Write-Die "bad version '$Version' (must be major.minor.build or major.minor.build.revision within 255.255.65535.65535, no leading zeros)"
}

if ($PlanOnly -and $Mode -cne 'sign') {
    Write-Die '-PlanOnly belongs to mode sign'
}
if ($Prompt -and $Mode -cne 'sign') {
    Write-Die '-Prompt belongs to mode sign'
}

$endpoint = [string]$env:WREN_WIN_SIGN_ENDPOINT
$account = [string]$env:WREN_WIN_SIGN_ACCOUNT
$profile = [string]$env:WREN_WIN_SIGN_PROFILE
$publisher = [string]$env:WREN_WIN_SIGN_PUBLISHER
$credential = if ([string]::IsNullOrWhiteSpace($env:WREN_WIN_SIGN_CREDENTIAL)) { 'EnvironmentCredential' } else { [string]$env:WREN_WIN_SIGN_CREDENTIAL }
$timestampUrl = if ([string]::IsNullOrWhiteSpace($env:WREN_WIN_SIGN_TIMESTAMP_URL)) { $script:DefaultTimestampUrl } else { [string]$env:WREN_WIN_SIGN_TIMESTAMP_URL }
$signToolEnv = [string]$env:WREN_WIN_SIGN_TOOL
$dlibEnv = [string]$env:WREN_WIN_SIGN_DLIB

if ($Mode -ceq 'sign') {
    if (-not (Test-ValidManufacturer -Manufacturer $Manufacturer)) {
        Write-Die 'Manufacturer must be given, at most 255 characters, and hold no XML or control characters'
    }
    $cfgErr = Test-ArtifactSigningConfig -Endpoint $endpoint -Account $account -Profile $profile `
        -Publisher $publisher -Credential $credential -TimestampUrl $timestampUrl
    if ($cfgErr) { Write-Die $cfgErr }
    if ([string]::IsNullOrWhiteSpace($ProgramsDir)) { Write-Die 'missing -ProgramsDir' }
    if (-not (Test-Path -LiteralPath $ProgramsDir -PathType Container)) { Write-Die "no such folder: $ProgramsDir" }
    if ([string]::IsNullOrWhiteSpace($CiSums)) { Write-Die 'sign needs -CiSums (CI programs-SHA256SUMS.txt)' }
    if (-not (Test-Path -LiteralPath $CiSums -PathType Leaf)) { Write-Die "no such file: $CiSums" }
    if ([string]::IsNullOrWhiteSpace($WixBin)) { Write-Die 'missing -WixBin' }
    foreach ($t in @('candle.exe', 'light.exe')) {
        if (-not (Test-Path -LiteralPath (Join-Path $WixBin $t) -PathType Leaf)) {
            Write-Die "WiX tool not found in WixBin: $t"
        }
    }

    $resolvedPrograms = (Resolve-Path -LiteralPath $ProgramsDir).Path
    $resolvedCiSums = (Resolve-Path -LiteralPath $CiSums).Path
    if (Test-PathUnder -Child $resolvedPrograms -Parent $script:RootDir) {
        Write-Die '-ProgramsDir lies under the checkout of this script; use the build account output'
    }
    if (Test-PathUnder -Child $resolvedCiSums -Parent $resolvedPrograms) {
        Write-Die '-CiSums must not be a file inside -ProgramsDir (it must be CI own list)'
    }

    if ([string]::IsNullOrWhiteSpace($OutDir)) {
        $OutDir = if (-not [string]::IsNullOrWhiteSpace($env:WREN_WIN_SIGN_OUT)) { [string]$env:WREN_WIN_SIGN_OUT } else { Join-Path $script:RootDir 'dist\windows-signed' }
    }
    $resolvedOut = [System.IO.Path]::GetFullPath($OutDir)
    if (Test-Path -LiteralPath $resolvedOut) {
        if (-not (Test-Path -LiteralPath $resolvedOut -PathType Container)) {
            Write-Die "output path is not a folder: $resolvedOut"
        }
        $entries = @(Get-ChildItem -LiteralPath $resolvedOut -Force)
        if ($entries.Count -gt 0) {
            Write-Die "the output folder is not empty: $resolvedOut"
        }
    }
}
else {
    # verify mode
    if ([string]::IsNullOrWhiteSpace($Msi)) { Write-Die 'verify needs -Msi' }
    if (-not (Test-Path -LiteralPath $Msi -PathType Leaf)) { Write-Die "no such MSI: $Msi" }
    if (-not [string]::IsNullOrWhiteSpace($Manufacturer) -and -not (Test-ValidManufacturer -Manufacturer $Manufacturer)) {
        Write-Die 'Manufacturer holds an invalid character'
    }
    if (-not [string]::IsNullOrWhiteSpace($ProgramsDir) -and -not (Test-Path -LiteralPath $ProgramsDir -PathType Container)) {
        Write-Die "no such folder: $ProgramsDir"
    }
    if (-not [string]::IsNullOrWhiteSpace($CiSums) -and -not (Test-Path -LiteralPath $CiSums -PathType Leaf)) {
        Write-Die "no such file: $CiSums"
    }
}

# --- P1: verify checkout scripts and templates are not writable by other standard users (sign mode) ---
if ($Mode -ceq 'sign') {
    Enter-Step 'P1' 'check checkout ownership and permissions'
    $checkFiles = @(
        $script:RootDir,
        $script:WinDir,
        (Join-Path $script:WinDir 'sign.ps1'),
        $script:LibSign,
        $script:BuildPs1,
        $script:CheckImportsPs1,
        $script:ProductWxs,
        $script:LicenseFile
    )
    foreach ($f in $checkFiles) {
        $aclErr = Test-FileAclSafe -Path $f
        if ($aclErr) { Write-Die "unsafe checkout file ACL: $aclErr" }
    }
}

# Locate required tools.
try {
    $signTool = Find-SignTool -ExplicitPath $signToolEnv
} catch {
    Write-Die $_.Exception.Message
}
$dlib = $null
if ($Mode -ceq 'sign') {
    try {
        $dlib = Find-ArtifactSigningDlib -ExplicitPath $dlibEnv
    } catch {
        Write-Die $_.Exception.Message
    }
}

# Single signing invocation helper: always Artifact Signing dlib + SHA256 digest + RFC3161 timestamp.
function Invoke-SignToolSign {
    param(
        [Parameter(Mandatory = $true)][string]$TargetPath,
        [Parameter(Mandatory = $true)][string]$MetadataPath,
        [string]$Description = ''
    )
    $stArgs = @(
        'sign', '/v', '/fd', 'SHA256',
        '/tr', $timestampUrl, '/td', 'SHA256',
        '/dlib', $dlib,
        '/dmdf', $MetadataPath
    )
    if (-not [string]::IsNullOrWhiteSpace($Description)) {
        $stArgs += @('/d', $Description)
    }
    $stArgs += @($TargetPath)
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $signTool @stArgs 2>&1
        $rc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    $text = ($out | Out-String).Trim()
    if ($rc -ne 0) {
        [Console]::Error.WriteLine($text)
        Write-Fail "signtool sign failed on $(Split-Path -Leaf $TargetPath) (exit $rc)"
    }
    return $text
}

# Create private temporary work directory; always removed on exit (including metadata.json).
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('wren-win-sign-' + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null

try {
    # --- verify mode ---
    if ($Mode -ceq 'verify') {
        $resolvedMsi = (Resolve-Path -LiteralPath $Msi).Path
        Enter-Step 'V1' "verify MSI signature and embedded payloads ($(Split-Path -Leaf $resolvedMsi))"
        try {
            $msiSig = Invoke-VerifySignedFile -SignTool $signTool -FilePath $resolvedMsi -ExpectedPublisher $publisher
        } catch {
            Write-Fail $_.Exception.Message
        }
        Write-Output "MSI signer: $($msiSig.Subject)"
        Write-Output "MSI timestamper: $($msiSig.Timestamper)"

        $extDir = Join-Path $work 'msi-extract'
        try {
            $payload = Export-MsiEmbeddedPayload -MsiPath $resolvedMsi -DestDir $extDir
        } catch {
            Write-Fail "cannot inspect MSI payload: $($_.Exception.Message)"
        }
        $props = $payload.Properties
        if ($props['ProductVersion'] -cne $Version) {
            Write-Fail "MSI ProductVersion is '$($props['ProductVersion'])', expected '$Version'"
        }
        if (-not $props['UpgradeCode'] -or -not $props['UpgradeCode'].Equals($script:ExpectedUpgradeCode, [System.StringComparison]::OrdinalIgnoreCase)) {
            Write-Fail "MSI UpgradeCode is '$($props['UpgradeCode'])', expected '$($script:ExpectedUpgradeCode)'"
        }
        if (-not [string]::IsNullOrWhiteSpace($Manufacturer) -and $props['Manufacturer'] -cne $Manufacturer) {
            Write-Fail "MSI Manufacturer is '$($props['Manufacturer'])', expected '$Manufacturer'"
        }

        $ciMap = $null
        if (-not [string]::IsNullOrWhiteSpace($CiSums)) {
            $ciMap = Read-Sha256Sums -Path $CiSums
            foreach ($k in @('wren.exe', 'wren_msi_ca.dll')) {
                if (-not $ciMap.ContainsKey($k)) { Write-Fail "CI list lacks entry for $k" }
            }
        }
        foreach ($item in @(
                @{ Name = 'wren.exe'; Path = $payload.Program },
                @{ Name = 'wren_msi_ca.dll'; Path = $payload.CustomAct })) {
            try {
                $peSig = Invoke-VerifySignedFile -SignTool $signTool -FilePath $item.Path -ExpectedPublisher $publisher
            } catch {
                Write-Fail "embedded $($item.Name): $($_.Exception.Message)"
            }
            Write-Output "embedded $($item.Name) signer: $($peSig.Subject)"
            if (-not [string]::IsNullOrWhiteSpace($ProgramsDir)) {
                $unsignedPe = Join-Path (Resolve-Path -LiteralPath $ProgramsDir).Path $item.Name
                if ($null -ne $ciMap) {
                    $uHash = Get-FileSha256Lower -Path $unsignedPe
                    if ($ciMap[$item.Name] -cne $uHash) {
                        Write-Fail "unsigned $($item.Name) in -ProgramsDir does not match -CiSums"
                    }
                }
                $peErr = Test-PeSignatureOnly -SignedPath $item.Path -UnsignedPath $unsignedPe
                if ($peErr) { Write-Fail "embedded $($item.Name) PE diff: $peErr" }
            }
        }
        if ($null -ne $ciMap) {
            Write-Output "verified embedded signatures against CI unsigned list ($(Split-Path -Leaf $CiSums))"
        }
        Write-Output "verified: $(Split-Path -Leaf $resolvedMsi) (MSI + wren.exe + wren_msi_ca.dll)"
        exit 0
    }

    # --- sign mode ---
    $redact = @(
        "<work>=$work",
        "<out>=$resolvedOut",
        "<in>=$resolvedPrograms",
        "<repo>=$script:RootDir",
        "<home>=$env:USERPROFILE"
    )

    # P2: copy inputs once into $work (TOCTOU protection) and verify hashes against BOTH lists.
    Enter-Step 'P2' 'copy inputs and check SHA-256 against build and CI lists'
    $buildSumsSrc = Join-Path $resolvedPrograms 'SHA256SUMS'
    if (-not (Test-Path -LiteralPath $buildSumsSrc -PathType Leaf)) {
        Write-Die "no SHA256SUMS in -ProgramsDir ($resolvedPrograms)"
    }
    $inWrenSrc = Join-Path $resolvedPrograms 'wren.exe'
    $inCaSrc = Join-Path $resolvedPrograms 'wren_msi_ca.dll'
    foreach ($req in @($inWrenSrc, $inCaSrc)) {
        if (-not (Test-Path -LiteralPath $req -PathType Leaf)) {
            Write-Die "missing input binary: $(Split-Path -Leaf $req)"
        }
    }

    $unsignedDir = Join-Path $work 'unsigned'
    $signedDir = Join-Path $work 'signed'
    New-Item -ItemType Directory -Path $unsignedDir, $signedDir | Out-Null

    $uWren = Join-Path $unsignedDir 'wren.exe'
    $uCa = Join-Path $unsignedDir 'wren_msi_ca.dll'
    $buildSumsCopy = Join-Path $work 'build-SHA256SUMS.txt'
    $ciSumsCopy = Join-Path $work 'ci-SHA256SUMS.txt'
    Copy-Item -LiteralPath $inWrenSrc -Destination $uWren
    Copy-Item -LiteralPath $inCaSrc -Destination $uCa
    Copy-Item -LiteralPath $buildSumsSrc -Destination $buildSumsCopy
    Copy-Item -LiteralPath $resolvedCiSums -Destination $ciSumsCopy

    try {
        $buildMap = Read-Sha256Sums -Path $buildSumsCopy
        $ciMap = Read-Sha256Sums -Path $ciSumsCopy
    } catch {
        Write-Die $_.Exception.Message
    }

    $uWrenHash = Get-FileSha256Lower -Path $uWren
    $uCaHash = Get-FileSha256Lower -Path $uCa

    foreach ($pair in @(
            @{ Name = 'wren.exe'; Hash = $uWrenHash },
            @{ Name = 'wren_msi_ca.dll'; Hash = $uCaHash })) {
        if (-not $buildMap.ContainsKey($pair.Name) -or $buildMap[$pair.Name] -cne $pair.Hash) {
            Write-Die "$($pair.Name) does not match the build list SHA256SUMS"
        }
        if (-not $ciMap.ContainsKey($pair.Name) -or $ciMap[$pair.Name] -cne $pair.Hash) {
            Write-Die "$($pair.Name) does not match CI list (-CiSums): sign only when bytes equal CI"
        }
    }

    # P3: verify both binaries are unsigned valid PE32+ and have no VC++ runtime imports.
    Enter-Step 'P3' 'check unsigned PE structure and imports'
    foreach ($pe in @($uWren, $uCa)) {
        $peErr = $null
        $info = Get-PeInfo -Bytes ([System.IO.File]::ReadAllBytes($pe)) -OutError ([ref]$peErr)
        if ($null -eq $info) {
            Write-Die "$(Split-Path -Leaf $pe) is not a valid PE32+: $peErr"
        }
        if ($info.SecFileOff -ne 0 -or $info.SecSize -ne 0) {
            Write-Die "$(Split-Path -Leaf $pe) already carries a signature; sign only the unsigned build"
        }
    }
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $impOut = & $script:CheckImportsPs1 -Path @($uWren, $uCa) 2>&1
        $impRc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    if ($impRc -ne 0) {
        [Console]::Error.WriteLine(($impOut | Out-String).Trim())
        Write-Die 'check-imports.ps1 failed on unsigned inputs'
    }

    # P4: generate metadata.json (no AccessToken, strict ExcludeCredentials) and verify MSI assembly dry-run.
    Enter-Step 'P4' 'prepare Artifact Signing metadata and rehearse MSI assembly'
    $metadataPath = Join-Path $work 'metadata.json'
    $metadataJson = New-ArtifactSigningMetadata -Endpoint $endpoint -Account $account -Profile $profile -Credential $credential
    Write-Utf8NoBom -Path $metadataPath -Content ($metadataJson + "`n")

    $rehearsalMsi = Join-Path $work "rehearsal-$Version.msi"
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $rehOut = & $script:BuildPs1 -Version $Version -Manufacturer $Manufacturer `
            -ProgramPath $uWren -CustomActionPath $uCa -LicensePath $script:LicenseFile `
            -WixBin $WixBin -OutFile $rehearsalMsi 2>&1
        $rehRc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    if ($rehRc -ne 0) {
        [Console]::Error.WriteLine(($rehOut | Out-String).Trim())
        Write-Die "MSI assembly rehearsal failed (exit $rehRc)"
    }
    Remove-Item -LiteralPath $rehearsalMsi -Force

    # P5: print summary (design 8.3 & 8.6).
    Enter-Step 'P5' 'summary'
    $summaryLines = @(
        "wren-win-sign: Microsoft Artifact Signing of wren $Version (Manufacturer: $Manufacturer)",
        "wren.exe          unsigned sha256 $uWrenHash  (matches build and CI lists)",
        "wren_msi_ca.dll   unsigned sha256 $uCaHash  (matches build and CI lists)",
        "LICENSE           sha256 $(Get-FileSha256Lower -Path $script:LicenseFile)",
        "Artifact Signing: endpoint=$($endpoint.TrimEnd('/')) account=$account profile=$profile credential=$credential",
        "Timestamp server: $timestampUrl",
        "Expected signer:  $publisher",
        "Signing plan:     3 signatures (1: wren.exe, 2: wren_msi_ca.dll, 3: wren-$Version.msi)"
    )
    foreach ($l in $summaryLines) {
        Write-Output $l
        Add-Record -Line $l -Redact $redact
    }

    if ($PlanOnly) {
        Write-Output 'wren-win-sign: plan only; nothing was signed, no Artifact Signing call was made'
        exit 0
    }

    if ($Prompt) {
        $ans = Read-Host 'Type yes to sign (3 Artifact Signing calls)'
        if ($ans -cne 'yes') {
            [Console]::Error.WriteLine('wren-win-sign: not confirmed; nothing was signed')
            exit 2
        }
    }

    # S1: sign wren.exe and prove signature-only change.
    $sWren = Join-Path $signedDir 'wren.exe'
    Copy-Item -LiteralPath $uWren -Destination $sWren
    Enter-Step 'S1' 'sign wren.exe'
    $s1Out = Invoke-SignToolSign -TargetPath $sWren -MetadataPath $metadataPath
    Add-Record -Line "S1 signtool sign wren.exe:`n$s1Out" -Redact $redact

    Enter-Step 'S2' 'verify signed wren.exe and PE structure'
    try {
        $wrenSig = Invoke-VerifySignedFile -SignTool $signTool -FilePath $sWren -ExpectedPublisher $publisher
    } catch {
        Write-Fail $_.Exception.Message
    }
    $wrenPeErr = Test-PeSignatureOnly -SignedPath $sWren -UnsignedPath $uWren
    if ($wrenPeErr) { Write-Fail "wren.exe changed beyond its signature: $wrenPeErr" }
    Add-Record -Line "S2 wren.exe verified: subject=$($wrenSig.Subject) thumbprint=$($wrenSig.Thumbprint) timestamper=$($wrenSig.Timestamper)" -Redact $redact

    # S3: sign wren_msi_ca.dll and prove signature-only change.
    $sCa = Join-Path $signedDir 'wren_msi_ca.dll'
    Copy-Item -LiteralPath $uCa -Destination $sCa
    Enter-Step 'S3' 'sign wren_msi_ca.dll and verify PE structure'
    $s3Out = Invoke-SignToolSign -TargetPath $sCa -MetadataPath $metadataPath
    Add-Record -Line "S3 signtool sign wren_msi_ca.dll:`n$s3Out" -Redact $redact
    try {
        $caSig = Invoke-VerifySignedFile -SignTool $signTool -FilePath $sCa -ExpectedPublisher $publisher
    } catch {
        Write-Fail $_.Exception.Message
    }
    $caPeErr = Test-PeSignatureOnly -SignedPath $sCa -UnsignedPath $uCa
    if ($caPeErr) { Write-Fail "wren_msi_ca.dll changed beyond its signature: $caPeErr" }
    Add-Record -Line "S3 wren_msi_ca.dll verified: subject=$($caSig.Subject) thumbprint=$($caSig.Thumbprint) timestamper=$($caSig.Timestamper)" -Redact $redact

    # S4: assemble the MSI from the signed binaries.
    Enter-Step 'S4' "assemble wren-$Version.msi from signed binaries"
    $workMsi = Join-Path $work "wren-$Version.msi"
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $bOut = & $script:BuildPs1 -Version $Version -Manufacturer $Manufacturer `
            -ProgramPath $sWren -CustomActionPath $sCa -LicensePath $script:LicenseFile `
            -WixBin $WixBin -OutFile $workMsi 2>&1
        $bRc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    if ($bRc -ne 0) {
        [Console]::Error.WriteLine(($bOut | Out-String).Trim())
        Write-Fail "build.ps1 failed (exit $bRc)"
    }

    # S5: sign the MSI and verify it plus every embedded PE inside the signed MSI.
    Enter-Step 'S5' "sign and verify wren-$Version.msi"
    $s5Out = Invoke-SignToolSign -TargetPath $workMsi -MetadataPath $metadataPath -Description 'Wren'
    Add-Record -Line "S5 signtool sign wren-$Version.msi:`n$s5Out" -Redact $redact
    try {
        $msiSig = Invoke-VerifySignedFile -SignTool $signTool -FilePath $workMsi -ExpectedPublisher $publisher
    } catch {
        Write-Fail $_.Exception.Message
    }
    Add-Record -Line "S5 MSI verified: subject=$($msiSig.Subject) thumbprint=$($msiSig.Thumbprint) timestamper=$($msiSig.Timestamper)" -Redact $redact

    $sWrenHash = Get-FileSha256Lower -Path $sWren
    $sCaHash = Get-FileSha256Lower -Path $sCa

    $msiCheckDir = Join-Path $work 'msi-check'
    try {
        $embedded = Export-MsiEmbeddedPayload -MsiPath $workMsi -DestDir $msiCheckDir
    } catch {
        Write-Fail "cannot inspect signed MSI payload: $($_.Exception.Message)"
    }
    if ($embedded.Properties['ProductVersion'] -cne $Version) {
        Write-Fail "signed MSI ProductVersion mismatch: $($embedded.Properties['ProductVersion'])"
    }
    if ($embedded.Properties['Manufacturer'] -cne $Manufacturer) {
        Write-Fail "signed MSI Manufacturer mismatch: $($embedded.Properties['Manufacturer'])"
    }
    if (-not $embedded.Properties['UpgradeCode'].Equals($script:ExpectedUpgradeCode, [System.StringComparison]::OrdinalIgnoreCase)) {
        Write-Fail "signed MSI UpgradeCode mismatch: $($embedded.Properties['UpgradeCode'])"
    }
    if ((Get-FileSha256Lower -Path $embedded.Program) -cne $sWrenHash) {
        Write-Fail 'wren.exe inside the signed MSI does not match the signed wren.exe'
    }
    if ((Get-FileSha256Lower -Path $embedded.CustomAct) -cne $sCaHash) {
        Write-Fail 'wren_msi_ca.dll inside the signed MSI does not match the signed wren_msi_ca.dll'
    }

    # S6: write final outputs atomically after every check has passed.
    Enter-Step 'S6' 'write signed outputs and hash records'
    New-Item -ItemType Directory -Path $resolvedOut -Force | Out-Null
    $finalMsiName = "wren-$Version.msi"
    $finalMsi = Join-Path $resolvedOut $finalMsiName
    Copy-Item -LiteralPath $workMsi -Destination $finalMsi
    $finalMsiHash = Get-FileSha256Lower -Path $finalMsi

    Write-Utf8NoBom -Path (Join-Path $resolvedOut 'SHA256SUMS') -Content "$finalMsiHash  $finalMsiName`n"
    Copy-Item -LiteralPath $ciSumsCopy -Destination (Join-Path $resolvedOut 'unsigned-programs-SHA256SUMS.txt')
    $signedProgSums = "$sWrenHash  wren.exe`n$sCaHash  wren_msi_ca.dll`n"
    Write-Utf8NoBom -Path (Join-Path $resolvedOut 'signed-programs-SHA256SUMS.txt') -Content $signedProgSums
    Add-Record -Line "final MSI sha256: $finalMsiHash  $finalMsiName" -Redact $redact
    Add-Record -Line "Artifact Signing signature count: 3 (check SignTransactions log)" -Redact $redact
    Write-Utf8NoBom -Path (Join-Path $resolvedOut 'sign-record.txt') -Content (($script:Record -join "`n") + "`n")

    Write-Output "unsigned wren.exe         sha256 $uWrenHash"
    Write-Output "signed   wren.exe         sha256 $sWrenHash"
    Write-Output "unsigned wren_msi_ca.dll  sha256 $uCaHash"
    Write-Output "signed   wren_msi_ca.dll  sha256 $sCaHash"
    Write-Output "signed   $finalMsiName  sha256 $finalMsiHash"
    Write-Output "SIGNED: $finalMsiName (3 signatures)"
    exit 0
}
finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
