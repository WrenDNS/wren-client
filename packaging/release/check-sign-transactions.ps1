# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Post-release audit of Microsoft Artifact Signing SignTransactions logs and Key Vault SecretGet
  reads (design sections 8.6 and 12 step 11).

.DESCRIPTION
  Scans Azure diagnostic log JSON files over a release time window [SinceUtc, UntilUtc] and:
    1. Counts succeeded SignTransactions events and fails if the count differs from
       -ExpectedSignCount (default 3: wren.exe, wren_msi_ca.dll, wren-<version>.msi).
    2. Fails on any failed SignTransactions event or unexpected caller object ID.
    3. Lists every Key Vault SecretGet event (filtered by -NotarySecretName when given) and fails
       when -MaxSecretReads is exceeded.

  Read-only: reads local JSON logs (-LogDir) or downloads diagnostic blobs read-only via Azure CLI
  (-StorageAccount and -Container) into a temporary directory that is deleted on exit. Contains no
  hardcoded storage account, container, secret name, or principal ID.

.EXITCODES
  0  Log counts match expected release counts with no unexpected signing or secret reads.
  1  Mismatch, unexpected call, missing logs, or parse error (halt next release until reviewed).
  64 Usage or bad argument error.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$SinceUtc,
    [Parameter(Mandatory = $true)][string]$UntilUtc,
    [int]$ExpectedSignCount = 3,
    [string]$ExpectedSignerObjectId = '',
    [string]$NotarySecretName = '',
    [int]$MaxSecretReads = -1,
    [string]$LogDir = '',
    [string]$StorageAccount = '',
    [ValidateSet('login', 'key')][string]$AuthMode = 'login',
    [string[]]$Containers = @('insights-logs-signtransactions', 'insights-logs-auditevent')
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Write-Die {
    param([string]$Message)
    [Console]::Error.WriteLine("wren-check-sign-logs: $Message")
    exit 64
}

$libPath = Join-Path $PSScriptRoot 'lib-release.ps1'
if (-not (Test-Path -LiteralPath $libPath -PathType Leaf)) {
    Write-Die "missing helper script: $libPath"
}
. $libPath

try {
    $since = ConvertTo-UtcDateTime -Text $SinceUtc
    $until = ConvertTo-UtcDateTime -Text $UntilUtc
} catch {
    Write-Die $_.Exception.Message
}
if ($until -lt $since) {
    Write-Die 'UntilUtc must be greater than or equal to SinceUtc'
}
if ($ExpectedSignCount -lt 0) {
    Write-Die 'ExpectedSignCount must be non-negative'
}

$hasLogDir = -not [string]::IsNullOrWhiteSpace($LogDir)
$hasStorage = -not [string]::IsNullOrWhiteSpace($StorageAccount)
if ($hasLogDir -eq $hasStorage) {
    Write-Die 'provide exactly one of -LogDir or -StorageAccount'
}
if ($hasStorage -and ($StorageAccount -cnotmatch '^[a-z0-9]{3,24}\z')) {
    Write-Die 'StorageAccount must be 3 to 24 lowercase letters and digits'
}

$tempWork = $null
try {
    $scanRoot = $LogDir
    if ($hasLogDir) {
        if (-not (Test-Path -LiteralPath $LogDir -PathType Container)) {
            Write-Die "LogDir not found: $LogDir"
        }
    } else {
        $azCmd = Get-Command -Name 'az' -ErrorAction SilentlyContinue
        if ($null -eq $azCmd) {
            Write-Die 'Azure CLI (az) not found on PATH; install Azure CLI or pass -LogDir'
        }
        $tempWork = Join-Path ([System.IO.Path]::GetTempPath()) ('wren-sign-logs-' + [System.Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $tempWork | Out-Null
        $scanRoot = $tempWork
        foreach ($c in $Containers) {
            if ([string]::IsNullOrWhiteSpace($c)) { continue }
            $cDir = Join-Path $tempWork $c
            New-Item -ItemType Directory -Path $cDir | Out-Null
            $prevEap = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            try {
                $dlOut = & $azCmd.Source storage blob download-batch `
                    --account-name $StorageAccount `
                    --source $c `
                    --destination $cDir `
                    --auth-mode $AuthMode `
                    --pattern '*.json' 2>&1
                $dlRc = $LASTEXITCODE
            } finally {
                $ErrorActionPreference = $prevEap
            }
            if ($dlRc -ne 0) {
                [Console]::Error.WriteLine(($dlOut | Out-String).Trim())
                Write-Die "failed to download logs from container '$c' (exit $dlRc)"
            }
        }
    }

    $files = @(Get-ChildItem -LiteralPath $scanRoot -Recurse -File -Filter '*.json' | Sort-Object FullName | ForEach-Object { $_.FullName })
    $result = Test-SignTransactionsWindow `
        -LogFiles $files `
        -SinceUtc $since `
        -UntilUtc $until `
        -ExpectedSignCount $ExpectedSignCount `
        -ExpectedSignerObjectId $ExpectedSignerObjectId `
        -NotarySecretName $NotarySecretName `
        -MaxSecretReads $MaxSecretReads

    Write-Output "wren-check-sign-logs: window $($since.ToString('yyyy-MM-ddTHH:mm:ssZ')) .. $($until.ToString('yyyy-MM-ddTHH:mm:ssZ'))"
    Write-Output "wren-check-sign-logs: scanned $($files.Count) file(s), $($result.RecordsScanned) record(s)"
    Write-Output "wren-check-sign-logs: SignTransactions succeeded=$($result.SignSucceeded) failed=$($result.SignFailed) (expected $ExpectedSignCount)"
    foreach ($ev in $result.SignEvents) {
        $hashNote = if ($ev.FileHash) { " fileHash=$($ev.FileHash)" } else { '' }
        Write-Output "  sign: $($ev.TimeUtc) op=$($ev.Operation) result=$($ev.Result) caller=$($ev.CallerOid)$hashNote"
    }
    Write-Output "wren-check-sign-logs: Key Vault SecretGet reads=$($result.SecretReads.Count)"
    foreach ($sr in $result.SecretReads) {
        Write-Output "  secret-read: $($sr.TimeUtc) secret=$($sr.SecretName) result=$($sr.Result) caller=$($sr.CallerOid)"
    }

    if (-not $result.Passed) {
        foreach ($f in $result.Findings) {
            [Console]::Error.WriteLine("wren-check-sign-logs: FAIL: $f")
        }
        exit 1
    }

    Write-Output 'wren-check-sign-logs: PASS'
    exit 0
}
finally {
    if ($null -ne $tempWork) {
        Remove-Item -LiteralPath $tempWork -Recurse -Force -ErrorAction SilentlyContinue
    }
}
