# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Shared helpers for Step 11 release-control audits (design sections 8.1, 8.6 and 12 step 11):
    - Azure RBAC role-assignment and Key Vault posture audit (read-only)
    - Post-release Artifact Signing SignTransactions count and Key Vault SecretGet log check

  No subscription, resource group, account, profile, vault, storage account, or principal ID is
  hardcoded anywhere in this repository. All identifiers come from operator-supplied parameters or
  an external allowlist JSON file at run time.
#>

Set-StrictMode -Version Latest

function ConvertTo-NormalizedScope {
    param([AllowEmptyString()][string]$Scope)
    if ([string]::IsNullOrWhiteSpace($Scope)) { return '' }
    return $Scope.Trim().TrimEnd('/').ToLowerInvariant()
}

function ConvertTo-NormalizedGuid {
    param([AllowEmptyString()][string]$Value)
    if ([string]::IsNullOrWhiteSpace($Value)) { return '' }
    return $Value.Trim().ToLowerInvariant()
}

function Test-ValidAzureResourceScope {
    param([AllowEmptyString()][string]$Scope)
    if ([string]::IsNullOrWhiteSpace($Scope)) { return $false }
    $norm = ConvertTo-NormalizedScope -Scope $Scope
    return ($norm -cmatch '^/subscriptions/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/resourcegroups/[^/]+(?:/providers/.+)?\z')
}

function Select-AssignmentsReachingScope {
    <#
    .SYNOPSIS
      Filters a subscription-wide role assignment list to every assignment that reaches TargetScope:
      management-group or root inherited assignments, direct/ancestor scopes (e.g. subscription or
      parent resource group), and descendant child-resource scopes (e.g. a certificate profile
      under a signing resource group or a secret under a Key Vault).
    #>
    param(
        [AllowNull()][object[]]$Assignments,
        [Parameter(Mandatory = $true)][string]$TargetScope
    )
    if ($null -eq $Assignments) { return @() }
    $target = ConvertTo-NormalizedScope -Scope $TargetScope
    if ([string]::IsNullOrWhiteSpace($target)) { return @() }
    $out = New-Object System.Collections.Generic.List[object]
    foreach ($a in @($Assignments)) {
        if ($null -eq $a) { continue }
        $s = ConvertTo-NormalizedScope -Scope ([string](Get-ObjectPropertyValue -Object $a -Name 'scope'))
        if ([string]::IsNullOrWhiteSpace($s)) {
            # Keep malformed records so Test-SigningRbacAllowlist flags them rather than hiding them.
            $out.Add($a)
            continue
        }
        $reaches = $false
        if ($s -eq '/' -or $s -like '/providers/microsoft.management/managementgroups/*') {
            $reaches = $true
        } elseif ($s -eq $target -or $target.StartsWith($s + '/', [System.StringComparison]::Ordinal) -or $s.StartsWith($target + '/', [System.StringComparison]::Ordinal)) {
            $reaches = $true
        }
        if ($reaches) { $out.Add($a) }
    }
    return @($out.ToArray())
}

function Get-ObjectPropertyValue {
    param(
        [Parameter(Mandatory = $false)]$Object,
        [Parameter(Mandatory = $true)][string]$Name
    )
    if ($null -eq $Object) { return $null }
    if ($Object -is [System.Collections.IDictionary]) {
        foreach ($k in $Object.Keys) {
            if ([string]::Equals([string]$k, $Name, [System.StringComparison]::OrdinalIgnoreCase)) {
                return $Object[$k]
            }
        }
        return $null
    }
    $prop = $Object.PSObject.Properties | Where-Object {
        [string]::Equals($_.Name, $Name, [System.StringComparison]::OrdinalIgnoreCase)
    } | Select-Object -First 1
    if ($null -eq $prop) { return $null }
    return $prop.Value
}

function Get-AssignmentKey {
    param($Assignment)
    $pidVal = ConvertTo-NormalizedGuid -Value ([string](Get-ObjectPropertyValue -Object $Assignment -Name 'principalId'))
    $roleVal = ([string](Get-ObjectPropertyValue -Object $Assignment -Name 'roleDefinitionName')).Trim()
    $scopeVal = ConvertTo-NormalizedScope -Scope ([string](Get-ObjectPropertyValue -Object $Assignment -Name 'scope'))
    if ([string]::IsNullOrWhiteSpace($pidVal) -or [string]::IsNullOrWhiteSpace($roleVal) -or [string]::IsNullOrWhiteSpace($scopeVal)) {
        return $null
    }
    return "$pidVal|$roleVal|$scopeVal"
}

function Test-SigningRbacAllowlist {
    param(
        [AllowNull()][object[]]$SigningRgAssignments,
        [AllowNull()][object[]]$VaultAssignments,
        [AllowNull()]$VaultProperties,
        [Parameter(Mandatory = $true)]$Allowlist,
        [switch]$SkipKeyVault
    )
    $findings = New-Object System.Collections.Generic.List[string]
    $checkedSigning = 0
    $checkedVault = 0

    $rgScope = [string](Get-ObjectPropertyValue -Object $Allowlist -Name 'signingResourceGroupScope')
    if (-not (Test-ValidAzureResourceScope -Scope $rgScope)) {
        $findings.Add('allowlist signingResourceGroupScope is missing or not a valid Azure resource group scope')
    }
    if (-not $SkipKeyVault) {
        $kvScope = [string](Get-ObjectPropertyValue -Object $Allowlist -Name 'keyVaultScope')
        if (-not (Test-ValidAzureResourceScope -Scope $kvScope)) {
            $findings.Add('allowlist keyVaultScope is missing or not a valid Azure Key Vault scope')
        }
    }

    $forbidden = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    $rawForbidden = Get-ObjectPropertyValue -Object $Allowlist -Name 'forbiddenPrincipals'
    if ($null -ne $rawForbidden) {
        foreach ($fp in @($rawForbidden)) {
            $n = ConvertTo-NormalizedGuid -Value ([string]$fp)
            if (-not [string]::IsNullOrWhiteSpace($n)) { [void]$forbidden.Add($n) }
        }
    }

    $allowedRg = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::Ordinal)
    $rawAllowedRg = Get-ObjectPropertyValue -Object $Allowlist -Name 'allowedSigningRgAssignments'
    if ($null -eq $rawAllowedRg) {
        $findings.Add('allowlist is missing allowedSigningRgAssignments')
    } else {
        foreach ($item in @($rawAllowedRg)) {
            $k = Get-AssignmentKey -Assignment $item
            if ($null -eq $k) {
                $findings.Add('allowlist contains a malformed entry in allowedSigningRgAssignments')
            } else {
                [void]$allowedRg.Add($k)
            }
        }
    }

    if ($null -eq $SigningRgAssignments) {
        $findings.Add('signing resource group role assignment list was null (query did not succeed)')
    } else {
        foreach ($a in @($SigningRgAssignments)) {
            if ($null -eq $a) { continue }
            $checkedSigning++
            $pidVal = ConvertTo-NormalizedGuid -Value ([string](Get-ObjectPropertyValue -Object $a -Name 'principalId'))
            $roleVal = ([string](Get-ObjectPropertyValue -Object $a -Name 'roleDefinitionName')).Trim()
            $scopeVal = ConvertTo-NormalizedScope -Scope ([string](Get-ObjectPropertyValue -Object $a -Name 'scope'))
            $k = Get-AssignmentKey -Assignment $a
            if ($null -eq $k) {
                $findings.Add('signing resource group contains an assignment with missing principalId, roleDefinitionName, or scope')
                continue
            }
            if ($forbidden.Contains($pidVal)) {
                $findings.Add("forbidden principal $pidVal holds '$roleVal' reaching signing resource group (scope: $scopeVal)")
                continue
            }
            if (-not $allowedRg.Contains($k)) {
                $findings.Add("unexpected signing resource group assignment: principal=$pidVal role='$roleVal' scope=$scopeVal")
            }
        }
    }

    if (-not $SkipKeyVault) {
        $allowedKv = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::Ordinal)
        $rawAllowedKv = Get-ObjectPropertyValue -Object $Allowlist -Name 'allowedVaultAssignments'
        if ($null -eq $rawAllowedKv) {
            $findings.Add('allowlist is missing allowedVaultAssignments')
        } else {
            foreach ($item in @($rawAllowedKv)) {
                $k = Get-AssignmentKey -Assignment $item
                if ($null -eq $k) {
                    $findings.Add('allowlist contains a malformed entry in allowedVaultAssignments')
                } else {
                    [void]$allowedKv.Add($k)
                }
            }
        }

        if ($null -eq $VaultAssignments) {
            $findings.Add('key vault role assignment list was null (query did not succeed)')
        } else {
            foreach ($a in @($VaultAssignments)) {
                if ($null -eq $a) { continue }
                $checkedVault++
                $pidVal = ConvertTo-NormalizedGuid -Value ([string](Get-ObjectPropertyValue -Object $a -Name 'principalId'))
                $roleVal = ([string](Get-ObjectPropertyValue -Object $a -Name 'roleDefinitionName')).Trim()
                $scopeVal = ConvertTo-NormalizedScope -Scope ([string](Get-ObjectPropertyValue -Object $a -Name 'scope'))
                $k = Get-AssignmentKey -Assignment $a
                if ($null -eq $k) {
                    $findings.Add('key vault contains an assignment with missing principalId, roleDefinitionName, or scope')
                    continue
                }
                if ($forbidden.Contains($pidVal)) {
                    $findings.Add("forbidden principal $pidVal holds '$roleVal' reaching key vault (scope: $scopeVal)")
                    continue
                }
                if (-not $allowedKv.Contains($k)) {
                    $findings.Add("unexpected key vault assignment: principal=$pidVal role='$roleVal' scope=$scopeVal")
                }
            }
        }

        if ($null -eq $VaultProperties) {
            $findings.Add('key vault properties were null (could not verify RBAC, purge protection, soft delete, or firewall)')
        } else {
            $props = Get-ObjectPropertyValue -Object $VaultProperties -Name 'properties'
            if ($null -eq $props) { $props = $VaultProperties }
            $rbacOn = Get-ObjectPropertyValue -Object $props -Name 'enableRbacAuthorization'
            $purgeOn = Get-ObjectPropertyValue -Object $props -Name 'enablePurgeProtection'
            $softOn = Get-ObjectPropertyValue -Object $props -Name 'enableSoftDelete'
            if ($rbacOn -ne $true) {
                $findings.Add('key vault does not have enableRbacAuthorization=true (access policies are not allowed)')
            }
            if ($purgeOn -ne $true) {
                $findings.Add('key vault does not have enablePurgeProtection=true')
            }
            if ($softOn -ne $true) {
                $findings.Add('key vault does not have enableSoftDelete=true')
            }
            $reqDenyRaw = Get-ObjectPropertyValue -Object $Allowlist -Name 'requireKeyVaultFirewallDeny'
            $reqDeny = if ($null -eq $reqDenyRaw) { $true } else { [bool]$reqDenyRaw }
            if ($reqDeny) {
                $netAcls = Get-ObjectPropertyValue -Object $props -Name 'networkAcls'
                $defAct = [string](Get-ObjectPropertyValue -Object $netAcls -Name 'defaultAction')
                if (-not [string]::Equals($defAct, 'Deny', [System.StringComparison]::OrdinalIgnoreCase)) {
                    $findings.Add("key vault networkAcls.defaultAction is '$defAct', expected 'Deny'")
                }
            }
        }
    }

    return @{
        Passed                    = ($findings.Count -eq 0)
        Findings                  = @($findings.ToArray())
        CheckedSigningAssignments = $checkedSigning
        CheckedVaultAssignments   = $checkedVault
    }
}

function ConvertTo-UtcDateTime {
    param([Parameter(Mandatory = $true)][string]$Text)
    $styles = [System.Globalization.DateTimeStyles]::AssumeUniversal -bor
              [System.Globalization.DateTimeStyles]::AdjustToUniversal
    $dt = [datetime]::MinValue
    if (-not [datetime]::TryParse($Text, [System.Globalization.CultureInfo]::InvariantCulture, $styles, [ref]$dt)) {
        throw "invalid UTC timestamp: '$Text'"
    }
    return [datetime]::SpecifyKind($dt.ToUniversalTime(), [System.DateTimeKind]::Utc)
}

function Read-DiagnosticLogRecords {
    param([Parameter(Mandatory = $true)][string]$Path)
    $raw = [System.IO.File]::ReadAllText($Path, [System.Text.Encoding]::UTF8)
    $records = New-Object System.Collections.Generic.List[object]
    $trimmed = $raw.Trim()
    if ([string]::IsNullOrEmpty($trimmed)) {
        return @()
    }

    # Try parsing whole document first (handles Azure Monitor {"records": [...]} blobs and JSON arrays).
    $parsedWhole = $false
    try {
        $doc = $trimmed | ConvertFrom-Json
        $recField = Get-ObjectPropertyValue -Object $doc -Name 'records'
        if ($null -ne $recField) {
            foreach ($r in @($recField)) { $records.Add($r) }
        } elseif ($doc -is [System.Array]) {
            foreach ($r in $doc) { $records.Add($r) }
        } else {
            $records.Add($doc)
        }
        $parsedWhole = $true
    } catch {
        $parsedWhole = $false
    }

    if (-not $parsedWhole) {
        # Fall back to JSON Lines (one record or {"records":[...]} object per line).
        $lines = [System.IO.File]::ReadAllLines($Path, [System.Text.Encoding]::UTF8)
        $lineNo = 0
        foreach ($line in $lines) {
            $lineNo++
            $t = $line.Trim()
            if ([string]::IsNullOrEmpty($t)) { continue }
            try {
                $obj = $t | ConvertFrom-Json
            } catch {
                throw "malformed JSON in $Path at line ${lineNo}: $($_.Exception.Message)"
            }
            $recField = Get-ObjectPropertyValue -Object $obj -Name 'records'
            if ($null -ne $recField) {
                foreach ($r in @($recField)) { $records.Add($r) }
            } else {
                $records.Add($obj)
            }
        }
    }
    return @($records.ToArray())
}

function Get-RecordCallerOid {
    param($Record)
    $ident = Get-ObjectPropertyValue -Object $Record -Name 'identity'
    if ($null -ne $ident) {
        $claim = Get-ObjectPropertyValue -Object $ident -Name 'claim'
        if ($null -ne $claim) {
            $oid = Get-ObjectPropertyValue -Object $claim -Name 'oid'
            if (-not [string]::IsNullOrWhiteSpace([string]$oid)) { return (ConvertTo-NormalizedGuid -Value ([string]$oid)) }
            $oidUri = Get-ObjectPropertyValue -Object $claim -Name 'http://schemas.microsoft.com/identity/claims/objectidentifier'
            if (-not [string]::IsNullOrWhiteSpace([string]$oidUri)) { return (ConvertTo-NormalizedGuid -Value ([string]$oidUri)) }
        }
        $oidDirect = Get-ObjectPropertyValue -Object $ident -Name 'objectId'
        if (-not [string]::IsNullOrWhiteSpace([string]$oidDirect)) { return (ConvertTo-NormalizedGuid -Value ([string]$oidDirect)) }
    }
    $identDetails = Get-ObjectPropertyValue -Object $Record -Name 'identityDetails'
    if ($null -ne $identDetails) {
        foreach ($k in @('service Principal Oid', 'servicePrincipalOid', 'objectId', 'oid')) {
            $v = Get-ObjectPropertyValue -Object $identDetails -Name $k
            if (-not [string]::IsNullOrWhiteSpace([string]$v)) { return (ConvertTo-NormalizedGuid -Value ([string]$v)) }
        }
    }
    $props = Get-ObjectPropertyValue -Object $Record -Name 'properties'
    if ($null -ne $props) {
        $pOid = Get-ObjectPropertyValue -Object $props -Name 'callerObjectId'
        if (-not [string]::IsNullOrWhiteSpace([string]$pOid)) { return (ConvertTo-NormalizedGuid -Value ([string]$pOid)) }
    }
    return ''
}

function Get-SignTransactionDetails {
    param($Record)
    $resType = ([string](Get-ObjectPropertyValue -Object $Record -Name 'resultType')).Trim()
    $resSig = ([string](Get-ObjectPropertyValue -Object $Record -Name 'resultSignature')).Trim()
    $topStatus = ([string](Get-ObjectPropertyValue -Object $Record -Name 'status')).Trim()
    $nestedStatus = ''
    $fileHash = ''
    $props = Get-ObjectPropertyValue -Object $Record -Name 'properties'
    if ($null -ne $props) {
        $signOp = Get-ObjectPropertyValue -Object $props -Name 'SignOperation'
        if ($null -ne $signOp) {
            $signSt = Get-ObjectPropertyValue -Object $signOp -Name 'SignStatus'
            if ($null -ne $signSt) {
                $nestedStatus = ([string](Get-ObjectPropertyValue -Object $signSt -Name 'Status')).Trim()
            }
            $signReq = Get-ObjectPropertyValue -Object $signOp -Name 'SignRequest'
            if ($null -ne $signReq) {
                $fileHash = ([string](Get-ObjectPropertyValue -Object $signReq -Name 'FileHashList')).Trim()
            }
        }
    }
    $effective = if ($resType) { $resType } elseif ($topStatus) { $topStatus } elseif ($nestedStatus) { $nestedStatus } else { $resSig }
    $ok = ($effective -match '^(?i)(Succeeded|Success|OK|200)$')
    if ($ok -and -not [string]::IsNullOrWhiteSpace($nestedStatus) -and $nestedStatus -notmatch '^(?i)(Succeeded|Success|OK|200)$') {
        $ok = $false
        $effective = $nestedStatus
    }
    return @{
        Result    = $effective
        Succeeded = $ok
        FileHash  = $fileHash
    }
}

function Get-SecretNameFromAuditRecord {
    param($Record)
    $props = Get-ObjectPropertyValue -Object $Record -Name 'properties'
    if ($null -eq $props) { return '' }
    $sn = [string](Get-ObjectPropertyValue -Object $props -Name 'secretName')
    if (-not [string]::IsNullOrWhiteSpace($sn)) { return $sn.Trim() }
    $idUrl = [string](Get-ObjectPropertyValue -Object $props -Name 'id')
    if ($idUrl -match '/secrets/([^/?#]+)') {
        return $Matches[1]
    }
    return ''
}

function Test-SignTransactionsWindow {
    param(
        [Parameter(Mandatory = $true)][AllowEmptyCollection()][string[]]$LogFiles,
        [Parameter(Mandatory = $true)][datetime]$SinceUtc,
        [Parameter(Mandatory = $true)][datetime]$UntilUtc,
        [int]$ExpectedSignCount = 3,
        [string]$ExpectedSignerObjectId = '',
        [string]$NotarySecretName = '',
        [int]$MaxSecretReads = -1
    )
    $findings = New-Object System.Collections.Generic.List[string]
    $signEvents = New-Object System.Collections.Generic.List[object]
    $secretReads = New-Object System.Collections.Generic.List[object]

    $since = [datetime]::SpecifyKind($SinceUtc.ToUniversalTime(), [System.DateTimeKind]::Utc)
    $until = [datetime]::SpecifyKind($UntilUtc.ToUniversalTime(), [System.DateTimeKind]::Utc)
    if ($until -lt $since) {
        $findings.Add('UntilUtc must be greater than or equal to SinceUtc')
        return @{
            Passed          = $false
            Findings        = @($findings.ToArray())
            SignSucceeded   = 0
            SignFailed      = 0
            SignEvents      = @()
            SecretReads     = @()
            RecordsScanned  = 0
        }
    }
    if ($ExpectedSignCount -lt 0) {
        $findings.Add('ExpectedSignCount must be non-negative')
    }
    if ($null -eq $LogFiles -or $LogFiles.Count -eq 0) {
        $findings.Add('no diagnostic log files were provided (fail-closed: logs are required)')
        return @{
            Passed          = $false
            Findings        = @($findings.ToArray())
            SignSucceeded   = 0
            SignFailed      = 0
            SignEvents      = @()
            SecretReads     = @()
            RecordsScanned  = 0
        }
    }

    $expectedOid = ConvertTo-NormalizedGuid -Value $ExpectedSignerObjectId
    $signSucceeded = 0
    $signFailed = 0
    $recordsScanned = 0

    foreach ($file in $LogFiles) {
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
            $findings.Add("log file does not exist: $file")
            continue
        }
        try {
            $recs = Read-DiagnosticLogRecords -Path $file
        } catch {
            $findings.Add($_.Exception.Message)
            continue
        }
        foreach ($r in $recs) {
            $recordsScanned++
            $timeRaw = [string](Get-ObjectPropertyValue -Object $r -Name 'time')
            if ([string]::IsNullOrWhiteSpace($timeRaw)) {
                $timeRaw = [string](Get-ObjectPropertyValue -Object $r -Name 'TimeGenerated')
            }
            if ([string]::IsNullOrWhiteSpace($timeRaw)) {
                $findings.Add("record in $(Split-Path -Leaf $file) is missing time/TimeGenerated")
                continue
            }
            try {
                $ts = ConvertTo-UtcDateTime -Text $timeRaw
            } catch {
                $findings.Add("record in $(Split-Path -Leaf $file) has $($_.Exception.Message)")
                continue
            }
            if ($ts -lt $since -or $ts -gt $until) { continue }

            $cat = ([string](Get-ObjectPropertyValue -Object $r -Name 'category')).Trim()
            $op = ([string](Get-ObjectPropertyValue -Object $r -Name 'operationName')).Trim()
            $resType = ([string](Get-ObjectPropertyValue -Object $r -Name 'resultType')).Trim()
            $resSig = ([string](Get-ObjectPropertyValue -Object $r -Name 'resultSignature')).Trim()
            $callerOid = Get-RecordCallerOid -Record $r

            if ([string]::Equals($cat, 'SignTransactions', [System.StringComparison]::OrdinalIgnoreCase)) {
                $st = Get-SignTransactionDetails -Record $r
                $ok = $st.Succeeded
                $ev = @{
                    TimeUtc   = $ts.ToString('yyyy-MM-ddTHH:mm:ssZ')
                    Operation = $op
                    Result    = $st.Result
                    CallerOid = $callerOid
                    FileHash  = $st.FileHash
                    Succeeded = $ok
                }
                $signEvents.Add($ev)
                if ($ok) {
                    $signSucceeded++
                } else {
                    $signFailed++
                    $findings.Add("failed SignTransactions event at $($ev.TimeUtc) (result=$($ev.Result), caller=$callerOid)")
                }
                if (-not [string]::IsNullOrWhiteSpace($expectedOid) -and
                    -not [string]::Equals($callerOid, $expectedOid, [System.StringComparison]::OrdinalIgnoreCase)) {
                    $findings.Add("unexpected SignTransactions caller '$callerOid' at $($ev.TimeUtc) (expected '$expectedOid')")
                }
            }
            elseif ([string]::Equals($cat, 'AuditEvent', [System.StringComparison]::OrdinalIgnoreCase) -and
                    $op -match '^(?i)SecretGet$') {
                $secName = Get-SecretNameFromAuditRecord -Record $r
                if ([string]::IsNullOrWhiteSpace($NotarySecretName) -or
                    [string]::Equals($secName, $NotarySecretName, [System.StringComparison]::OrdinalIgnoreCase)) {
                    $secretReads.Add(@{
                        TimeUtc    = $ts.ToString('yyyy-MM-ddTHH:mm:ssZ')
                        SecretName = $secName
                        Result     = if ($resType) { $resType } else { $resSig }
                        CallerOid  = $callerOid
                    })
                }
            }
        }
    }

    if ($signSucceeded -ne $ExpectedSignCount) {
        $findings.Add("SignTransactions succeeded count is $signSucceeded, expected $ExpectedSignCount (halt next release until reviewed)")
    }
    if ($MaxSecretReads -ge 0 -and $secretReads.Count -gt $MaxSecretReads) {
        $findings.Add("Key Vault SecretGet read count is $($secretReads.Count), exceeds MaxSecretReads=$MaxSecretReads (halt next release until reviewed)")
    }

    return @{
        Passed         = ($findings.Count -eq 0)
        Findings       = @($findings.ToArray())
        SignSucceeded  = $signSucceeded
        SignFailed     = $signFailed
        SignEvents     = @($signEvents.ToArray())
        SecretReads    = @($secretReads.ToArray())
        RecordsScanned = $recordsScanned
    }
}
