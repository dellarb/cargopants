# Third-party software

The platform is built on open-source software. The components below retain their
respective upstream licences and copyright notices.

| Component | Licence | Source |
| --- | --- | --- |
| cloudflared (optional public previews) | Apache-2.0 | [Cloudflare](https://github.com/cloudflare/cloudflared/tree/2026.12.2) |
| PocketBase (the pinned stock runtimes the gateway downloads; not shipped in the image, see [`pocketbase.lock`](pocketbase.lock)) | MIT | [PocketBase](https://github.com/pocketbase/pocketbase), [official downloads](https://ganigeorgiev.com/pocketbase/pocketbase) |
| Go runtime and standard library, and the libraries built into each PocketBase binary (including SQLite, the admin UI's vendored TinyMCE, Prism and icon assets) | BSD-3-Clause, MIT and others, with their own third-party notices embedded in the binary | [Go](https://github.com/golang/go), the [PocketBase](https://github.com/pocketbase/pocketbase) repository |
| Rust crates linked into the gateway binary (the packages in `Cargo.lock`, including axum, hyper, tokio, reqwest, rustls and ring, lettre, mailin, rusqlite with bundled SQLite, zip, tar, flate2/zlib-rs, chacha20poly1305, sha2, unicode-normalization, icu_casemap, time, jiff with its bundled time zone database, and tower) | Predominantly MIT or Apache-2.0; also Apache-2.0-only, ISC, BSD-2-Clause and BSD-3-Clause, Zlib, Unicode-3.0, CDLA-Permissive-2.0, CC0-1.0, `Unlicense OR MIT`, and `Apache-2.0 AND ISC` of `ring` | [crates.io](https://crates.io/), each crate's repository (the crate metadata records the SPDX expression) |
| `libseccomp` (linked into the `launcher` binary) | LGPL-2.1-only | [libseccomp](https://github.com/seccomp/libseccomp) |
| `restic` (installed in the runtime image from Debian) | BSD-2-Clause | [restic](https://github.com/restic/restic) |
| Debian trixie-slim runtime base, including `libseccomp2`, the C library and CA certificates | Various, including LGPL-2.1, GPL-2.0 with the OpenSSL exception, MIT, BSD and public-domain material | [Debian packages](https://packages.debian.org/), [Debian source mirror](https://deb.debian.org/debian/) |

The PocketBase binaries are the unmodified upstream release executables from
`ganigeorgiev.com/meta/pocketbase/pocketbase/download/v{version}/pocketbase_{version}_linux_{arch}.zip`,
downloaded by the running gateway when first needed (D137) and SHA-256 verified
against `pocketbase.lock`. A public mirror of the same unmodified archives, tried first
(D138), carries PocketBase's licence and notices. Only the test image carries copies, for its offline suite. No extension worker,
shared library or Python package is shipped; the bundled extension runtime
was removed (D103).

The Rust toolchain image (`rust:1.90-slim-trixie`) is a build stage only and is
not part of the runtime image.

## Project licence

The gateway, dashboard, launcher, scripts and documentation are licensed
under [AGPL-3.0-only](LICENSE). Upstream components keep their own licences.

## Notices and source in the container

The runtime image holds this document, the project's `LICENSE` and
`THIRD_PARTY_LICENSES.txt` (the Rust crates' licence texts, collected at build time) in
`/usr/share/doc/<binary>/`, where `<binary>` is the gateway's `BINARY_NAME` (see
[configuration names](docs/internals/naming.md)). The Debian packages keep their own
`/usr/share/doc/<package>/copyright` files. `Cargo.lock` records the exact crate versions and
`pocketbase.lock` the PocketBase versions and SHA-256 digests; the corresponding sources are
on crates.io, the Debian source mirror and the upstream repositories above.

Thank you to the maintainers and contributors of these projects.
