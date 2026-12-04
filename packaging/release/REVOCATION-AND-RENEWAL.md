<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Signing Revocation, Compromise Response, and Renewal Runbook

Implements design sections 8.5, 8.6 and 12 step 11. All subscription, resource group, account,
profile, vault, identity, Team ID, and expiry date values are represented as `<placeholders>` here;
the operator keeps the live values in private release notes outside this public repository.

---

## 1. Emergency stop: Windows Artifact Signing identity compromised

If the credential of `<windows-signer-app>` is suspected exposed or `check-sign-transactions.ps1`
reports an unexplained `SignTransactions` call:

1. **Remove the signing role assignment immediately** on the Artifact Signing certificate profile
   `<signing-rg>/<signing-account>/<cert-profile>`:
   - In Azure Portal or via Azure CLI (`az role assignment delete`), remove the
     `Artifact Signing Certificate Profile Signer` assignment for `<windows-signer-app>`.
2. **Disable the Enterprise Application / Service Principal** for `<windows-signer-app>` in
   Microsoft Entra ID (`Account enabled for users to sign-in = No`) and **delete all credentials**
   (certificates, federated credentials, or client secrets) on the App Registration.
3. **Preserve and inspect logs** in `<sign-log-storage-account>` (`SignTransactions` diagnostic
   logs) and Entra ID sign-in logs for `<windows-signer-app>` to identify the exact UTC window and
   count of unauthorized signatures.
4. **Request revocation / suspension through Microsoft Artifact Signing**:
   - Artifact Signing issues short-lived (3-day) certificates whose private keys stay inside
     Microsoft's FIPS 140-3 Level 3 HSMs (the operator cannot export or lose the key).
   - If an unauthorized binary was signed and timestamped, open a high-severity Azure Support /
     Microsoft Artifact Signing revocation request citing `<signing-account>`, `<cert-profile>`,
     and the exact transaction IDs / timestamps from `SignTransactions` so Microsoft can revoke
     the affected short-lived certificate(s) (and suspend the profile if needed).
5. **Re-audit RBAC** with `packaging/release/audit-signing-rbac.ps1` before provisioning a clean
   credential on a rebuilt signing host.
6. **Notify affected households** (Section 7 below) if any unauthorized signed binary could have
   reached users.

---

## 2. Emergency stop: macOS notarisation identity or App Store Connect API key compromised

The notarisation key (`<notary-api-key-name>`) is stored in Key Vault `<signing-vault>` as secret
`<notary-secret-name>` and read by `<notary-identity>`. Because a Key Vault secret can be copied
once read, revoking Key Vault access alone does **not** invalidate a stolen `.p8` copy:

1. **Revoke the API key at Apple first** (App Store Connect -> Users and Access -> Integrations ->
   App Store Connect API -> locate `<notary-api-key-name>` -> **Revoke API Key**). This
   immediately invalidates all copies of the `.p8` key, including any offline copy.
2. **Remove the Key Vault role assignment** (`Key Vault Secrets User` on `<notary-secret-name>`)
   for `<notary-identity>`, disable `<notary-identity>` in Entra ID, and delete its credentials.
3. **Inspect `<vault-log-storage-account>`** (`AuditEvent` / `SecretGet`) and `xcrun notarytool
   history` to check whether any unexpected notarisation submission occurred.
4. **Rotate:** create a new least-privilege team API key in App Store Connect (lowest role able to
   notarise; never Admin/Account Holder), store the new `.p8` in `<signing-vault>`, provision a
   clean `<notary-identity>` scoped only to that single secret, and re-run
   `packaging/release/audit-signing-rbac.ps1`.

---

## 3. Lost, stolen, or compromised hardware signing token (macOS & release-tag key)

Each hardware token holds non-exportable Developer ID Application (PIV slot `9a`) and Developer ID
Installer (PIV slot `9c`) keys behind PIN + touch-always policy, and a separate token holds the
release-tag OpenPGP key.

If a token is lost, stolen, or suspected compromised while plugged in and unlocked:

1. **Revoke BOTH Developer ID certificates issued for that token at Apple:**
   - Sign in to Apple Developer (`developer.apple.com` -> Certificates, Identifiers & Profiles ->
     Certificates).
   - Match the exact certificate serial numbers from the private token inventory (do **not** revoke
     the backup token's certificates unless both tokens are compromised).
   - Revoke the compromised token's **Developer ID Application** and **Developer ID Installer**
     certificates.
   - Note: because macOS grants (Keychain access group, designated requirement, notifications) are
     keyed on `<Team ID>` + `<Bundle ID>` rather than the leaf certificate, revoking one token's
     certificates and signing future releases with the backup or replacement token preserves
     existing user grants.
2. **Revoke the release-tag key** (if the tag-key token is lost or compromised):
   - Publish the pre-generated OpenPGP revocation certificate for the compromised tag key.
   - Generate a new hardware-backed tag key, update the pinned primary key fingerprint on every
     rebuild host (`WREN_TAG_KEY_FINGERPRINT`), and record the key transition in the release notes.
3. **Replacement token provisioning:**
   - Initialize the new hardware token with unique PIN, PUK, management key, PIN policy `once`, and
     touch policy `always` on slots `9a` and `9c`.
   - Generate non-exportable RSA-2048 keys on-device, verify Yubico attestation certificates with
     OpenSSL, issue fresh Developer ID Application and Installer certificates from Apple, and test
     signing on a macOS signing host before the next release.
4. **Do NOT use the backup token on a suspected-compromised signing host** until the host is
   rebuilt from clean media.

---

## 4. Planned renewal: Apple Developer ID certificates

Renew well ahead of `<apple-cert-expiry>` (recommended: at least 60 days prior):

1. Generate fresh CSRs on the replacement or renewed PIV slots (`9a` Application, `9c` Installer)
   on both tokens (keeping touch policy `always` and PIN policy `once`), or confirm slot rotation
   plan in private notes.
2. Submit CSRs in the Apple Developer portal, download the new certificates, import them onto the
   tokens, and record the new serial numbers and expiry dates in private notes.
3. Confirm the **Developer ID Certification Authority G2** intermediate certificate is installed in
   a keychain on every macOS signing host (`codesign` will not fetch it on CLT-only machines;
   check with `security find-certificate -c "Developer ID Certification Authority"`).
4. Verify with a dry-run / test signing run (`packaging/macos/sign.sh --plan-only` followed by a
   test signed package passing `spctl --assess` and `pkgutil --check-signature`), and confirm
   `codesign` prompts for 1 PIN + 1 touch per slice and `productsign` prompts for 2 PINs + 2 touches.

---

## 5. Planned renewal: Microsoft Artifact Signing identity validation

Microsoft Artifact Signing requires active organization identity validation; if validation expires
on `<artifact-signing-validation-expiry>`, certificate issuance and Windows signing stop.

1. Set a calendar reminder at least 60 days ahead (`<artifact-signing-validation-reminder>`).
2. Complete the renewal workflow in Azure Portal under `<signing-account>` -> Identity Validation
   with the Identity Verifier account (`<identity-verifier-account>`).
3. Verify the renewed expiry date, update private release notes and the next 60-day reminder, and
   run a verification check before the next release.

---

## 6. Signing host preconditions checklist

Before any release signing run:

- **Build/sign separation:** run `packaging/repro/rebuild-verify.sh` as the separate **build
  account** (no signing credentials, no token inserted) and confirm byte-for-byte SHA-256 match
  against CI before transferring unsigned outputs to the signing account.
- **macOS signing host:** confirm the **Developer ID Certification Authority G2** intermediate is
  in the signing account's keychain; insert the hardware token **only after** rebuild verification
  completes; remove the token immediately after signing ends.
- **RBAC check:** run `packaging/release/audit-signing-rbac.ps1` and confirm exit `0`.
- **Post-release log check:** run `packaging/release/check-sign-transactions.ps1` over the release
  window and confirm exact `SignTransactions` count (`3` per Windows release) and expected Key
  Vault `SecretGet` reads.

---

## 7. Household notice if a revoked certificate signed a release

If any certificate (Windows Artifact Signing, Apple Developer ID, or a future Linux signing key)
is revoked after signing a published or potentially distributed release:

1. **Publish an immediate advisory** on the public release page and notify every household
   administrator directly (out-of-band from the compromised platform).
2. **State plainly:**
   - Which release version(s) and platform(s) are affected, and their exact SHA-256 hashes.
   - Whether the revocation is due to key/token loss (precautionary) or confirmed unauthorized
     signing.
   - What action to take: verify the installed binary's SHA-256 and signature, uninstall any
     untrusted build, and install the replacement signed release (`<new-version>`) once published.
   - Reminder that an affected build may be blocked by Gatekeeper, SmartScreen, or Windows
     Defender once revocation propagates, and that households should **never** bypass OS trust
     warnings.
3. **Never overwrite an existing release URL:** publish the replacement build under a new version
   number and new SHA-256 hash list.
