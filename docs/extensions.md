# Trusted extensions

Trusted extensions are engines bundled with the platform image that an app can
call from its own server-side hooks (D95). Each call runs one fresh, isolated
worker process: no network, no app data, no secrets, no persistent worker. The
host decides which apps may use which extension, and each release declares
which extensions it needs.

PDFium is the only bundled extension. The image includes its worker and a
pinned PDFium build without V8 or XFA. Nothing is downloaded at run time. For a
source build, run `scripts/fetch-pdfium.sh` alongside
`scripts/fetch-pocketbase.sh` before building the image; the lock records the
archive digest for each architecture. Licences ship under
`/usr/local/share/licenses/pdfium`.

## How access works

A call succeeds only when all of these hold. The gateway checks them in this
order on every call, from the platform database, so a change applies to the
next call:

| Check | Refusal |
| --- | --- |
| The extension is in the catalogue | `404 unknown_extension` |
| The host has not disabled it | `403 extension_disabled` |
| The host granted it to the app | `403 extension_not_granted` |
| The app's active release declares it | `403 extension_not_declared` |
| The operation exists | `404 unsupported_operation` |
| The worker can be isolated on this host | `503 extension_unavailable` |

The app's identity comes from the connection, never from the request. A call
already running when access changes is allowed to finish. A refusal never stops
or restarts the app.

## Declare extensions in a release

Add an `extensions` object to the release's `manifest.json`:

```json
{
  "version": "2.0.0",
  "pocketbase": "0.43.1",
  "extensions": {"pdfium": "required"}
}
```

- **`required`**: the release cannot be promoted unless the extension is known,
  available and enabled on this host, and granted to the app.
- **`optional`**: never blocks promotion. Use runtime discovery (below) to turn
  the feature on or off.

IDs are lowercase engine names (letters, digits, single hyphens, at most 64
characters, at most 32 entries). Upload checks the syntax only, so a release
can be staged on a host that lacks an extension: an unknown required
extension blocks promotion, an unknown optional one shows a warning. A
declaration never grants anything. Declarations are part of the immutable
release, and an app cannot change them at run time. There are no version
constraints.

A future release might declare both a required and an optional extension. This
is only an illustration: `office-oxide` is not bundled.

```json
{"extensions": {"pdfium": "required", "office-oxide": "optional"}}
```

## Grants and host enablement

Only a host key or host dashboard session can grant, revoke or approve an
extension. No app key can, including one with Administer App, so an app can
never grant itself access.

```sh
# Grant or revoke for one app (idempotent; the response says whether anything changed).
curl -X PUT    -H "Authorization: Bearer $HOST_KEY" "$MGMT/api/v1/apps/notes/extensions/pdfium"
curl -X DELETE -H "Authorization: Bearer $HOST_KEY" "$MGMT/api/v1/apps/notes/extensions/pdfium"

# One app's status: grant, active declaration, effective access.
curl -H "Authorization: Bearer $KEY" "$MGMT/api/v1/apps/notes/extensions"

# The host catalogue, and switching an extension off for every app.
curl -H "Authorization: Bearer $HOST_KEY" "$MGMT/api/v1/extensions"
curl -X PATCH -H "Authorization: Bearer $HOST_KEY" -H "Content-Type: application/json" \
     -d '{"enabled": false, "confirm": true}' "$MGMT/api/v1/extensions/pdfium"
```

- A grant persists independently of releases. If the active release stops
  declaring the extension, access goes but the grant stays and is shown as
  *granted, not declared*. A later release that declares it again reuses the
  grant without a new approval.
- Revocation deletes the grant. Nothing restores it automatically, including a
  rollback.
- Host enablement is separate from availability (the worker passes its
  isolation preflight) and from maturity (the experimental flag). Extensions
  are enabled by default. Disabling one that active releases require needs
  `confirm: true`; those apps keep running and list it in
  `unsatisfied_extensions`.
- Grants are never part of a backup archive. Restore keeps the current grants
  and import starts with none.

## Promote a release

Release views include an `extensions` object that compares the release with the
active one: `status` is `none`, `satisfied`, `optional_not_granted`,
`approval_required` or `blocked`, and each item says whether the declaration is
new, unchanged, now required, now optional or removed, and whether it is
granted, available and enabled.

Promotion uses the existing `PUT /api/v1/apps/{id}/active`:

```json
{
  "version": "2.0.0",
  "content_hash": "sha256:…",
  "extension_approvals": {"pdfium": true}
}
```

- With no new required grants, nothing changes: a Deploy key promotes as before.
- A required extension without a grant answers `409 extension_approval_required`.
  A host key approves it with `true`. An app key sending `true` gets
  `403 forbidden_scope`.
- A required extension that is unknown, unavailable or disabled answers
  `409 extension_unavailable`. No approval overrides it.
- Optional extensions never block. A host may grant one with `true`; anyone
  may decline with `false` or leave it out, so automated deploys work unchanged.
- `content_hash` is optional. When sent, it must match the stored release
  (`409 release_mismatch`).
- Approving an extension the release does not declare is
  `422 extension_approval_invalid`.

Approved grants are written in the same database transaction that makes the
release active. If the new release fails to start and the previous one is put
back, or the gateway stops mid-activation, no approved grant remains. Rollback
is the same request for an older release and is checked the same way.

## Call from a serving hook

The launcher sets `PLATFORM_EXTENSION_URL` for the app's worker. No token, app
ID, network egress or public route is needed. Authenticate and authorize users
in your own hook before accepting a file, and decide who may see the result.
This example assumes `e` is the authorized request event with a PDF upload
named `document`.

```js
const base = $os.getenv("PLATFORM_EXTENSION_URL") + "/v1/extensions";
const form = new FormData();
form.append("document", e.findUploadedFiles("document")[0]);
form.append("options", JSON.stringify({page: 1, scale: 1}));
const reply = $http.send({
    method: "POST", url: base + "/pdfium/render.page",
    body: form, timeout: 35
});
if (reply.statusCode !== 200) return e.json(reply.statusCode, reply.json);
return e.blob(200, "image/png", reply.body);
```

A server-side helper for PocketBase Base apps (`core_extensions.js`, wrapping
these same calls) is planned but not yet released; until it is, call the
channel directly as above.

- `GET /v1/extensions` returns `{"extensions":[...]}`: each extension's ID,
  name, description, versions, formats, limits and operations, plus
  `available`, `enabled`, `granted`, `declared` (`required`, `optional` or
  null) and `effective`. Enable an optional feature only when `effective` is
  true.
- `POST /v1/extensions/{extension}/{operation}` accepts multipart/form-data.
  Send one non-empty `document` file and optionally one `options` JSON object
  as text. Omit unused options. Unknown options and extra parts are refused.
  Send the file again for each operation. No document handle survives a call.
- Success is HTTP 200 with JSON except where marked below. Binary replies can
  carry JSON in the `Extension-Meta` header. Treat extracted data as untrusted.
  Never execute embedded files or follow links automatically.

## PDFium operations

Page numbers start at 1. Optional `pages` defaults to all pages and accepts a
number or a string such as `"1-3,7"`, `"5-"` or `"all"`. Results use ascending
page order. Use smaller ranges for long documents. Image and attachment
indices start at 0. Regions use upright page points from the top left, for
example `{"left":70,"top":60,"right":250,"bottom":100}`. Boxes use that same
order as an array.

| Operation | Options and result | Seconds |
| --- | --- | ---: |
| `document.info` | Page count, PDF version, metadata, permissions and feature flags | 10 |
| `pages.info` | Optional `pages`. Sizes, rotations, labels, boxes and counts | 10 |
| `text.extract` | Optional `pages`, `region` and `coordinates` (`none`, `words`, `chars`). Text per page, without OCR | 20 |
| `text.search` | Required `query`. Optional `pages`, `case_sensitive`, `whole_word`, `max_results` (default 100, up to 1000). Matches with positions | 20 |
| `render.page` | Required `page`. Optional `region`, sizing and display options below. PNG | 30 |
| `render.thumbnail` | Required `page`. Optional `max_size` (16–1024, default 256). PNG | 20 |
| `images.list` | Optional `pages`. Embedded images and their indices | 20 |
| `images.extract` | Required `page` and `index`. Optional `format` is `png` or `original` for stored bytes, which may require PDF filters | 30 |
| `outline.list` | Optional `max_depth`. Bookmarks and destinations | 10 |
| `links.list` | Optional `pages`. Links and detected URLs | 20 |
| `structure.get` | Optional `pages` and `max_depth`. Tagged structure | 20 |
| `annotations.list` | Optional `pages`. Annotations and text | 20 |
| `forms.get` | Optional `pages`. Fields and current values | 20 |
| `attachments.list` | Embedded file names, sizes and indices | 20 |
| `attachments.extract` | Required `index`. Download as `application/octet-stream` | 30 |
| `signatures.list` | Signature details only. No verification | 10 |

For `render.page`, choose at most one of `scale` (0.01–32, default 2), `dpi`
(1–1200), `width`, `height` or `max_dimension` in pixels. Scale 1 means 72 dpi.
Optional `background` is `white` or `transparent`. `annotations` defaults to
true and `grayscale` to false.

## Limits and failures

The private channel allows four connections per worker and 64 overall. Excess
connections can reset. Two PDFium calls may run across the gateway, including
uploads. There is no queue. Uploads have 30 seconds, 32 MiB for the PDF,
16 KiB for options and 64 KiB extra for multipart framing. Output is limited to
16 MiB. PDFium's own limits are 5,000 document pages, 100 selected pages, 8,192
pixels per side, 16,777,216 pixels per image, 20,000 nodes and 50,000
coordinate characters. The operator can lower execution deadlines with
`<ENV>_EXTENSION_TIMEOUT_SECONDS`. Allow for upload time and the calling hook's
own timeout.

Read `error.code` and `error.message` on a refused operation.

| HTTP | Codes |
| --- | --- |
| 400 | `malformed_input`, `invalid_options` |
| 403 | `extension_disabled`, `extension_not_granted`, `extension_not_declared` |
| 404 | `unknown_extension`, `unsupported_operation`, `not_found` |
| 408, 413 | `request_timeout`, `input_too_large` respectively |
| 422 | `malformed_document`, `encrypted_document`, `page_out_of_range`, `limit_exceeded` |
| 429 | `busy`. Retry after the indicated delay |
| 502, 503, 504 | `worker_failed`, `extension_unavailable`, `timeout` respectively |

## Security boundary

Each call runs in a fresh process with its own identity (outside the app
range), its own scratch directory, a 1,536 MiB address-space limit, a CPU
limit, no sockets of any family, no file data written (`RLIMIT_FSIZE` 0),
no inherited environment and seccomp restrictions. Landlock is added when the
host supports it and is not required. If the worker cannot be isolated, the
call fails closed and nothing runs. The worker receives bytes over pipes and
answers over pipes. The gateway discards worker stderr and does not record
document contents, file names or options. Executables, their files, arguments,
limits and isolation come only from the compiled catalogue, and the bundle is
checked to be root-owned and not writable by any other identity before every
call.

Memory is bounded per worker, not as a total for the container: two PDFium
calls can use up to about 3 GiB of address space together, beside the apps.
Size the container accordingly. See the [isolation limits](threat-model.md#trusted-extensions-d95),
including world-readable image files when Landlock is unavailable.

Each call, including a refused one, adds one lifecycle entry to the app's log
with the extension, operation, status, code, output size and duration. Grant
changes, promotion approvals and host enablement changes are logged to each
affected app.

## Migration from PDF Reader

Before D95, PDF access was the `PLATFORM_ADDON_PDF_READER` setting and the
`pdf-reader` add-on. The schema migration:

- gives every app whose setting was exactly `on` a `pdfium` grant, and nothing
  to any other app;
- records every release that app already had as declaring `pdfium` as
  optional, so it keeps working and can still be rolled back to;
- deletes the old setting.

Apps must change their code: use `PLATFORM_EXTENSION_URL`,
`/v1/extensions/pdfium/{operation}`, the `extension_*` error codes and the
`Extension-Meta` header. New releases need `"extensions": {"pdfium": …}` in
their manifest. An older archive that carries the old setting still imports,
without granting anything.

## Adding an extension

A second extension plugs into the same catalogue, grants, declarations,
promotion, UI and private API without changing them. Office Oxide
(`office-oxide`, Microsoft Office document extraction) is the expected next
one; this outline is all that is decided about it.

1. **Dependency.** Pin a reviewed upstream revision with a lock file and a
   checksum-verifying fetch or vendored build, as `pdfium.lock` and
   `scripts/fetch-pdfium.sh` do, for AMD64 and ARM64. No run-time downloads.
2. **Worker.** A small program in `extensions/<id>/` that speaks the worker
   protocol (`PROTOCOL_VERSION` in `src/extensions/mod.rs`): one request header
   and the document bytes on stdin, one response header and the payload on
   stdout. It re-checks every limit it is sent, never writes files outside its
   working directory, opens no sockets and never runs subprocesses.
3. **Catalogue entry.** One `Extension` in `CATALOGUE`: ID, name, description,
   versions, upstream URL, licence, formats and MIME types, architectures,
   experimental flag, worker and bundled files, operations with output types
   and timeouts, and limits (shared plus its own typed `engine` limits).
   Formats may overlap with other extensions.
4. **Isolation and resources.** The launcher's `extension` mode applies unchanged.
   Choose memory, CPU, concurrency and size limits from measurements.
5. **Packaging.** Build and install the worker in the Dockerfile next to
   `extensions/pdfium`, root-owned and read-only.
6. **Tests.** Functional tests through the e2e fixture app, the hostile-input
   and isolation probes, and the catalogue unit tests.
