# Installing

[Contents](README.md)

## Platforms

Turborel runs on Linux, macOS and Windows, and each is built and tested
on every change. What only one platform has is refused elsewhere, with a
message that says so. Unix sockets are of Linux and macOS alone, and
named pipes of Windows alone.

## Release 0.1.0

Turborel 0.1.0 is built for Linux (x86-64), macOS (Apple silicon) and
Windows (x86-64), and published as the release
[v0.1.0](https://github.com/turborel/turborel/releases/tag/v0.1.0).

| Platform | File |
|---|---|
| Linux, x86-64 | [turborel-0.1.0-x86_64-unknown-linux-gnu.tar.gz](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-x86_64-unknown-linux-gnu.tar.gz) |
| macOS, Apple silicon | [turborel-0.1.0-aarch64-apple-darwin.tar.gz](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-aarch64-apple-darwin.tar.gz) |
| Windows, x86-64 | [turborel-0.1.0-x86_64-pc-windows-msvc.zip](https://github.com/turborel/turborel/releases/download/v0.1.0/turborel-0.1.0-x86_64-pc-windows-msvc.zip) |

Each archive holds the two programs [What is installed](#what-is-installed)
describes. Before 1.0.0 a database made by one minor release may not open
with another ([VERSIONING.md](../../VERSIONING.md#before-100)).

### Nightly builds

The nightly is not a release. It is for trying what main has before the
next release. Each change on main that passes every check is built for
the same platforms and published as the pre-release
[nightly](https://github.com/turborel/turborel/releases/tag/nightly). Each build replaces the one
before, so its files keep their addresses. A nightly may not open a
database another build made.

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
