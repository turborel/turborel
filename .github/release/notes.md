<!--
  The notes of a release's draft, made by release.yml from this template
  (RULES.md D1610). Fill in each part an "Edit" comment marks, delete the
  comments, and then publish the draft by hand.
-->
# Turborel @VERSION@

<!-- Edit. What this release brings, in a few plain sentences. -->

<img src="https://raw.githubusercontent.com/turborel/turborel/@TAG@/artwork/turboreld-icon.svg" alt="" height="20" align="top"> `turboreld` is the server, and
<img src="https://raw.githubusercontent.com/turborel/turborel/@TAG@/artwork/turborel-icon.svg" alt="" height="20" align="top"> `turborel` the command-line client.

## What is new

<!-- Edit. The changes a user or an operator meets, one line each. -->

## What may break

<!-- Edit. Anything that a database, a setting or a program made for the release before must change. A patch or minor release keeps what the releases before made, so this lists only what a fix changes. -->

## Downloads

| Platform | Archive | Installer |
|---|---|---|
| Linux, x86-64 | `turborel-@VERSION@-x86_64-unknown-linux-gnu.tar.gz` | |
| Linux, arm64 | `turborel-@VERSION@-aarch64-unknown-linux-gnu.tar.gz` | |
| macOS, Apple silicon | `turborel-@VERSION@-aarch64-apple-darwin.tar.gz` | `turborel-@VERSION@-aarch64-apple-darwin.pkg` |
| macOS, Intel | `turborel-@VERSION@-x86_64-apple-darwin.tar.gz` | `turborel-@VERSION@-x86_64-apple-darwin.pkg` |
| Windows, x86-64 | `turborel-@VERSION@-x86_64-pc-windows-msvc.zip` | `turborel-@VERSION@-x86_64-pc-windows-msvc.msi` |

The container image is `ghcr.io/turborel/turborel:@VERSION@`, for Linux on x86-64 and arm64.

@SIGNING@

## Checking a download

`SHA256SUMS` holds the SHA-256 of every file here. Each file also has an attestation of the build that made it, which GitHub's command-line client checks.

```
sha256sum --check --ignore-missing SHA256SUMS
gpg --import turborel-release-key.asc
gpg --verify SHA256SUMS.asc SHA256SUMS
gh attestation verify turborel-@VERSION@-x86_64-unknown-linux-gnu.tar.gz --repo turborel/turborel
cosign verify ghcr.io/turborel/turborel:@VERSION@ \
    --certificate-identity https://github.com/turborel/turborel/.github/workflows/image.yml@refs/tags/@TAG@ \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

The Operator's Guide's chapter [Installing](https://github.com/turborel/turborel/blob/@TAG@/doc/operator/01-installing.md) says what each check shows.
