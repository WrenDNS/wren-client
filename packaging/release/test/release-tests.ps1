# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Offline tests of packaging/release/ scripts (design sections 8.1, 8.6 and 12 step 11).

.DESCRIPTION
  Runs with no Azure credentials and no network calls under both Windows PowerShell 5.1 and
  PowerShell 7. Checks:
    R01  PowerShell AST syntax of every packaging/release/*.ps1 script
    R02  Static security checks (read-only Azure CLI only, no hardcoded tenant/subscription/token)
    R03  Test-SigningRbacAllowlist unit tests (exact match, drift, inherited, forbidden, vault posture)
    R04  Test-SignTransactionsWindow unit tests (exact 3, extra 4th, fewer, failed, wrong caller,
         SecretGet tracking, window boundaries, malformed JSON, empty log list)
    R05  CLI end-to-end tests of audit-signing-rbac.ps1 and check-sign-transactions.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$RelDir = Split-Path -Parent $PSScriptRoot
$LibRel = Join-Path $RelDir 'lib-release.ps1'
$AuditPs1 = Join-Path $RelDir 'audit-signing-rbac.ps1'
$LogPs1 = Join-Path $RelDir 'check-sign-transactions.ps1'
. $LibRel

$script:Total = 0
$script:Failed = 0
$script:FailList = New-Object System.Collections.Generic.List[string]

function Pass {
    param([string]$Group, [string]$Message)
    $script:Total++
    Write-Output "PASS ${Group}: $Message"
}

function Fail {
    param([string]$Group, [string]$Message)
    $script:Total++
    $script:Failed++
    $script:FailList.Add("${Group}: $Message")
    Write-Output "FAIL ${Group}: $Message"
}

function Write-Utf8NoBom {
    param([string]$Path, [AllowEmptyString()][string]$Content)
    $enc = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $enc)
}

function Get-PsExe {
    if ($PSVersionTable.PSEdition -eq 'Core') {
        $p = (Get-Process -Id $PID).Path
        if ($p) { return $p }
        return 'pwsh'
    }
    return (Join-Path $PSHOME 'powershell.exe')
}
$PsExe = Get-PsExe

function Invoke-PsFile {
    param([string]$ScriptPath, [string[]]$ScriptArgs)
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $PsExe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $ScriptPath @ScriptArgs 2>&1
        $rc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    return @{ ExitCode = $rc; Output = ($out | Out-String) }
}

$Work = Join-Path ([System.IO.Path]::GetTempPath()) ('wren-release-tests-' + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Work | Out-Null

try {
    # --- R01: AST parse ---
    $scripts = @(Get-ChildItem -LiteralPath $RelDir -Recurse -File -Filter '*.ps1' | Sort-Object FullName)
    foreach ($s in $scripts) {
        $tokens = $null
        $errors = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile($s.FullName, [ref]$tokens, [ref]$errors)
        if ($errors -and $errors.Count -gt 0) {
            Fail 'R01' "$($s.Name) parse errors: $($errors[0].Message)"
        } else {
            Pass 'R01' "AST syntax ok: $($s.Name)"
        }
    }

    # --- R02: Static security checks (code without comments) ---
    foreach ($s in @($LibRel, $AuditPs1, $LogPs1)) {
        $raw = [System.IO.File]::ReadAllText($s)
        $toks = $null
        $errs = $null
        [void][System.Management.Automation.Language.Parser]::ParseInput($raw, [ref]$toks, [ref]$errs)
        $codeOnly = (@($toks | Where-Object { $_.Kind -ne [System.Management.Automation.Language.TokenKind]::Comment } | ForEach-Object { $_.Text }) -join ' ')
        $leaf = Split-Path -Leaf $s
        if ($codeOnly -match '(?i)(Set-Az|New-Az|Remove-Az|Update-Az|set-policy|delete-policy|\b(assignment|blob|secret|vault|group|role)\b[^;\r\n]{0,40}\b(create|delete|update|upload|purge|set)\b)') {
            Fail 'R02' "$leaf contains a mutating Azure command in code"
        } else {
            Pass 'R02' "$leaf has no mutating Azure command"
        }
        if ($codeOnly -match '(?i)AccessToken|codesigning\.azure\.net') {
            Fail 'R02' "$leaf contains AccessToken or hardcoded codesigning URL"
        } else {
            Pass 'R02' "$leaf has no AccessToken or hardcoded signing endpoint"
        }
    }

    # --- R03: Test-SigningRbacAllowlist unit tests ---
    $sub = '00000000-0000-0000-0000-000000000001'
    $subScope = "/subscriptions/$sub"
    $rgScope = "$subScope/resourceGroups/example-signing-rg"
    $profScope = "$rgScope/providers/Microsoft.CodeSigning/codeSigningAccounts/example-acct/certificateProfiles/example-profile"
    $kvScope = "$subScope/resourceGroups/example-vault-rg/providers/Microsoft.KeyVault/vaults/example-vault"
    $secScope = "$kvScope/secrets/example-notary"

    $ownerPid = '11111111-1111-1111-1111-111111111111'
    $signerPid = '22222222-2222-2222-2222-222222222222'
    $notaryPid = '33333333-3333-3333-3333-333333333333'
    $cloudPid = '44444444-4444-4444-4444-444444444444'
    $strayPid = '55555555-5555-5555-5555-555555555555'

    $allowlist = @{
        signingResourceGroupScope   = $rgScope
        keyVaultScope               = $kvScope
        requireKeyVaultFirewallDeny = $true
        allowedSigningRgAssignments = @(
            @{ principalId = $ownerPid; roleDefinitionName = 'Owner'; scope = $subScope },
            @{ principalId = $signerPid; roleDefinitionName = 'Artifact Signing Certificate Profile Signer'; scope = $profScope }
        )
        allowedVaultAssignments     = @(
            @{ principalId = $ownerPid; roleDefinitionName = 'Owner'; scope = $subScope },
            @{ principalId = $notaryPid; roleDefinitionName = 'Key Vault Secrets User'; scope = $secScope }
        )
        forbiddenPrincipals         = @($cloudPid)
    }

    $goodRg = @(
        @{ principalId = $ownerPid.ToUpperInvariant(); roleDefinitionName = 'Owner'; scope = $subScope.ToUpperInvariant() },
        @{ principalId = $signerPid; roleDefinitionName = 'Artifact Signing Certificate Profile Signer'; scope = $profScope }
    )
    $goodKv = @(
        @{ principalId = $ownerPid; roleDefinitionName = 'Owner'; scope = $subScope },
        @{ principalId = $notaryPid; roleDefinitionName = 'Key Vault Secrets User'; scope = $secScope }
    )
    $goodVaultProps = @{
        properties = @{
            enableRbacAuthorization = $true
            enablePurgeProtection   = $true
            enableSoftDelete        = $true
            networkAcls             = @{ defaultAction = 'Deny' }
        }
    }

    $rGood = Test-SigningRbacAllowlist -SigningRgAssignments $goodRg -VaultAssignments $goodKv -VaultProperties $goodVaultProps -Allowlist $allowlist
    if ($rGood.Passed -and $rGood.CheckedSigningAssignments -eq 2 -and $rGood.CheckedVaultAssignments -eq 2) {
        Pass 'R03' 'exact allowlisted assignments and hardened Key Vault pass'
    } else {
        Fail 'R03' "expected pass, got findings: $($rGood.Findings -join '; ')"
    }

    $mgAssign = @{ principalId = $ownerPid; roleDefinitionName = 'Owner'; scope = '/providers/Microsoft.Management/managementGroups/ExampleMg' }
    $otherRgAssign = @{ principalId = $strayPid; roleDefinitionName = 'Contributor'; scope = "$subScope/resourceGroups/unrelated-rg" }
    $subWide = @($mgAssign, $goodRg[0], $goodRg[1], $goodKv[1], $otherRgAssign)
    $filteredRg = @(Select-AssignmentsReachingScope -Assignments $subWide -TargetScope $rgScope)
    $filteredKv = @(Select-AssignmentsReachingScope -Assignments $subWide -TargetScope $kvScope)
    if ($filteredRg.Count -eq 3 -and $filteredKv.Count -eq 3 -and
        -not ($filteredRg | Where-Object { $_.principalId -eq $strayPid }) -and
        ($filteredRg | Where-Object { $_.scope -eq $profScope })) {
        Pass 'R03' 'Select-AssignmentsReachingScope keeps MG, subscription, and child-resource scopes while excluding sibling RGs'
    } else {
        Fail 'R03' "Select-AssignmentsReachingScope returned rg=$($filteredRg.Count) kv=$($filteredKv.Count)"
    }

    $extraRg = $goodRg + @(@{ principalId = $strayPid; roleDefinitionName = 'Contributor'; scope = $rgScope })
    $rExtra = Test-SigningRbacAllowlist -SigningRgAssignments $extraRg -VaultAssignments $goodKv -VaultProperties $goodVaultProps -Allowlist $allowlist
    if (-not $rExtra.Passed -and ($rExtra.Findings -join ' ') -match 'unexpected signing resource group assignment') {
        Pass 'R03' 'unexpected signing RG assignment is rejected'
    } else {
        Fail 'R03' 'failed to reject unexpected signing RG assignment'
    }

    $cloudRg = $goodRg + @(@{ principalId = $cloudPid; roleDefinitionName = 'Reader'; scope = $subScope })
    $rCloud = Test-SigningRbacAllowlist -SigningRgAssignments $cloudRg -VaultAssignments $goodKv -VaultProperties $goodVaultProps -Allowlist $allowlist
    if (-not $rCloud.Passed -and ($rCloud.Findings -join ' ') -match 'forbidden principal') {
        Pass 'R03' 'forbidden cloud deploy principal is rejected'
    } else {
        Fail 'R03' 'failed to reject forbidden cloud principal'
    }

    $extraKv = $goodKv + @(@{ principalId = $strayPid; roleDefinitionName = 'Key Vault Secrets User'; scope = $kvScope })
    $rExtraKv = Test-SigningRbacAllowlist -SigningRgAssignments $goodRg -VaultAssignments $extraKv -VaultProperties $goodVaultProps -Allowlist $allowlist
    if (-not $rExtraKv.Passed -and ($rExtraKv.Findings -join ' ') -match 'unexpected key vault assignment') {
        Pass 'R03' 'unexpected Key Vault assignment is rejected'
    } else {
        Fail 'R03' 'failed to reject unexpected Key Vault assignment'
    }

    $badRbacProps = @{ properties = @{ enableRbacAuthorization = $false; enablePurgeProtection = $true; enableSoftDelete = $true; networkAcls = @{ defaultAction = 'Deny' } } }
    $rBadRbac = Test-SigningRbacAllowlist -SigningRgAssignments $goodRg -VaultAssignments $goodKv -VaultProperties $badRbacProps -Allowlist $allowlist
    if (-not $rBadRbac.Passed -and ($rBadRbac.Findings -join ' ') -match 'enableRbacAuthorization') {
        Pass 'R03' 'Key Vault with access policies (RBAC off) is rejected'
    } else {
        Fail 'R03' 'failed to reject Key Vault without RBAC'
    }

    $badPurgeProps = @{ properties = @{ enableRbacAuthorization = $true; enablePurgeProtection = $false; enableSoftDelete = $true; networkAcls = @{ defaultAction = 'Deny' } } }
    $rBadPurge = Test-SigningRbacAllowlist -SigningRgAssignments $goodRg -VaultAssignments $goodKv -VaultProperties $badPurgeProps -Allowlist $allowlist
    if (-not $rBadPurge.Passed -and ($rBadPurge.Findings -join ' ') -match 'enablePurgeProtection') {
        Pass 'R03' 'Key Vault without purge protection is rejected'
    } else {
        Fail 'R03' 'failed to reject Key Vault without purge protection'
    }

    $badFwProps = @{ properties = @{ enableRbacAuthorization = $true; enablePurgeProtection = $true; enableSoftDelete = $true; networkAcls = @{ defaultAction = 'Allow' } } }
    $rBadFw = Test-SigningRbacAllowlist -SigningRgAssignments $goodRg -VaultAssignments $goodKv -VaultProperties $badFwProps -Allowlist $allowlist
    if (-not $rBadFw.Passed -and ($rBadFw.Findings -join ' ') -match 'defaultAction') {
        Pass 'R03' 'Key Vault with firewall Allow is rejected when requireKeyVaultFirewallDeny=true'
    } else {
        Fail 'R03' 'failed to reject Key Vault firewall Allow'
    }

    $rNullRg = Test-SigningRbacAllowlist -SigningRgAssignments $null -VaultAssignments $goodKv -VaultProperties $goodVaultProps -Allowlist $allowlist
    if (-not $rNullRg.Passed) {
        Pass 'R03' 'null signing RG assignment list fails closed'
    } else {
        Fail 'R03' 'null assignment list should fail closed'
    }

    # --- R04: Test-SignTransactionsWindow unit tests ---
    $logDirGood = Join-Path $Work 'logs-good'
    New-Item -ItemType Directory -Path $logDirGood | Out-Null

    $signBlob = Join-Path $logDirGood 'PT1H-sign.json'
    Write-Utf8NoBom -Path $signBlob -Content (@(
        ('{"time":"2026-12-04T10:00:00Z","category":"SignTransactions","operationName":"Sign","resultType":"Succeeded","identity":{"claim":{"oid":"' + $signerPid + '"}}}'),
        ('{"time":"2026-12-04T12:01:00Z","category":"SignTransactions","operationName":"Sign","resultType":"Succeeded","identity":{"claim":{"oid":"' + $signerPid + '"}}}'),
        ('{"time":"2026-12-04T12:01:05Z","category":"SignTransactions","operationName":"Sign","resultType":"Succeeded","identity":{"claim":{"oid":"' + $signerPid + '"}}}'),
        ('{"time":"2026-12-04T12:01:20Z","category":"SignTransactions","operationName":"Sign","resultType":"Succeeded","identity":{"claim":{"oid":"' + $signerPid + '"}}}')
    ) -join "`n")

    $kvBlob = Join-Path $logDirGood 'PT1H-kv.json'
    Write-Utf8NoBom -Path $kvBlob -Content ('{"records":[{"time":"2026-12-04T12:05:00Z","category":"AuditEvent","operationName":"SecretGet","resultType":"Success","identity":{"claim":{"oid":"' + $notaryPid + '"}},"properties":{"id":"https://example-vault.vault.azure.net/secrets/example-notary/v1"}}]}')

    $since = ConvertTo-UtcDateTime -Text '2026-12-04T12:00:00Z'
    $until = ConvertTo-UtcDateTime -Text '2026-12-04T12:30:00Z'

    $rLogOk = Test-SignTransactionsWindow -LogFiles @($signBlob, $kvBlob) -SinceUtc $since -UntilUtc $until `
        -ExpectedSignCount 3 -ExpectedSignerObjectId $signerPid -NotarySecretName 'example-notary' -MaxSecretReads 1
    if ($rLogOk.Passed -and $rLogOk.SignSucceeded -eq 3 -and $rLogOk.SignFailed -eq 0 -and $rLogOk.SecretReads.Count -eq 1) {
        Pass 'R04' 'exact 3 SignTransactions + 1 SecretGet inside window passes (earlier out-of-window record ignored)'
    } else {
        Fail 'R04' "expected pass, got findings: $($rLogOk.Findings -join '; ')"
    }

    # Real Microsoft Artifact Signing SignTransactions JSON shape: top-level status, nested
    # properties.SignOperation.SignStatus.Status, properties.SignOperation.SignRequest.FileHashList,
    # and identityDetails."service Principal Oid".
    $realSignBlob = Join-Path $Work 'real-sign-transactions.json'
    $h1 = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
    $h2 = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'
    Write-Utf8NoBom -Path $realSignBlob -Content (@(
        ('{"time":"2026-12-04T12:01:00.1234567Z","category":"SignTransactions","operationName":"SignCompleted","status":"Succeeded","identityDetails":{"$id":"1","service Principal Oid":"' + $signerPid + '"},"properties":{"SignOperation":{"SignRequest":{"FileHashList":"' + $h1 + '"},"SignStatus":{"Status":"Succeeded"}}}}'),
        ('{"time":"2026-12-04T12:01:05.1234567Z","category":"SignTransactions","operationName":"SignCompleted","status":"Succeeded","identityDetails":{"$id":"1","service Principal Oid":"' + $signerPid + '"},"properties":{"SignOperation":{"SignRequest":{"FileHashList":"' + $h2 + '"},"SignStatus":{"Status":"Succeeded"}}}}'),
        ('{"time":"2026-12-04T12:01:15.1234567Z","category":"SignTransactions","operationName":"SignCompleted","status":"Succeeded","identityDetails":{"$id":"1","service Principal Oid":"' + $signerPid + '"},"properties":{"SignOperation":{"SignRequest":{"FileHashList":""},"SignStatus":{"Status":"Succeeded"}}}}')
    ) -join "`n")
    $rRealOk = Test-SignTransactionsWindow -LogFiles @($realSignBlob) -SinceUtc $since -UntilUtc $until `
        -ExpectedSignCount 3 -ExpectedSignerObjectId $signerPid
    if ($rRealOk.Passed -and $rRealOk.SignSucceeded -eq 3 -and $rRealOk.SignEvents[0].FileHash -eq $h1 -and $rRealOk.SignEvents[0].CallerOid -eq $signerPid) {
        Pass 'R04' 'real Microsoft Artifact Signing SignTransactions schema (status + identityDetails."service Principal Oid" + FileHashList) passes'
    } else {
        Fail 'R04' "real schema failed: $($rRealOk.Findings -join '; ')"
    }

    $signBlob4 = Join-Path $Work 'sign-4.json'
    Write-Utf8NoBom -Path $signBlob4 -Content (([System.IO.File]::ReadAllText($signBlob)) + "`n" +
        '{"time":"2026-12-04T12:02:00Z","category":"SignTransactions","operationName":"Sign","resultType":"Succeeded","identity":{"claim":{"oid":"' + $signerPid + '"}}}')
    $rLog4 = Test-SignTransactionsWindow -LogFiles @($signBlob4) -SinceUtc $since -UntilUtc $until -ExpectedSignCount 3
    if (-not $rLog4.Passed -and $rLog4.SignSucceeded -eq 4 -and ($rLog4.Findings -join ' ') -match 'expected 3') {
        Pass 'R04' 'extra 4th SignTransactions call fails and halts release'
    } else {
        Fail 'R04' 'failed to reject extra 4th signing transaction'
    }

    $signBlobFail = Join-Path $Work 'sign-fail.json'
    Write-Utf8NoBom -Path $signBlobFail -Content (([System.IO.File]::ReadAllText($signBlob)) + "`n" +
        '{"time":"2026-12-04T12:02:10Z","category":"SignTransactions","operationName":"Sign","resultType":"Failed","identity":{"claim":{"oid":"' + $signerPid + '"}}}')
    $rLogFail = Test-SignTransactionsWindow -LogFiles @($signBlobFail) -SinceUtc $since -UntilUtc $until -ExpectedSignCount 3
    if (-not $rLogFail.Passed -and $rLogFail.SignFailed -eq 1) {
        Pass 'R04' 'failed SignTransactions event is flagged'
    } else {
        Fail 'R04' 'failed to flag failed SignTransactions event'
    }

    $signBlobWrongCaller = Join-Path $Work 'sign-wrong-caller.json'
    Write-Utf8NoBom -Path $signBlobWrongCaller -Content (@(
        ('{"time":"2026-12-04T12:01:00Z","category":"SignTransactions","operationName":"Sign","resultType":"Succeeded","identity":{"claim":{"oid":"' + $signerPid + '"}}}'),
        ('{"time":"2026-12-04T12:01:05Z","category":"SignTransactions","operationName":"Sign","resultType":"Succeeded","identity":{"claim":{"oid":"' + $signerPid + '"}}}'),
        ('{"time":"2026-12-04T12:01:20Z","category":"SignTransactions","operationName":"Sign","resultType":"Succeeded","identity":{"claim":{"oid":"' + $strayPid + '"}}}')
    ) -join "`n")
    $rWrongCaller = Test-SignTransactionsWindow -LogFiles @($signBlobWrongCaller) -SinceUtc $since -UntilUtc $until -ExpectedSignCount 3 -ExpectedSignerObjectId $signerPid
    if (-not $rWrongCaller.Passed -and ($rWrongCaller.Findings -join ' ') -match 'unexpected SignTransactions caller') {
        Pass 'R04' 'unexpected SignTransactions caller object ID is rejected'
    } else {
        Fail 'R04' 'failed to reject unexpected caller OID'
    }

    $rSecOver = Test-SignTransactionsWindow -LogFiles @($signBlob, $kvBlob) -SinceUtc $since -UntilUtc $until `
        -ExpectedSignCount 3 -NotarySecretName 'example-notary' -MaxSecretReads 0
    if (-not $rSecOver.Passed -and ($rSecOver.Findings -join ' ') -match 'exceeds MaxSecretReads') {
        Pass 'R04' 'excess Key Vault SecretGet reads fail when MaxSecretReads exceeded'
    } else {
        Fail 'R04' 'failed to reject excess SecretGet reads'
    }

    $badJson = Join-Path $Work 'bad.json'
    Write-Utf8NoBom -Path $badJson -Content "{not valid json`n"
    $rBadJson = Test-SignTransactionsWindow -LogFiles @($badJson) -SinceUtc $since -UntilUtc $until -ExpectedSignCount 0
    if (-not $rBadJson.Passed -and ($rBadJson.Findings -join ' ') -match 'malformed JSON') {
        Pass 'R04' 'malformed JSON log file fails closed'
    } else {
        Fail 'R04' 'malformed JSON should fail closed'
    }

    $rEmptyLogs = Test-SignTransactionsWindow -LogFiles @() -SinceUtc $since -UntilUtc $until -ExpectedSignCount 0
    if (-not $rEmptyLogs.Passed) {
        Pass 'R04' 'empty log file list fails closed'
    } else {
        Fail 'R04' 'empty log list should fail closed'
    }

    # --- R05: End-to-end CLI runs ---
    $offDir = Join-Path $Work 'offline-rbac'
    New-Item -ItemType Directory -Path $offDir | Out-Null
    $allowFile = Join-Path $Work 'allowlist.json'
    Write-Utf8NoBom -Path $allowFile -Content ($allowlist | ConvertTo-Json -Depth 6)
    Write-Utf8NoBom -Path (Join-Path $offDir 'signing-rg-assignments.json') -Content ($goodRg | ConvertTo-Json -Depth 5)
    Write-Utf8NoBom -Path (Join-Path $offDir 'vault-assignments.json') -Content ($goodKv | ConvertTo-Json -Depth 5)
    Write-Utf8NoBom -Path (Join-Path $offDir 'vault-properties.json') -Content ($goodVaultProps | ConvertTo-Json -Depth 5)

    $cliRbacPass = Invoke-PsFile -ScriptPath $AuditPs1 -ScriptArgs @('-AllowlistPath', $allowFile, '-OfflineJsonDir', $offDir)
    if ($cliRbacPass.ExitCode -eq 0 -and $cliRbacPass.Output -match 'PASS') {
        Pass 'R05' 'audit-signing-rbac.ps1 passes offline fixture (exit 0)'
    } else {
        Fail 'R05' "audit-signing-rbac.ps1 failed: rc=$($cliRbacPass.ExitCode) out=$($cliRbacPass.Output.Trim())"
    }

    Write-Utf8NoBom -Path (Join-Path $offDir 'signing-rg-assignments.json') -Content ($extraRg | ConvertTo-Json -Depth 5)
    $cliRbacFail = Invoke-PsFile -ScriptPath $AuditPs1 -ScriptArgs @('-AllowlistPath', $allowFile, '-OfflineJsonDir', $offDir)
    if ($cliRbacFail.ExitCode -eq 1 -and $cliRbacFail.Output -match 'FAIL:') {
        Pass 'R05' 'audit-signing-rbac.ps1 fails with exit 1 on unexpected assignment'
    } else {
        Fail 'R05' "expected exit 1, got rc=$($cliRbacFail.ExitCode) out=$($cliRbacFail.Output.Trim())"
    }

    $cliRbacMissing = Invoke-PsFile -ScriptPath $AuditPs1 -ScriptArgs @('-AllowlistPath', (Join-Path $Work 'nope.json'))
    if ($cliRbacMissing.ExitCode -eq 64) {
        Pass 'R05' 'audit-signing-rbac.ps1 refuses missing allowlist with exit 64'
    } else {
        Fail 'R05' "expected exit 64, got rc=$($cliRbacMissing.ExitCode)"
    }

    $cliLogsPass = Invoke-PsFile -ScriptPath $LogPs1 -ScriptArgs @(
        '-SinceUtc', '2026-12-04T12:00:00Z', '-UntilUtc', '2026-12-04T12:30:00Z',
        '-ExpectedSignCount', '3', '-ExpectedSignerObjectId', $signerPid,
        '-NotarySecretName', 'example-notary', '-MaxSecretReads', '1',
        '-LogDir', $logDirGood
    )
    if ($cliLogsPass.ExitCode -eq 0 -and $cliLogsPass.Output -match 'PASS') {
        Pass 'R05' 'check-sign-transactions.ps1 passes clean release log dir (exit 0)'
    } else {
        Fail 'R05' "check-sign-transactions.ps1 failed: rc=$($cliLogsPass.ExitCode) out=$($cliLogsPass.Output.Trim())"
    }

    $cliLogsMismatch = Invoke-PsFile -ScriptPath $LogPs1 -ScriptArgs @(
        '-SinceUtc', '2026-12-04T12:00:00Z', '-UntilUtc', '2026-12-04T12:30:00Z',
        '-ExpectedSignCount', '2', '-LogDir', $logDirGood
    )
    if ($cliLogsMismatch.ExitCode -eq 1 -and $cliLogsMismatch.Output -match 'FAIL:') {
        Pass 'R05' 'check-sign-transactions.ps1 exits 1 on SignTransactions count mismatch'
    } else {
        Fail 'R05' "expected exit 1, got rc=$($cliLogsMismatch.ExitCode)"
    }

    $cliLogsRefuse = Invoke-PsFile -ScriptPath $LogPs1 -ScriptArgs @(
        '-SinceUtc', '2026-12-04T12:00:00Z', '-UntilUtc', '2026-12-04T12:30:00Z'
    )
    if ($cliLogsRefuse.ExitCode -eq 64) {
        Pass 'R05' 'check-sign-transactions.ps1 refuses missing -LogDir/-StorageAccount with exit 64'
    } else {
        Fail 'R05' "expected exit 64, got rc=$($cliLogsRefuse.ExitCode)"
    }
}
finally {
    Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Output "checks $($script:Total), failed $($script:Failed)"
if ($script:Failed -gt 0) {
    Write-Output 'FAILED:'
    foreach ($line in $script:FailList) { Write-Output "  $line" }
    exit 1
}
exit 0
