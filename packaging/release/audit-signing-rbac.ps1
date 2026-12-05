# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Read-only Azure RBAC role-assignment and Key Vault posture audit for Step 11 signing resources
  (design sections 8.1, 8.6 and 12 step 11).

.DESCRIPTION
  Lists every role assignment reaching the Artifact Signing resource group and the notarisation
  Key Vault — including inherited subscription-level assignments — and fails on any assignment not
  explicitly listed in an operator-supplied allowlist JSON file, or on any forbidden principal
  (such as a cloud deployment identity). Also verifies that the Key Vault uses RBAC authorization,
  purge protection, soft delete, and firewall defaultAction Deny.

  Strictly read-only: never creates, modifies, or deletes any Azure resource or role assignment.
  Contains no hardcoded subscription, resource group, vault, or principal identifiers.

.PARAMETER AllowlistPath
  Path to the operator's external JSON allowlist file.

.PARAMETER OfflineJsonDir
  Optional directory holding pre-fetched JSON files (signing-rg-assignments.json,
  vault-assignments.json, vault-properties.json) for offline auditing or CI testing. When omitted,
  queries Azure read-only via `az`.

.PARAMETER SkipKeyVault
  Audit only the Artifact Signing resource group (omit Key Vault checks).

.EXITCODES
  0  Audit passed: every role assignment is allowlisted and Key Vault posture meets design 8.6.
  1  Audit failed: unexpected role assignment, forbidden principal, or weak Key Vault setting.
  64 Usage error, missing file, or invalid allowlist.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$AllowlistPath,
    [string]$OfflineJsonDir = '',
    [switch]$SkipKeyVault
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Write-Die {
    param([string]$Message)
    [Console]::Error.WriteLine("wren-audit-rbac: $Message")
    exit 64
}

$libPath = Join-Path $PSScriptRoot 'lib-release.ps1'
if (-not (Test-Path -LiteralPath $libPath -PathType Leaf)) {
    Write-Die "missing helper script: $libPath"
}
. $libPath

if (-not (Test-Path -LiteralPath $AllowlistPath -PathType Leaf)) {
    Write-Die "allowlist file not found: $AllowlistPath"
}

try {
    $allowlist = [System.IO.File]::ReadAllText($AllowlistPath, [System.Text.Encoding]::UTF8) | ConvertFrom-Json
} catch {
    Write-Die "cannot parse allowlist JSON: $($_.Exception.Message)"
}

$rgScope = [string](Get-ObjectPropertyValue -Object $allowlist -Name 'signingResourceGroupScope')
if (-not (Test-ValidAzureResourceScope -Scope $rgScope)) {
    Write-Die 'allowlist signingResourceGroupScope must be a valid Azure resource group scope (/subscriptions/<guid>/resourceGroups/<name>)'
}

$kvScope = [string](Get-ObjectPropertyValue -Object $allowlist -Name 'keyVaultScope')
if (-not $SkipKeyVault -and -not (Test-ValidAzureResourceScope -Scope $kvScope)) {
    Write-Die 'allowlist keyVaultScope must be a valid Azure Key Vault scope (/subscriptions/<guid>/resourceGroups/<name>/providers/Microsoft.KeyVault/vaults/<vault>)'
}

function Invoke-AzReadJson {
    param([Parameter(Mandatory = $true)][string[]]$AzArgs)
    $azCmd = Get-Command -Name 'az' -ErrorAction SilentlyContinue
    if ($null -eq $azCmd) {
        Write-Die 'Azure CLI (az) not found on PATH; install Azure CLI or pass -OfflineJsonDir'
    }
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $azCmd.Source @AzArgs 2>&1
        $rc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    if ($rc -ne 0) {
        [Console]::Error.WriteLine(($out | Out-String).Trim())
        Write-Die "az $($AzArgs[0]) failed with exit code $rc"
    }
    $text = ($out | Out-String).Trim()
    if ([string]::IsNullOrEmpty($text)) { return $null }
    return ($text | ConvertFrom-Json)
}

$signingAssignments = $null
$vaultAssignments = $null
$vaultProps = $null

if (-not [string]::IsNullOrWhiteSpace($OfflineJsonDir)) {
    if (-not (Test-Path -LiteralPath $OfflineJsonDir -PathType Container)) {
        Write-Die "OfflineJsonDir not found: $OfflineJsonDir"
    }
    $rgFile = Join-Path $OfflineJsonDir 'signing-rg-assignments.json'
    if (-not (Test-Path -LiteralPath $rgFile -PathType Leaf)) {
        Write-Die "missing $rgFile"
    }
    $signingAssignments = @(([System.IO.File]::ReadAllText($rgFile, [System.Text.Encoding]::UTF8) | ConvertFrom-Json))
    if (-not $SkipKeyVault) {
        $kvAssignFile = Join-Path $OfflineJsonDir 'vault-assignments.json'
        $kvPropsFile = Join-Path $OfflineJsonDir 'vault-properties.json'
        if (-not (Test-Path -LiteralPath $kvAssignFile -PathType Leaf)) { Write-Die "missing $kvAssignFile" }
        if (-not (Test-Path -LiteralPath $kvPropsFile -PathType Leaf)) { Write-Die "missing $kvPropsFile" }
        $vaultAssignments = @(([System.IO.File]::ReadAllText($kvAssignFile, [System.Text.Encoding]::UTF8) | ConvertFrom-Json))
        $vaultProps = [System.IO.File]::ReadAllText($kvPropsFile, [System.Text.Encoding]::UTF8) | ConvertFrom-Json
    }
} else {
    # Query subscription-wide assignments with inheritance once so both ancestor roles (management
    # group / subscription) and child-resource roles (e.g. certificate profile or vault secret) are
    # included; --scope alone only walks upward and misses child scopes.
    $allAssignments = @(Invoke-AzReadJson -AzArgs @('role', 'assignment', 'list', '--all', '--include-inherited', '--output', 'json'))
    $signingAssignments = @(Select-AssignmentsReachingScope -Assignments $allAssignments -TargetScope $rgScope)
    if (-not $SkipKeyVault) {
        $vaultAssignments = @(Select-AssignmentsReachingScope -Assignments $allAssignments -TargetScope $kvScope)
        $vaultProps = Invoke-AzReadJson -AzArgs @('resource', 'show', '--ids', $kvScope, '--output', 'json')
    }
}

$result = Test-SigningRbacAllowlist `
    -SigningRgAssignments $signingAssignments `
    -VaultAssignments $vaultAssignments `
    -VaultProperties $vaultProps `
    -Allowlist $allowlist `
    -SkipKeyVault:$SkipKeyVault

Write-Output "wren-audit-rbac: checked $($result.CheckedSigningAssignments) signing-RG assignment(s) and $($result.CheckedVaultAssignments) Key Vault assignment(s)"
if (-not $result.Passed) {
    foreach ($f in $result.Findings) {
        [Console]::Error.WriteLine("wren-audit-rbac: FAIL: $f")
    }
    exit 1
}

Write-Output 'wren-audit-rbac: PASS (all role assignments allowlisted and Key Vault posture verified)'
exit 0
