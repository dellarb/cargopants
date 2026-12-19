# Third-party software

The platform is built on open-source software. The project's own licence has not been
chosen yet (see "Project licence" below). The components below retain their
respective upstream licences and copyright notices.

| Component | Licence | Source |
| --- | --- | --- |
| PocketBase (the pinned stock runtimes shipped in the image, see [`pocketbase.lock`](pocketbase.lock)) | MIT | [PocketBase](https://github.com/pocketbase/pocketbase), [official downloads](https://ganigeorgiev.com/pocketbase/pocketbase) |
| Go runtime and standard library, and the libraries built into each PocketBase binary (including SQLite, the admin UI's vendored TinyMCE, Prism and icon assets) | BSD-3-Clause, MIT and others, with their own third-party notices embedded in the binary | [Go](https://github.com/golang/go), the [PocketBase](https://github.com/pocketbase/pocketbase) repository |
| Rust crates linked into the gateway binary (193 packages in `Cargo.lock`, including axum, hyper, tokio, reqwest, rustls and aws-lc-rs, rusqlite with bundled SQLite, zip, tar, flate2/zlib-rs, chacha20poly1305, sha2, unicode-normalization, icu_casemap, time and tower) | Predominantly MIT or Apache-2.0; also Apache-2.0-only, ISC, BSD-2-Clause and BSD-3-Clause, Zlib, Unicode-3.0, CDLA-Permissive-2.0, CC0-1.0, `Unlicense OR MIT`, and the composite `ISC AND (Apache-2.0 OR ISC) AND …` of `aws-lc-sys` | [crates.io](https://crates.io/), each crate's repository (the crate metadata records the SPDX expression) |
| `libseccomp` (linked into the `launcher` binary) | LGPL-2.1-only | [libseccomp](https://github.com/seccomp/libseccomp) |
| Debian trixie-slim runtime base, including `libseccomp2`, the C library and CA certificates | Various, including LGPL-2.1, GPL-2.0 with the OpenSSL exception, MIT, BSD and public-domain material | [Debian packages](https://packages.debian.org/), [Debian source mirror](https://deb.debian.org/debian/) |

The PocketBase binaries are the unmodified upstream release executables from
`ganigeorgiev.com/meta/pocketbase/pocketbase/download/v{version}/pocketbase_{version}_linux_{arch}.zip`,
pulled by the image build (or by `scripts/fetch-pocketbase.sh` for an offline
build) and SHA-256 verified against `pocketbase.lock`. No extension worker,
shared library or Python package is shipped; the bundled extension runtime
was removed (D103).

The Rust toolchain image (`rust:1.90-slim-trixie`) is a build stage only and is
not part of the runtime image.

## Project licence

The project's own code (gateway, dashboard, launcher, scripts, docs) carries no
`LICENSE` file yet, `Cargo.toml` declares no licence, and
`contract/openapi.yaml` currently marks it `LicenseRef-Proprietary`.
**AGPL-3.0-only is proposed** as the project licence and awaits the owner's
confirmation. Nothing in this repository assigns or grants a licence for the
project code until that is recorded; do not read this file as the licence.

## Notices and source in the container

Not shipped yet: the runtime image currently contains only the binaries, the
CA certificate bundle and the PocketBase runtimes. Once the licence is
confirmed, the intended layout is `/usr/share/doc/<binary>/` (the gateway's
`BINARY_NAME`, see `docs/naming.md`) holding this
document, the project's `LICENSE`, PocketBase's `LICENSE.md` and the licence
texts of the crates linked into the gateway; the Debian base packages already
keep their own `/usr/share/doc/<package>/copyright` files. `Cargo.lock`
records the exact crate versions and `pocketbase.lock` the exact PocketBase
versions and digests, so the corresponding sources can be obtained from
crates.io and `ganigeorgiev.com`.

## Packaging and licence gaps

Known gaps to close before a public release:

- **The project licence is unassigned.** No `LICENSE` file, no `license` field
  in `Cargo.toml`, and `LicenseRef-Proprietary` in the contract. AGPL-3.0-only
  is proposed for the owner to confirm.
- **No third-party licence or notice files are copied into the runtime image.**
  The `Dockerfile` copies binaries, the CA bundle and the runtimes only; it
  does not fetch PocketBase's `LICENSE.md`, collect the Rust crates' licence
  texts or install `/usr/share/doc/<binary>/`.
- **The build and runtime base images are pinned by digest only**
  (`rust:1.90-slim-trixie`, `debian:trixie-slim`). The exact Debian packages
  they pull in (libseccomp2, libc, CA certificates) and their licences are not
  recorded in the repository; they change whenever the digest is updated.
- **PocketBase's own third-party notices** (the admin UI's vendored assets
  and the Go modules in the binary) travel only inside the binary; their
  licences are not listed here individually.
- **PocketBase is fetched only from `ganigeorgiev.com`**; the SHA-256 digests
  in `pocketbase.lock` are the only integrity record.

Thank you to the maintainers and contributors of these projects.
