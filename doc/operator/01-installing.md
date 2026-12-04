# Installing

[Contents](README.md)

## Platforms

Turborel runs on Linux, macOS and Windows, and each is built and tested
on every change. What only one platform has is refused elsewhere, with a
message that says so. Unix sockets are of Linux and macOS alone, and
named pipes of Windows alone.

## Release 0.1.0

Turborel 0.1.0 is built for Linux (x86-64 and arm64), macOS (Apple
silicon and Intel) and Windows (x86-64), and published as the release
[v0.1.0](https://github.com/turborel/turborel/releases/tag/v0.1.0).

| Platform | Archive | Installer |
|---|---|---|
| Linux, x86-64 | [turborel-0.1.0-x86_64-unknown-linux-gnu.tar.gz](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-x86_64-unknown-linux-gnu.tar.gz) | |
| Linux, arm64 | [turborel-0.1.0-aarch64-unknown-linux-gnu.tar.gz](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-aarch64-unknown-linux-gnu.tar.gz) | |
| macOS, Apple silicon | [turborel-0.1.0-aarch64-apple-darwin.tar.gz](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-aarch64-apple-darwin.tar.gz) | [turborel-0.1.0-aarch64-apple-darwin.pkg](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-aarch64-apple-darwin.pkg) |
| macOS, Intel | [turborel-0.1.0-x86_64-apple-darwin.tar.gz](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-x86_64-apple-darwin.tar.gz) | [turborel-0.1.0-x86_64-apple-darwin.pkg](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-x86_64-apple-darwin.pkg) |
| Windows, x86-64 | [turborel-0.1.0-x86_64-pc-windows-msvc.zip](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-x86_64-pc-windows-msvc.zip) | [turborel-0.1.0-x86_64-pc-windows-msvc.msi](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-x86_64-pc-windows-msvc.msi) |

Each archive holds the two programs [What is installed](#what-is-installed)
describes, with the license and the README. A database made by an
earlier release from 0.1.0 opens with it
([VERSIONING.md](../../VERSIONING.md#compatibility)).

The macOS package installs both programs in `/usr/local/bin`, which is on
the path of every shell. It is opened from the Finder, or installed from
a terminal.

```
sudo installer -pkg turborel-0.1.0-aarch64-apple-darwin.pkg -target /
```

macOS keeps no way to remove a package, so the programs are removed by
hand, and the record of the package with them.

```
sudo rm /usr/local/bin/turboreld /usr/local/bin/turborel
sudo pkgutil --forget com.turborel.programs
```

The Windows installer puts both programs in
`C:\Program Files\Turborel\bin` and adds that folder to the system's
`PATH`, which a terminal opened afterwards finds. It is opened from
Explorer, or installed from a terminal.

```
msiexec /i turborel-0.1.0-x86_64-pc-windows-msvc.msi
```

A later release's installer replaces the release installed, and an
earlier one refuses to. Turborel is removed through Installed apps in
Settings, which takes its folder out of `PATH` again.

### Checking a download

The release's `SHA256SUMS` holds the SHA-256 of each of its files. A
file is checked against it in the folder it was downloaded to.

```
$ sha256sum --check --ignore-missing SHA256SUMS
turborel-0.1.0-x86_64-unknown-linux-gnu.tar.gz: OK
```

On macOS the same check is `shasum -a 256 --check --ignore-missing
SHA256SUMS`, and on Windows `Get-FileHash` prints a file's sum to compare
by eye.

A sum shows only that a file is the one the list names. Each file also
has an attestation, which GitHub signs, that it was built by Turborel's
release workflow from the commit of the release's tag. GitHub's
command-line client, from release 2.49, checks it.

@ATTEST@

A file changed after its build, or built by anything else, fails with
the reason, and nothing is printed as verified.

`SHA256SUMS` is also signed by Turborel Inc.'s release key, in
`SHA256SUMS.asc`, and the key's public half is the release's file
`turborel-release-key.asc`. A key taken from the release proves nothing
by itself, so its fingerprint is checked against the one printed here,
which this manual's history keeps.

```
Turborel Inc. Release Signing
Primary key fingerprint: BF18 9F09 CC6B A63E AC3F  70BA C3BC E897 7C11 06B0
```

The key is imported once, from the release's file or from
keys.openpgp.org, and the list's signature checked with it.
The signature is made by a subkey, so GnuPG prints a good signature with
the primary key's fingerprint, and that fingerprint must be the one
above. The key's name and address may change, and only the fingerprint
says which key it is. A list changed after it was signed is a bad
signature.

```
gpg --import turborel-release-key.asc
gpg --keyserver hkps://keys.openpgp.org --recv-keys BF189F09CC6BA63EAC3F70BAC3BCE8977C1106B0
gpg --verify SHA256SUMS.asc SHA256SUMS
```

Either of the first two lines is enough.

### Signatures on macOS and Windows

The macOS programs are signed with Turborel Inc.'s Developer ID and
notarized by Apple, and so are the packages. Each package carries its
notarization, stapled to it, so it installs on a machine with no network.
A program alone cannot carry one, so the first time a program from an
archive runs, macOS asks Apple for its notarization, and a machine with
no network then treats it as unsigned. A program the package installed
was never downloaded alone, and runs at once.

A signed package opens in the installer with no warning, and the lock at
the right of its window's title names Turborel Inc. `pkgutil
--check-signature` shows the same, and `spctl` shows Gatekeeper's answer.

```
pkgutil --check-signature turborel-0.1.0-aarch64-apple-darwin.pkg
spctl --assess --type install --verbose turborel-0.1.0-aarch64-apple-darwin.pkg
```

The Windows programs and the installer are signed with Turborel Inc.'s
certificate, with a timestamp, so the signature stays good after the
certificate expires. The installer's prompt for an administrator's
rights names Turborel Inc. as its publisher, and so does the Digital
Signatures tab of a program's properties. SmartScreen may still warn for
a while after a certificate is new, until enough downloads have given it
a reputation.

```
Get-AuthenticodeSignature turborel-0.1.0-x86_64-pc-windows-msvc.msi
```

A build whose signing was not set up is unsigned, as a build from source
is, and the release's notes say so. On macOS a browser marks what it
downloads, and Gatekeeper then refuses to open an unsigned package or run
an unsigned program, saying that Apple could not check it for malicious
software. Open Anyway, in Privacy and Security in System Settings, lets
it run once it has been refused. A terminal removes the mark instead,
and a download by `curl` makes none.

```
xattr -d com.apple.quarantine turboreld turborel
```

On Windows SmartScreen stops an unsigned installer with "Windows
protected your PC", and runs it after More info and Run anyway. The
prompt for an administrator's rights names its publisher as unknown. A
program taken from a downloaded zip carries the same mark, which
`Unblock-File` removes.

### Nightly builds

The nightly is not a release. It is for trying what main has before the
next release. Each change on main that passes every check is built for
the same platforms and published as the pre-release
[nightly](https://github.com/turborel/turborel/releases/tag/nightly). Each build replaces the one
before, so its files keep their addresses. A nightly opens the
databases releases made, and a database a nightly made may use a feature
an earlier release refuses. Its `SHA256SUMS` and attestations are
checked as a release's are, and it is signed by no certificate.

| Platform | File |
|---|---|
| Linux, x86-64 | [turborel-nightly-x86_64-unknown-linux-gnu.tar.gz](https://github.com/turborel/turborel/releases/download/nightly/turborel-nightly-x86_64-unknown-linux-gnu.tar.gz) |
| macOS, Apple silicon | [turborel-nightly-aarch64-apple-darwin.tar.gz](https://github.com/turborel/turborel/releases/download/nightly/turborel-nightly-aarch64-apple-darwin.tar.gz) |
| Windows, x86-64 | [turborel-nightly-x86_64-pc-windows-msvc.zip](https://github.com/turborel/turborel/releases/download/nightly/turborel-nightly-x86_64-pc-windows-msvc.zip) |

### The container image

The release is also a container image, `ghcr.io/turborel/turborel:0.1.0`,
for Linux on x86-64 and arm64. The tag `latest` names the newest release,
and `nightly` the newest nightly build. The image holds `turboreld`,
`turborel` and the license, and nothing else. It runs as user 65532.
The data lives in `/var/lib/turborel`, which should be kept on a volume.
Its labels give its title, version, source, documentation and license,
and its logo is the server's icon.

A new database has no users, so its owner is made first. The image has
no shell. The password is given on standard input, which `docker run -i`
passes through.

```
printf '%s\n' "$PASSWORD" | docker run -i --rm -v turborel:/var/lib/turborel \
    ghcr.io/turborel/turborel:0.1.0 --dir /var/lib/turborel/data user add ann --owner
```

A client outside the container sends its password only over TLS
([Users and Authentication](05-users.md#passwords)). The server is given
a certificate and its key from a directory mounted read-only.

```
docker run -d -p 7422:7422 -v turborel:/var/lib/turborel -v /etc/turborel/tls:/tls:ro \
    ghcr.io/turborel/turborel:0.1.0 --dir /var/lib/turborel/data --set SERVER.HOST=0.0.0.0 \
    --set SERVER.TLS=REQUIRED --set SERVER.TLS_CERTIFICATE=/tls/cert.pem --set SERVER.TLS_KEY=/tls/key.pem
turborel -h localhost -U ann --tls /etc/turborel/tls/ca.pem
```

A client inside the container needs no TLS. It reaches the server over a
Unix socket.

```
docker run -d --name turborel -v turborel:/var/lib/turborel ghcr.io/turborel/turborel:0.1.0 \
    --dir /var/lib/turborel/data --set SERVER.SOCKET=/var/lib/turborel/socket
docker exec -it turborel turborel --socket /var/lib/turborel/socket -U ann
```

Arguments after the image name go to `turboreld`
([Running the Server](02-turboreld.md)), and they replace the image's
own, so `--dir` is always given. A nightly image is tagged `nightly`, and
`sha-<commit>` stays on one build of main. Each image is started and
queried before it is published.

A release's image is signed with Sigstore's cosign, with no key of
Turborel's own. Its certificate names the workflow that built it and the
release's tag, and `cosign verify` checks it.

@COSIGN@

The image also has an attestation of its build, which
`gh attestation verify oci://ghcr.io/turborel/turborel:0.1.0 --repo
turborel/turborel` checks. A nightly image is neither signed nor
attested.

## Building from source

Turborel is built with Rust's cargo. Its crates need Rust 1.89 or later,
and `rust-toolchain.toml` names the toolchain a checkout builds with.

```
git clone https://github.com/turborel/turborel.git
cd turborel
cargo build --release -p turboreld -p turborel-cli
```

The tests run with `cargo test --workspace`, and `cargo xtask verify`
runs every check a change must pass.

`turboreld` allocates memory through jemalloc, whose source is in the
repository, on every platform but Windows' MSVC target, where it uses the
system's allocator. Building jemalloc needs a C compiler, `sh` and make
(GNU make on the BSDs) besides Rust.

The server may also be built on the system's allocator with
`--no-default-features`, which changes nothing else the server does.

```
cargo build --release -p turboreld --no-default-features
```

jemalloc's options, as jemalloc's manual names them, are set for one run
of the server by the environment variable `_TR_JE_MALLOC_CONF`, which
overrides what the build set. For example
`_TR_JE_MALLOC_CONF=dirty_decay_ms:10000 turboreld ...` lets freed pages
wait about ten seconds before they go back to the system.

## What is installed

Two programs are built, in `target/release`.

| Program | What it is |
|---|---|
| ![](../images/turboreld-icon.svg) `turboreld` | the server, which serves a database to many clients at once and manages its users |
| ![](../images/turborel-icon.svg) `turborel` | the command-line client |

Each is one file, with nothing else to install. Copy them where programs
are kept, as `/usr/local/bin`. Each prints its release.

On Windows each program carries its icon, shown beside its name above,
so Explorer and the taskbar show `turboreld.exe` and `turborel.exe` by
it. A build from source for Windows carries it too. On Linux and macOS
a program is a bare file, which shows no icon, and the archives install
nothing beside the programs.

```
$ turboreld --version
turborel 0.1.0
```

A program may instead embed the database. The crate `turborel` is the
database as a library, and `turborel-client` is the client library.
