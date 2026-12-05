<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Release controls and signing audits (build step 11)

Scripts and procedures implementing the release controls of design sections 8.1, 8.3, 8.5 and 8.6.
None of these files contain real subscription IDs, resource group names, account names, profile
names, vault names, principal IDs, or credentials; every operator value is passed at run time.

## Files

| File | Purpose |
|---|---|
| `lib-release.ps1` | Pure RBAC allowlist, Key Vault posture, and diagnostic-log evaluators. |
| `audit-signing-rbac.ps1` | Read-only audit of Azure RBAC role assignments (including inherited) on the signing resource group and notarisation Key Vault, plus Key Vault RBAC/purge/soft-delete/firewall checks. |
| `check-sign-transactions.ps1` | Post-release check of Microsoft Artifact Signing `SignTransactions` count and Key Vault `SecretGet` reads over a release window. |
| `REVOCATION-AND-RENEWAL.md` | Revocation, compromise response, renewal, and household notice runbook. |
| `test/release-tests.ps1` | Offline unit and CLI tests (run in CI on Windows). |

The independent tag-verified offline rebuild script lives at
[`../repro/rebuild-verify.sh`](../repro/rebuild-verify.sh).

## 1. Pre-release role-assignment audit

Prepare an allowlist JSON file **outside this repository** (never commit real IDs):

```json
{
  "signingResourceGroupScope": "/subscriptions/<sub-id>/resourceGroups/<signing-rg>",
  "keyVaultScope": "/subscriptions/<sub-id>/resourceGroups/<vault-rg>/providers/Microsoft.KeyVault/vaults/<vault-name>",
  "requireKeyVaultFirewallDeny": true,
  "allowedSigningRgAssignments": [
    {
      "principalId": "<owner-object-id>",
      "roleDefinitionName": "Owner",
      "scope": "/subscriptions/<sub-id>"
    },
    {
      "principalId": "<windows-signer-sp-object-id>",
      "roleDefinitionName": "Artifact Signing Certificate Profile Signer",
      "scope": "/subscriptions/<sub-id>/resourceGroups/<signing-rg>/providers/Microsoft.CodeSigning/codeSigningAccounts/<account>/certificateProfiles/<profile>"
    }
  ],
  "allowedVaultAssignments": [
    {
      "principalId": "<owner-object-id>",
      "roleDefinitionName": "Owner",
      "scope": "/subscriptions/<sub-id>"
    },
    {
      "principalId": "<notary-sp-object-id>",
      "roleDefinitionName": "Key Vault Secrets User",
      "scope": "/subscriptions/<sub-id>/resourceGroups/<vault-rg>/providers/Microsoft.KeyVault/vaults/<vault-name>/secrets/<secret-name>"
    }
  ],
  "forbiddenPrincipals": [
    "<cloud-deploy-sp-object-id>"
  ]
}
```

Run read-only with an Azure CLI session that can read role assignments and vault metadata:

```powershell
pwsh -NoProfile -File packaging/release/audit-signing-rbac.ps1 `
  -AllowlistPath C:\path\outside\repo\signing-rbac-allowlist.json
```

Exit code `0` confirms no unexpected inherited, direct, or child-resource role reaches the signing
group or Key Vault (queried via `az role assignment list --all --include-inherited`), no forbidden
cloud/pipeline identity holds any role there, and the Key Vault keeps RBAC authorization, purge
protection, soft delete, and firewall `defaultAction: Deny`.

## 2. Post-release `SignTransactions` and Key Vault audit

After each Windows and macOS release, verify that the diagnostic logs record **exactly** the
expected number of Windows Artifact Signing calls (`3` per release: `wren.exe`, `wren_msi_ca.dll`,
`wren-<version>.msi`) and list every read of the notarisation secret:

```powershell
pwsh -NoProfile -File packaging/release/check-sign-transactions.ps1 `
  -SinceUtc 2026-12-04T12:00:00Z `
  -UntilUtc 2026-12-04T14:00:00Z `
  -ExpectedSignCount 3 `
  -ExpectedSignerObjectId <windows-signer-sp-object-id> `
  -NotarySecretName <notary-secret-name> `
  -MaxSecretReads 1 `
  -StorageAccount <diagnostic-log-storage-account> `
  -Containers insights-logs-signtransactions
```

`-AuthMode login` (the default) uses Entra ID RBAC and requires `Storage Blob Data Reader` on the
log storage account; pass `-AuthMode key` if auditing with control-plane account-key access. You
can also inspect already-downloaded diagnostic JSON logs offline with `-LogDir <folder>`. Any
extra signing call, failed signing call, unexpected caller, or unexpected secret read exits `1`:
**stop the next release until the owner has investigated** (see
[`REVOCATION-AND-RENEWAL.md`](REVOCATION-AND-RENEWAL.md)).

## 3. Running the offline tests

```powershell
pwsh -NoProfile -File packaging/release/test/release-tests.ps1
```
