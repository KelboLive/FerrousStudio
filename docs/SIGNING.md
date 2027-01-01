# Signing Ferrous Studio (self-signed)

**Owner decision, 2026-12-07: self-sign. No CA, no paid certificate, no
timestamp/CA account.** This supersedes the "ships unsigned" decision in
`docs/archive/BETA-RELEASE.md` §4, but it does **not** supersede the honesty in that section:
a self-signed build still shows "Unknown publisher" on a clean machine and still
triggers SmartScreen. Read the "what it does not buy" table before writing any
download-page copy.

The pipeline is `tools/ferrous-sign.ps1` (behind `-Sign` in
`tools/package-app.ps1`). It creates the certificate, signs the first-party
binaries and the Setup, verifies them, and can trust the certificate on one
machine. The private key never enters the repository.

## The decision

| Question | Answer |
|---|---|
| Certificate authority | None. Self-signed, created by `New-SelfSignedCertificate`. |
| Why now | A signature is tamper evidence and gives a stable publisher name on machines that trust the certificate; the pipeline is identical to a CA certificate except for the thumbprint. It costs nothing and removes the "nothing is signed" hole. |
| What still protects the download | Published SHA-256 for the Setup and zip. That remains the check that works on a clean machine. |
| What testers do | Compare the hash; optionally trust the published `.cer`; SmartScreen still warns. |
| Can this remove SmartScreen? | **No. Never.** Reputation is not trust, and a self-signed certificate has no reputation. |
| Future CA certificate | Change the PFX/thumbprint (one path), keep every command below. No script change. |

## What the signature buys, and what it does not

| It does buy | It does not buy |
|---|---|
| **Tamper evidence.** After signing, changing one byte of the file invalidates the signature (unless the attacker replaces the file and re-signs with a key the reader trusts). | **SmartScreen reputation.** "Windows protected your PC" is driven by application/signer reputation and Mark-of-the-Web, not by a valid signature. A new self-signed certificate has zero reputation. |
| **A valid signature on a machine that trusts the certificate** (`Get-AuthenticodeSignature` -> `Valid`, UAC and the Digital Signatures tab show the subject). | **A trusted publisher on a clean machine.** Without the `.cer` in the machine's `Root` + `TrustedPublisher` stores, Windows reads the root as untrusted and shows "Unknown publisher". |
| **A stable publisher name** (`CN=Ferrous Studio (Kelbo Live)`) once trusted, instead of a blank/unknown signer. | **Identity.** A CN is not an identity: anyone can create a certificate with the same CN. Only the thumbprint/fingerprint and the channel that distributes the `.cer` distinguish this build. |
| **Timestamps.** Signing with `/tr` keeps old signatures verifiable after the certificate expires (5 years), as long as the timestamp was taken while the certificate was valid. | **Revocation.** A self-signed certificate has no CRL and no OCSP responder. "Revoke" means: stop distributing it, remove it from trust stores, publish a new certificate and re-sign. Old signatures remain valid wherever the old certificate is still trusted. |
| **A pipeline that becomes a CA pipeline** by changing the certificate path/thumbprint. | **Protection from a stolen key.** Anyone with the PFX can sign as this publisher on machines that trust it. Keep the PFX offline and backed up. |
| **Coverage of the shell, the FFI DLLs, the OBS host and the Setup.** | **Authentication of the update feed.** Authenticode signs a file's bytes, not the JSON that says "download version X from URL Y". See "Update checks" below. |
| **A truthful Properties page** ("This digital signature is OK") where the certificate is trusted. | **Whitelisting.** Antivirus, EDR and SmartScreen can still quarantine or warn. Signing does not add an exclusion. |

A signature is evidence, not a safety rating. State it that way in tester notes.

## What each machine state shows

| Machine state | Properties / `Get-AuthenticodeSignature` | UAC / installer prompt | SmartScreen |
|---|---|---|---|
| Unsigned build, clean machine | No signature | Unknown publisher | **"Windows protected your PC"**. More info -> Run anyway. |
| Signed with this certificate, `.cer` **not** installed | Signature present, chain **not trusted** (`UnknownError`: "A certificate chain processed, but terminated in a root certificate which is not trusted..."); signer CN and timestamp are readable | Unknown publisher | **Still warns.** Same More info -> Run anyway. |
| Signed, `.cer` installed in `Root` + `TrustedPublisher` | `Valid`; Digital Signatures shows `CN=Ferrous Studio (Kelbo Live)` | Publisher name shown | **May still warn** until the signer builds reputation. The name is no longer "unknown", the warning can remain. |
| Signed by a CA certificate with reputation | `Valid` | Publisher name shown | Warnings drop as reputation accumulates (weeks/months, EV faster). Not this certificate. |

On a clean machine, a self-signed build is treated as **less** trustworthy than
the same binary with a CA signature, but **more** verifiable than an unsigned
one: anyone can see who signed it and whether the file changed since. That is
the whole value.

## The certificate

Created on this machine on 2026-12-07 by
`tools/ferrous-sign.ps1 New-Cert` with the defaults:

| Property | Value |
|---|---|
| Subject | `CN=Ferrous Studio (Kelbo Live)` |
| Friendly name | `Ferrous Studio (Kelbo Live)` |
| Thumbprint (SHA-1) | `C31DE4474382E08C6D19320ACEB36239913ADAFD` |
| Certificate SHA-256 | `E97AD4940EC93F9A59DE89F8AC5C329894A1BC499ABE69488680AF213B8B06E4` |
| Key | RSA 3072, SHA-256 |
| Extended Key Usage | Code Signing (`1.3.6.1.5.5.7.3.3`) |
| Key Usage | Digital Signature |
| Basic Constraints | End entity, `CA=false` (self-signed leaf used as its own root) |
| Validity | 2026-12-07 .. 2031-12-07 (5 years) |
| PFX (private key) | `D:\FerrousStudio-Pins\signing\ferrous-codesign.pfx` |
| CER (public) | `D:\FerrousStudio-Pins\signing\ferrous-codesign.cer` |
| Metadata | `D:\FerrousStudio-Pins\signing\ferrous-codesign.json` (thumbprint, subject, expiry, paths; no secret) |

`New-Cert` also leaves the certificate with its private key in
`Cert:\CurrentUser\My`, which is what `Sign` uses by default (no password on the
command line). The PFX password was printed **once** by `New-Cert`. It is not
stored anywhere by the script. If it is lost but the certificate is still in
`CurrentUser\My`, re-export the PFX with a new password (this does not need the
old password):

```powershell
$cert = Get-Item Cert:\CurrentUser\My\C31DE4474382E08C6D19320ACEB36239913ADAFD
$pw = Read-Host -AsSecureString 'New PFX password'
Export-PfxCertificate -Cert $cert -FilePath D:\FerrousStudio-Pins\signing\ferrous-codesign-new.pfx `
  -Password $pw -ChainOption EndEntityCertOnly
```

### Where it lives and how to back it up

The PFX is the private key. Treat it like a password:

- It is **outside the repository**; `New-Cert` refuses to write a PFX, PVK or CER
  inside the tree, and `.gitignore` ignores `*.pfx`, `*.pvk` and `*.cer`.
- Back up `ferrous-codesign.pfx`, its password and the `.cer` **independently**:
  a password manager (password) plus two offline copies (PFX + CER + a printed
  thumbprint/expiry note). One copy is not a backup.
- Keep the PFX out of the package, the zip, the installer, CI artifacts, chat
  and screenshots. Do not paste the password into a build script.
- The JSON metadata is not secret but belongs beside the key; copy it with the
  backup so a restore keeps the same thumbprint record.
- Test the backup once: import the PFX into a throwaway VM's
  `Cert:\CurrentUser\My`, sign a scratch copy, verify. A backup that was never
  restored is a guess.
- Losing the PFX while a copy is still in `CurrentUser\My` is recoverable (export
  above). Losing both means a new certificate: previously signed files keep
  their signatures, but the publisher identity changes (new thumbprint), so
  testers must trust the new CER.

### Rotation and revocation

**Rotate before 2031-12-07** (plan 2030), or immediately if the key is
suspected compromised:

1. Move the old PFX out of the default path (do not delete it; old builds may
   need re-signing) and run `New-Cert` with a new `-PfxPath`, and optionally a
   date-suffixed subject such as `CN=Ferrous Studio (Kelbo Live) 2030` so the
   two are distinguishable. Do not reuse the old PFX password.
2. Record the new thumbprint/fingerprint in this document and the release note.
3. Sign the new build (`package-app.ps1 -Sign`, then `Sign -SetupOnly`), verify
   it, and publish the new `.cer` (and its SHA-256) beside the download.
4. Tell testers to `Trust` the new CER and `Untrust` the old thumbprint.
5. Old signatures stay valid where the old certificate is still trusted; that is
   expected. Timestamped signatures remain verifiable after expiry, untimestamped
   ones do not.

**Revocation is manual for a self-signed certificate.** There is no CA to revoke
it. On a compromise: stop distributing the build, `Untrust` the certificate on
machines that trust it, publish a new certificate and new build, and say plainly
that the old key must no longer be trusted. Removing trust is the revocation; do
not claim a CRL exists.

## Exact commands

The tool (`tools/ferrous-sign.ps1`) has five modes:

```powershell
pwsh -File tools/ferrous-sign.ps1 New-Cert      # create PFX + CER (outside the repo)
pwsh -File tools/ferrous-sign.ps1 Sign          # sign the default set, then verify
pwsh -File tools/ferrous-sign.ps1 Verify        # per-file status/signer/timestamp; exit 1 on failure
pwsh -File tools/ferrous-sign.ps1 Trust         # CurrentUser Root + TrustedPublisher
pwsh -File tools/ferrous-sign.ps1 Untrust       # remove those two entries
pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly
```

`Sign`/`Verify` default to the development exe (`target\release\ferrous.exe`),
the staged payload (`target\app-package\ferrous.exe`, `ferrous_*.dll`,
`ferrous-obs-host.exe`) and the newest `dist\FerrousStudio-*-Setup.exe`, if each
exists. Pass files or wildcards positionally or with `-Path` to override:

```powershell
pwsh -File tools/ferrous-sign.ps1 Verify target\app-package\ferrous_vcam.dll
pwsh -File tools/ferrous-sign.ps1 Sign 'target\app-package\ferrous_*.dll' -Force
```

Under the hood, `Sign` runs one signtool call per file. The exact command line
for the default (certificate in `CurrentUser\My`) is:

```text
signtool sign /sha1 C31DE4474382E08C6D19320ACEB36239913ADAFD /fd SHA256 /td SHA256 /tr http://timestamp.digicert.com <file>
```

Signing from the PFX instead (`-UsePfx -PfxPassword ...`; the password is
visible in the process command line while signtool runs, so prefer the store):

```text
signtool sign /f D:\FerrousStudio-Pins\signing\ferrous-codesign.pfx /p <password> /fd SHA256 /td SHA256 /tr http://timestamp.digicert.com <file>
```

`/td SHA256 /tr <url>` adds an RFC 3161 timestamp. Timestamping a self-signed
signature works and is what keeps it verifiable after 2031. `-NoTimestamp` is for
offline builds only. `signtool.exe` is found on `PATH` or under
`C:\Program Files (x86)\Windows Kits\10\bin\<latest>\x64`.

`Verify` uses `Get-AuthenticodeSignature` for every file and reports status,
signer CN, thumbprint and timestamp (parsed from `signtool verify /pa /v`). It
exits **1** if any file that should be signed is not `Valid` - including the
"signature is fine but this machine does not trust the root" state. On a build
machine that has not trusted the certificate yet, use
`-AllowUntrustedChain` (never accepts an unsigned or tampered file):

```powershell
pwsh -File tools/ferrous-sign.ps1 Verify -AllowUntrustedChain
```

### What is signed, and what is deliberately not

Signed: `ferrous.exe`, `ferrous_vcam.dll`, `ferrous-obs-host.exe`, and the Setup.

Not signed: `WebView2Loader.dll`, `vc_redist.x64.exe` and `ffmpeg.exe`. `ffmpeg.exe`
is a separate third-party GPLv3 program: signing it would not make it first-party,
so its SHA-256 is published instead.

## Packaging and installer wiring

```powershell
# 1. package and sign the payload (opt-in; unsigned dogfood builds omit -Sign)
pwsh -File tools/package-app.ps1 -Sign

# 2. compile the installer from the signed payload
ISCC /DAppVersion=1.2.0 installer/FerrousStudio.iss

# 3. sign the Setup AFTER ISCC (never inside it)
pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly

# 4. prove the result (also runs on a clean machine after installing)
pwsh -File tools/ferrous-sign.ps1 Verify
```

`-Sign` signs the staged exe/DLLs before the zip, so
`FerrousStudio-<version>-portable-win64.zip` contains signed binaries and the Setup
compiled from that payload embeds signed copies. The portable zip itself is not
Authenticode-signable; publish its SHA-256.

**One `SignTool=` caveat, measured.** `installer/FerrousStudio.iss` deliberately has
no `SignTool=` directive. Referencing an undefined sign tool aborts the compile
even when no signing is wanted:

```text
Error on line 7 ...: Value of [Setup] section directive "SignTool" is invalid.
Compile aborted.                                     (ISCC exit 2)
```

A `SignTool` directive would therefore break the default (unsigned) build. It
would also sign the uninstaller Inno generates, which is a separate decision. The
Setup is signed after compilation instead.

**The uninstaller is not covered.** Inno generates `unins000.exe` at install
time; signing the Setup does not sign the uninstaller it writes. It can still
show "Unknown publisher" in UAC. Covering it would need Inno's `SignTool=`
(and a sign-tool definition), which is exactly what breaks an unsigned build.

**Hashes move when a build is signed.** Sign before computing `SHA256SUMS`
(`docs/archive/qt/RELEASE-CHECKLIST.md` 7.3); a hash quoted from an unsigned build does not match
the signed file. Recompute and republish.

CI does not sign today (`package-app.ps1` is local).
If CI signing is added later, keep the PFX and password in the CI secret store,
import them into the job's `CurrentUser\My`, sign, and verify with
`-AllowUntrustedChain` (the runner has not trusted the root). Never commit the
PFX or echo the password.

## What a tester must run to trust the certificate

Only needed if the tester wants the signature to read `Valid` and the publisher
name to show. It is **not** required to run the app, and it does **not** stop
SmartScreen. Check the thumbprint first: it must be
`C31DE4474382E08C6D19320ACEB36239913ADAFD`.

```powershell
Import-Certificate -FilePath .\ferrous-codesign.cer -CertStoreLocation Cert:\CurrentUser\Root
Import-Certificate -FilePath .\ferrous-codesign.cer -CertStoreLocation Cert:\CurrentUser\TrustedPublisher
```

As one line (copy-paste):

```powershell
Import-Certificate -FilePath .\ferrous-codesign.cer -CertStoreLocation Cert:\CurrentUser\Root; Import-Certificate -FilePath .\ferrous-codesign.cer -CertStoreLocation Cert:\CurrentUser\TrustedPublisher
```

Windows raises a **Security Warning** for the Root store: read the name/thumbprint
it shows, then choose **Yes**. `Root` makes the chain valid
(`Get-AuthenticodeSignature` -> `Valid`); `TrustedPublisher` is the explicit
"this publisher is trusted" record that makes a self-signed certificate show the
publisher name in UAC and installer prompts instead of "Unknown publisher". Both
are per-user; add `-Machine` (elevated) to trust it for every account.
Neither entry stops SmartScreen.

With the repository at hand, the same thing plus an explanation:

```powershell
pwsh -File tools/ferrous-sign.ps1 Trust -CerPath .\ferrous-codesign.cer
```

Check it:

```powershell
Get-AuthenticodeSignature .\FerrousStudio-1.2.0-Setup.exe |
  Format-List Status,@{n='Signer';e={$_.SignerCertificate.Subject}},@{n='Thumbprint';e={$_.SignerCertificate.Thumbprint}}
```

Expect `Status: Valid`, `CN=Ferrous Studio (Kelbo Live)` and the thumbprint above.
To undo: `pwsh -File tools/ferrous-sign.ps1 Untrust` (removes only the two trust
entries; the PFX and the certificate in `CurrentUser\My` stay).

Trust/Untrust change the Root store, so Windows shows its confirmation dialog and
the command waits for it. Run them from an interactive desktop session; a
headless CI host cannot answer the dialog. `Untrust` from the
`certmgr.msc` GUI is the manual fallback if the prompt cannot be shown.

Publish the `.cer` **and its SHA-256** with the download. Never tell a tester to
trust a certificate whose thumbprint does not match this document.

## Update checks: Authenticode does not authenticate the feed

The About dialog's **Check for updates** is the unsigned GitHub releases check
(`docs/archive/wip/ui-parity/UPDATE-CHECK.md`): it reads
`api.github.com/repos/KelboLive/FerrousStudio/releases/latest`, compares the tag
numerically, and opens the release page. It downloads and installs nothing.

Signing the binaries does **not** make that feed trustworthy:

- Authenticode covers the bytes of a file. It says nothing about a JSON document
  that names a version, a URL and a hash.
- If an attacker can rewrite the feed (compromised GitHub account, DNS/TLS
  compromise, a mirror, a proxy), they can point the check at **their own**
  binary. That binary can carry a perfectly valid Authenticode signature - by
  *their* certificate, not ours. A machine that has not trusted our
  `TrustedPublisher` has no compiled-in way to tell the difference.
- The published SHA-256 in a release note helps a human who compares it, but it
  is not checked by the app, and it lives on the same channel as the download.

**Implemented 2026-12-07; in-app download/install added 2026-12-31.** The update check fetches the
**signed update manifest** (`ferrous.update/1`) and its detached Ed25519
signature from the channel, verifies the signature over the **exact bytes** with
a public key compiled into the shell, and reports. When the manifest carries a
downloadable asset for this build, the toast's **Update now** button downloads
it, verifies size and SHA-256 with `ferrous_update_verify_asset_json`, closes the
app, and a helper re-checks the hash and installs silently (installer) or swaps
the files (portable). The feed key is separate from the Authenticode
certificate: `D:\FerrousStudio-Pins\signing\update-ed25519.key`, key id
`77be37c59bb991db` (rotation key, generated 2026-12-31; the original key
`364410d52fe9f547` was lost and is kept trusted only so old manifests still
verify), signed with `tools/update-manifest.ps1`. The manifest binds
product, version, channel, notes_url and each asset's URL, size and SHA-256.
See [`UPDATE-CHANNEL.md`](UPDATE-CHANNEL.md) for the key, endpoints, signer
commands and rotation.

The **download/install half** is implemented in `app/src/update.rs`
(`start_install` / `install_installer` / `install_portable`): download to a
temporary file, verify with `ferrous_update_verify_asset_json`, re-check before
launch, hand only verified paths to the installer, delete and report on any
error. Do **not** reuse the Authenticode PFX for manifests: keep the two keys
separate so a build-machine compromise cannot forge update metadata, and
rotating one does not rotate the other. The SHA-256 in the release note remains
the end-to-end check for a human who downloads the installer by hand.

## Honest limits

- **SmartScreen still warns.** No amount of self-signing changes that. Only
  reputation (and, for EV, a CA-verified identity) does, over time.
- **Clean machines show Unknown publisher** until the CER is trusted. That is the
  default state, not a bug.
- **The CN is not identity.** Anyone can mint `CN=Ferrous Studio (Kelbo Live)`.
  The thumbprint and distribution channel are the identity.
- **No revocation infrastructure.** Rotation/compromise handling is manual
  (above). Do not describe the certificate as "revocable" without that caveat.
- **The PFX is the crown jewel.** If it leaks, the attacker can sign as this
  publisher on every machine that trusts it. Back it up, restrict it, rotate if
  in doubt.
- **Timestamping needs the network.** A build signed with `-NoTimestamp` stops
  verifying when the certificate expires; a timestamped one keeps verifying.
- **A signature is not a sandbox.** It does not stop the app from being
  quarantined or flagged, and it does not make an insecure build safe.
- **`Verify` reports this machine's opinion.** `Valid` here can be
  `UnknownError` on a clean machine; `-AllowUntrustedChain` exists to describe
  the second state honestly.

## Evidence (2026-12-07)

Measured on this machine with the certificate above and copies of the staged
payload under `%TEMP%`. **This evidence predates the Qt removal (`baabbad`,
2026-12-09):** the binaries named below (`ferrous_qt.exe`, `ferrous_ffi.dll`,
`target\qt-package`, `package-qt.ps1`) belonged to the Qt shell and no longer
exist. The signing pipeline itself (`tools/ferrous-sign.ps1`) is unchanged and now
signs the classic app's payload (`ferrous.exe`, `ferrous-obs-host.exe`, the Setup).
The table is kept as the record that the pipeline was validated end to end:

| Check | Result |
|---|---|
| `New-Cert` | PFX + CER + JSON written under `D:\FerrousStudio-Pins\signing\`; repository path refused with an error and no file created |
| `Sign` (before trust) | `Successfully signed` for a copied `ferrous_qt.exe`, `ferrous_ffi.dll`, `ferrous_vcam.dll`, `ferrous-obs-host.exe` and `FerrousStudio-Qt-1.1.6-Setup.exe`; timestamp read back as `Mon Dec 07 15:19:13 2026` |
| `Get-AuthenticodeSignature` before trust | `UnknownError`, signer `Ferrous Studio (Kelbo Live)`, correct thumbprint, timestamp present - the expected clean-machine state |
| `Trust` | Confirmed the Windows Security Warning; certificate added to `CurrentUser\Root` and `CurrentUser\TrustedPublisher` |
| `Get-AuthenticodeSignature` after trust | `Valid` for `ferrous_ffi.dll`, `ferrous_vcam.dll` and the Setup; `signtool verify /pa` on `ferrous_ffi.dll` -> `Successfully verified` (the exe and the other DLLs carry the same signature and were verified in the untrusted state) |
| `Untrust` | `TrustedPublisher` entry removed; the Root entry requires the same Windows confirmation dialog, so the machine was returned to the untrusted state manually in this non-interactive session |
| Final machine state | Certificate with private key in `Cert:\CurrentUser\My`; not in `Root` or `TrustedPublisher` (same as a clean machine) |

The sample signatures above are evidence that the pipeline works, not a release
signature: the signed copies were temporary. (The Qt-era `target\qt-package`
payload they referred to is gone with the Qt shell; the classic app's payload is
signed by `package-app.ps1 -Sign`.)
