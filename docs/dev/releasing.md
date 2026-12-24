# 🚀 Releasing: signed wheels and attestations

> [!IMPORTANT]
> The `wheels` workflow **publishes nothing**. It builds the wheels, signs the Windows one when signing is set up, attests every wheel, and uploads them as workflow artifacts. There is no upload to PyPI, no GitHub release and no tag. Publishing is a later, separate decision.
>
> PyPI uploads and GitHub release files are in [Publishing](publishing.md).

## 🎯 Why sign

Windows Smart App Control, and some application-control policies, block unsigned binaries. A wheel's `vector2/_native.*.pyd` is a native binary, so many Windows users cannot import the package until it is signed. This is confirmed on a real PC: an unsigned `.pyd` fails with *"An Application Control policy has blocked this file"*.

## 🧾 What is signed, and what is attested

| Artifact | Signed | Attested | How |
| --- | --- | --- | --- |
| Windows wheel (`win_amd64`) | ✅ when signing is configured | ✅ | Authenticode on the `.pyd` inside the wheel |
| Linux wheels (x86_64, aarch64) | not signed | ✅ | Build provenance only (Sigstore, no certificate) |
| `vector2-server` wheels (Linux x86_64, aarch64) | not signed | ✅ | Build provenance only. Artifacts `server-wheel-*` |

The `vector2-server` wheel holds only the Rust server executable (`crates/v2-server/pyproject.toml`, maturin `bindings = "bin"`). `pip install "vector2api[native]"` installs it on Linux, next to Python, where `vector run` finds it. Its version is always the version of `vector2api`. There is no Windows build: `vector run` uses it on Linux only. The name `vector2-server` must be reserved on PyPI before a `vector2api` with the `native` extra is published. Until then `[tool.uv] exclude-dependencies` keeps uv from looking for it.

For the Windows wheel the signing runs in this order, in `.github/workflows/wheels.yml`:

1. `maturin` builds the wheel.
2. `scripts/sign_wheel.py unpack` opens the wheel.
3. The `.pyd` is signed (Azure Artifact Signing, or the PFX fallback).
4. `scripts/sign_wheel.py check` requires every `.pyd` to be `Valid`.
5. `scripts/sign_wheel.py pack` repacks the wheel. `wheel pack` rewrites the `RECORD` hashes.
6. `scripts/sign_wheel.py verify` checks the `.pyd` inside the final wheel.
7. The smoke test installs the final wheel and imports `vector2._native`.

If no signing configuration exists, steps 2 to 6 are skipped. The job shows a notice (*Authenticode signing skipped*), and the wheel is built unsigned. That is not a failure.

## 🔐 Signing setup (for the owner)

Add these **names** in the repository settings (GitHub: Settings, then Secrets and variables, then Actions). Never paste a value into docs, issues, commits or chat.

**Main path: Azure Artifact Signing with OIDC.** No long-lived signing secret is stored.

| Kind | Name | What it holds |
| --- | --- | --- |
| Secret | `AZURE_CLIENT_ID` | Client ID of the Entra app registration used for OIDC |
| Secret | `AZURE_TENANT_ID` | Entra tenant ID |
| Secret | `AZURE_SUBSCRIPTION_ID` | Azure subscription ID |
| Variable | `AZURE_SIGNING_ENDPOINT` | Regional endpoint of the signing account |
| Variable | `AZURE_SIGNING_ACCOUNT` | Name of the signing account |
| Variable | `AZURE_SIGNING_PROFILE` | Name of the certificate profile |

Also add a federated credential on the Entra app for this repository (GitHub Actions, subject for the branch or environment you use), and give the app the signer role on the certificate profile.

**Fallback: a PFX certificate.** Used only when the Azure names are not all set.

| Kind | Name | What it holds |
| --- | --- | --- |
| Secret | `WINDOWS_CODESIGN_PFX_BASE64` | The PFX file, base64 encoded |
| Secret | `WINDOWS_CODESIGN_PFX_PASSWORD` | The PFX password |

> [!WARNING]
> The PFX password is passed to `signtool` on the command line during the job. That is the reason Azure signing is the main path. Prefer it.

## ✅ Verify a signed `.pyd`

On Windows, PowerShell:

```powershell
Get-AuthenticodeSignature .\_native.cp315-win_amd64.pyd | Select-Object Status, SignerCertificate
```

`Status` must be `Valid`. With the Windows SDK:

```powershell
signtool verify /pa /v .\_native.cp315-win_amd64.pyd
```

To check a whole wheel, run the same script the workflow uses:

```powershell
python scripts\sign_wheel.py verify vector2api-0.2.1-cp315-cp315-win_amd64.whl
```

## 🧬 Verify a build attestation

Every wheel has a build provenance attestation: a signed statement that GitHub built this file from this repository and commit. It needs no certificate from you.

```bash
gh attestation verify <wheel> --repo <owner>/<repo>
```

Use the wheel you downloaded from the workflow run. `gh` checks that the file's digest is in the attestation and that it was made by this repository's workflow.

Pull requests from forks do not get attestations, because their runs have no permission to write them.

## 🛠️ Run the signing steps locally

`scripts/sign_wheel.py` works on a Windows PC too. It needs the `wheel` package (`python -m pip install wheel==0.45.1`).

```bash
python scripts/sign_wheel.py unpack dist/<wheel>.whl build/unsigned
python scripts/sign_wheel.py check build/unsigned       # Windows only; NotSigned until you sign
python scripts/sign_wheel.py pack build/unsigned build/signed
python scripts/sign_wheel.py smoke build/signed/<wheel>.whl
```

`pfx-sign` signs every `.pyd` with a PFX file. It reads the password from the `PFX_PASSWORD` environment variable and never prints it.

On Linux, `unpack`, `pack` and `smoke` run. `check`, `verify` and `pfx-sign` need Windows.

## ⚠️ Not done yet

- No publish step. Nothing goes to PyPI or a GitHub release.
- The signing steps have not run on GitHub yet. They need the names above first.
- Timestamping is not tested yet. Azure signing uses Microsoft's RFC 3161 server, and the PFX fallback uses DigiCert's. A signature without a timestamp stops being valid when its certificate expires.
- The Linux wheels are attested but not signed. Linux has no Authenticode.
- Signing does not prove the code is safe. It proves who built the file and that it has not changed since.
