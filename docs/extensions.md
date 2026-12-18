# Trusted extensions

Trusted extensions are engines bundled with the platform image that an app can
call from its own server-side hooks (D95). Each call runs one fresh, isolated
worker process: no network, no app data, no secrets, no persistent worker. The
host decides which apps may use which extension, and each release declares
which extensions it needs.

Ten extensions are bundled (D95, D96, D97, D100, D101):

- **`pdfium`** — PDF inspection, extraction and rendering. The image includes its
  worker and a pinned PDFium build without V8 or XFA. Licences ship under
  `/usr/local/share/licenses/pdfium`.
- **`office-oxide`** — Microsoft Office document inspection and extraction (DOC,
  DOCX, XLS, XLSX, PPT, PPTX), experimental. The image includes its native Rust
  worker built from a pinned, checksum-verified Office Oxide source revision
  (`office-oxide.lock`). Licences ship under
  `/usr/local/share/licenses/office-oxide`.
- **`mail-parser`** — RFC 5322 and MIME email message inspection and extraction
  (EML and supported raw MIME messages). The image includes its native Rust
  worker built from the pinned `mail-parser` crates.io release
  (`mail-parser.lock`), Apache-2.0 OR MIT. Licences ship under
  `/usr/local/share/licenses/mail-parser`.
- **`msg-parser`** — Microsoft Outlook MSG message inspection and extraction
  (MSG), experimental. The image includes its native Rust worker built from the
  pinned `msg_parser` crates.io release (`msg-parser.lock`), MIT. Licences ship
  under `/usr/local/share/licenses/msg-parser`.
- **`rxing`** — QR code and barcode recognition from images (PNG, JPEG, WebP, BMP,
  TIFF), experimental. The image includes its native Rust worker built from the
  pinned `rxing` crates.io release (`rxing.lock`), Apache-2.0. Licences ship
  under `/usr/local/share/licenses/rxing`.
- **`openpyxl`**, **`python-docx`**, **`python-pptx`**, **`pypdf`** and **`reportlab`**
  (D101) — Excel workbooks (XLSX), Word documents (DOCX), PowerPoint presentations
  (PPTX) and PDFs: inspection, creation and editing of the Office formats, PDF
  inspection, merging, splitting, page edits, forms, bookmarks, attachments and
  encryption (pypdf), and PDF generation from structured content (reportlab). All
  five are experimental and are served by one Python worker
  (`extensions/python/document-worker`) run by the image's `python3`, with the
  engines installed from the pinned, hashed `extensions/python/requirements.txt`
  (amd64 and arm64 wheels only). Licences ship under
  `/usr/local/share/licenses/python-document`.

Nothing is downloaded at run time. For a source build, run
`scripts/fetch-pdfium.sh` and `scripts/fetch-office-oxide.sh` alongside
`scripts/fetch-pocketbase.sh` before building the image. The email workers and
the rxing worker are fetched from crates.io by Cargo during the image build:
their exact releases and every transitive crate are pinned, with the upstream
crate checksum, in `extensions/mail-parser/Cargo.lock`,
`extensions/msg-parser/Cargo.lock` and `extensions/rxing/Cargo.lock`, and
`mail-parser.lock` / `msg-parser.lock` / `rxing.lock` record the reviewed version
and checksum that a unit test keeps equal to the worker lock.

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

A release may declare both bundled extensions, one required and one optional:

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
  name, summary, description, versions, formats, limits and operations, plus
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

## Workspace invocation (D99)

Every app has a persistent **workspace**: the directory in
`PLATFORM_APP_WORKSPACE_DIR` (`pb_data/workspace`, private to the app). Create, read,
change and organise files there as you like. The workspace persists across restarts,
sleep, wake, release promotion and rollback, is included in backups and exports, comes
back with an import or restore, and is deleted with the app. What your own users or
agents may do with its files is your app's business; the platform grants no access to
anyone through it.

An extension call can name workspace files instead of carrying them. Same URL, same
grant, same checks; the body is JSON, not multipart:

```js
const base = $os.getenv("PLATFORM_EXTENSION_URL") + "/v1/extensions";
const reply = $http.send({
    method: "POST", url: base + "/pdfium/render.page", timeout: 60,
    headers: {"content-type": "application/json"},
    body: JSON.stringify({
        inputs: ["inbox/invoice.pdf"],
        options: {page: 1, scale: 1},
        output: {path: "previews/invoice-1.png"}
    })
});
// reply.json.outputs[0] = {path, size, sha256, content_type, created}
```

| Field | Meaning |
| --- | --- |
| `inputs` | Workspace-relative files and directories (at most 64). A directory means every regular file below it. Omit only for an operation that needs no input. |
| `recursive`, `suffixes` | Directory expansion: subdirectories (default true); keep only names ending in one of these, e.g. `[".pdf"]`. |
| `options` | The operation's own options, as in an inline call. |
| `access` | `read` (results in the response; the default without `output`), `read_output` (the default with `output`) or `read_write` (explicit in-place modification; never a default). |
| `output` | `{"path": "dir/file"}` for one input's one file, or `{"directory": "dir"}`: one file per input at `<dir>/<input's path>` plus `.json`, `.png`, `.jpg` or `.bin`. `overwrite: true` allows replacing existing regular files. |
| `on_error` | `fail` (default) or `continue`. |

The reply is JSON: `access`, `results` (one entry per input with `status`, `result` or
`output`, `meta`), `outputs` (every file written: path, size, SHA-256, content type,
`created`) and a `summary` (`inputs`, `succeeded`, `failed`, `outputs`). With `read`, each
JSON result is in the response; an operation whose result is binary (`render.page`,
`render.thumbnail`, `images.extract`, `attachments.extract`) must write it to an
`output`. Several inputs and directories run one after another, each in its own fresh
worker, under one concurrency slot. Extract email attachments by listing them
(`attachments.list` with `access: "read"`) and extracting each id to the path you choose
(`attachments.extract` with `output.path`).

**Behaviour.**

- **Read-only inputs stay unchanged.** Outputs go only where `output` says and never
  inside or around an input path.
- **No overwrite by default.** An existing output is `409 workspace_exists`, refused
  before any work where the name is known. With `overwrite: true` only regular files are
  replaced, atomically.
- **All or nothing.** Outputs are staged privately, then published together. A failed
  worker call, a timeout, a revoked grant or a changed input publishes nothing and leaves
  no staging behind. With `on_error: "continue"` the successful files are published and
  each failure is listed in `results`; the call still returns 200.
- **Concurrent writes.** Two invocations of one app may not overlap if either writes
  (`409 workspace_conflict`, retry). A file that changes while it is being read or between
  the read and the publication is `409 workspace_modified`.
- **In place.** `read_write` is for operations that modify documents: the selected files
  are read, the operation answers with the files it changes, creates or deletes inside the
  selection, and they are swapped in atomically together. Every file it replaces must still
  be exactly the file that was read; otherwise everything is swapped back and the call is
  `409 workspace_modified`. Do not write the selected files while it runs. The document
  operations (D101) are the ones that declare `read_write`: a writing call takes its
  selected files together, answers one produced document and replaces the single selected
  file in place (several files combined into one document need `read_output` with an
  `output`).
- **Produced documents (D101).** A writing operation (openpyxl `workbook.create`,
  `workbook.edit`, `template.fill`; python-docx `document.create`, `document.edit`,
  `template.fill`; python-pptx `presentation.create`, `presentation.edit`, `template.fill`;
  pypdf `pdf.merge`, `pdf.split`, `pdf.edit`; reportlab `pdf.generate`) answers with a
  document file under `read_output`, or replaces an input under `read_write`. With
  `output.path` that file is named by the request; with `output.directory` it keeps the
  first input's relative path (its path below a directory input, or its file name) with its
  extension replaced by the document's (`.pdf`, `.docx`, `.xlsx`, `.pptx`); `pdf.split`
  names each output itself (`part-001.pdf`, … or its `names`). A create or generate
  operation may also take no input at all (inline: no `document` part; workspace: omit
  `inputs`), and `reportlab capabilities` takes no document at all. The response's `outputs` list carries each file's `path`, `size`,
  `sha256`, `content_type` and `created`, like every other output.
- **Only the app's own files.** Paths are plain relative names: no `..`, empty or `.`
  parts, control characters or backslashes. A symbolic link, FIFO, socket, device,
  hard-linked file, file owned by another identity or a path through any of them is refused
  by name (`422 workspace_unsupported_entry`) and never followed; a path cannot leave the
  workspace or reach another app.

**Discovery.** `GET /v1/extensions` reports for each operation `invocation`
(`["inline"]` or `["inline", "workspace"]`) and `workspace`: `access` (`read`,
`read_output`, `read_write`), `inputs` (`none`, `file`, `files`, `directory`), `outputs`
(`api`, `file`, `directory`) and `process` (`each`: one worker call per file; `together`: one
call with every input, as the document operations declare). A top-level `workspace` object gives the directory variable and the
limits. An invocation never gets more than the operation declares (`422
workspace_unsupported`). The host's Extensions page lists the same per operation.

**Limits.** At most 64 input paths, 128 files, 10,000 directory entries, depth 32 and 512 MiB
of input per invocation; each file within the extension's own input limit (`422
workspace_limit_exceeded` beyond them); at most 512 output files and 256 MiB of staged
output; results returned in the response at most the extension's output limit; at most 300
seconds, each file within its operation's time limit; a 64 KiB request. One file is held in
memory at a time and the extension's concurrency, memory, CPU and output limits are
unchanged, so a workspace call cannot exceed what the same files sent inline could.

Workspace codes: `workspace_path_invalid` (400), `workspace_not_found` (404),
`workspace_unsupported_entry`, `workspace_output_invalid`, `workspace_limit_exceeded` and
`workspace_unsupported` (422), `workspace_exists`, `workspace_modified` and
`workspace_conflict` (409), `workspace_unavailable` (503). A failure of one worker call
keeps its usual code (`malformed_document`, `limit_exceeded`, …) with the input named in
`error.message` and `error.details.input`.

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

## Office Oxide operations

Office Oxide reads DOC, DOCX, XLS, XLSX, PPT and PPTX. The file name is never sent
or trusted: the format is identified from the bytes. Each call takes one document
and returns one result; no document handle survives a call. Results are bounded:
a document beyond a limit is cut, not failed, and says so in `warnings`,
`text_truncated`, `damage` and, for structured results, `truncated`/`more`.

| Operation | Options and result | Seconds |
| --- | --- | ---: |
| `document.info` | Format, metadata, sections (pages, sheets, slides), flags (`has_macros`, `has_digital_signature`, …), warnings and damage. No options | 10 |
| `text.extract` | Plain text of the whole document; a form feed (`\u{c}`) marks a page, worksheet or slide boundary. Optional `include_hidden`, `include_deleted`, `strict` | 30 |
| `text.markdown` | Markdown with headings, tables, lists and notes preserved. Optional `include_hidden`, `include_deleted`, `strict`, `embed_images` (off by default: images are alt text only) | 30 |
| `structure.get` | Bounded structured content (see below). Optional `max_elements` | 30 |
| `paragraphs.list` | Headings and paragraphs. Optional `section`, `in_table`, `offset`, `limit`, `include_hidden`, `include_deleted` | 30 |
| `tables.list` | Tables with rows, cells, spans, spreadsheet cell types and formula text. Same filter and paging options | 30 |
| `sheets.list` | A workbook's sheets: index, name, kind (`worksheet`, `chart`, `macro`, `dialog`), hidden, row count, and the defined names. XLS/XLSX only | 30 |
| `spreadsheet.cells` | One sheet's cells. Options `sheet` (default 0), `first_row`/`last_row`, `first_column`/`last_column`, `offset`, `limit`. Each cell: `row`, `column`, `reference`, `text`, `data_type`, `raw_number`, `number_format`, `formula` (text only, never calculated), spans. XLS/XLSX only | 30 |
| `slides.list` | A presentation's slides: `index`, `title`, `text`, `notes` (speaker notes), `hidden` and counts. Options `notes`, `offset`, `limit`. PPT/PPTX only | 30 |
| `images.list` | Embedded and linked images in document order: `index`, `section`, `alt_text`, `format`, `size`, `pixel_width`/`pixel_height`, `has_bytes`, `source_url` (linked, never fetched). Options `section`, `offset`, `limit` | 30 |
| `images.extract` | Required `index`. One embedded image's stored bytes: `image/png`, `image/jpeg`, else `application/octet-stream`. A linked image is `404 not_found` | 30 |

`structure.get` returns `sections` (index, title, kind, `element_count`, `hidden`,
`has_speaker_notes`) and `elements`, a flattened walk in document order where each
element is a typed object: `heading` (`level`, `text`, `runs`), `paragraph` (`text`,
`runs`, `style`), `table` (`row_count`, rows of cells with `text`, spans, `data_type`,
`formula`), `list` (`ordered`, `items`, `nested`), `image` (alt text, format), `list`,
`text_box`, `footnote`/`endnote` (id, marker, author, text), `code_block`,
`thematic_break`, `page_break`, `column_break`, `shape`, and `speaker_notes`.
`runs` carry `text` with `bold`, `italic`, `strikethrough`, `underline` and
`hyperlink` (described, never followed). The element set is a bounded projection:
`elements_truncated`, `text_truncated` and `warnings` say what was cut.

For a spreadsheet, `spreadsheet.cells` returns the cells as the document stores
them: `text` is the displayed text, `data_type` is `text`, `number`, `date`,
`boolean` or `error`, `raw_number` is the underlying number (an Excel date serial
for a date), and `formula` is the formula text beside its cached value. Nothing is
calculated: a cell without a cached value has no `text`. Cell text is returned
verbatim as data; a string such as `=HYPERLINK(...)` is never evaluated, and a
caller that writes cell text into a new file is responsible for escaping it.

For a presentation, `slides.list` includes speaker notes as `notes` and reports
`hidden` slides. For a word-processing document, `structure.get`,
`paragraphs.list` and `tables.list` cover headings, paragraphs, tables, lists,
text boxes and notes.

`document.info` metadata includes title, author, subject, keywords, description,
category, company, manager, created/modified, revision, content status, language,
custom properties, defined names and the `has_macros` and `has_digital_signature`
flags. A macro-enabled file (DOCM, XLSM, PPTM) is read as its base format; its
macros are flagged, never executed or extracted. An embedded attachment is not
extracted as a file (PDFium's `attachments.extract` has no Office equivalent).

## Mail Parser and MSG Parser operations

Both email engines (D97) expose the same four operations through the same channel as
PDFium and Office Oxide. `mail-parser` reads EML and raw MIME messages; `msg-parser`
reads Microsoft Outlook MSG files (experimental). Each operation takes one message and
returns one result; no handle survives a call. Nothing is inferred: a field the message
does not carry is `null`, and an empty recipient list is `null` where the engine cannot
tell it from a missing one (`msg-parser`).

| Operation | Options and result | Seconds |
| --- | --- | ---: |
| `inspect` | Metadata only: `format`, `message_id`, `subject`, `from`, `sender`, `to`, `cc`, `bcc`, `reply_to`, `message_date`, `delivery_date`, `content_type`, `body_formats` (`text`, `html`), `attachment_count`, `embedded_message_count`, `warnings`, `truncated`. Addresses are `{"name", "address"}` lists; `message_date` is the parsed message date (EML) or the submit/transport date the engine found (MSG) | 10 |
| `extract` | Everything `inspect` returns plus `text` and `html` (untrusted text; HTML is never rendered or fetched), `attachments` and `embedded_messages` descriptors, `headers` (relevant transport headers, raw), `text_truncated`, `html_truncated`, `body_truncated`, `body_lengths`, `listed`, `more`, `partial` and `warnings`. Options: `headers` (default true), `bodies` (default true), `max_text_chars` (at most the registered limit) | 20 |
| `attachments.list` | `attachments`: descriptors only, never bytes — `id`, `filename`, `content_type`, `size` (decoded bytes), `disposition` (`inline` or `attachment`), `inline`, `content_id`, `embedded_message`, `message_depth` | 10 |
| `attachments.extract` | Required option `id` from `attachments.list`. Returns the decoded bytes as `application/octet-stream` (inert: `nosniff`, `Content-Disposition: attachment`), with the descriptor and `message_id` in `Extension-Meta` | 20 |

### Identifiers, bodies and embedded messages

- **Attachment ids** are deterministic for the same message input. `mail-parser` uses the
  MIME tree position (`m.2`: the message root is `m`, its parts are numbered 1, 2, … in
  document order; a nested part adds a level). `msg-parser` uses the attachment index
  (`a.0`, `a.1`), and inside an embedded message `a.0.1`. Extracting an embedded message
  (`mail-parser`: `message/rfc822`; `msg-parser`: attach method 5, which is the nested MSG
  itself) returns its raw bytes; an embedded MSG's own attachments are reachable as
  `a.N.M`.
- **Bodies.** `text` is the plain-text body as decoded (EML: text/plain parts and
  multipart/alternative alternatives with their charsets; MSG: the `Text` property). `html`
  is the HTML body as text (EML: text/html parts; MSG: the `Html` property or the HTML
  embedded in a compressed-RTF body through its `\fromhtml1` projection). Plain RTF text
  is not decoded. Bodies of embedded messages are not inlined.
- **Headers.** `extract` adds the relevant transport headers (delivery, conversation,
  MIME and list headers — never all headers and never body content); `msg-parser` returns
  the message's `TransportMessageHeaders` block unfolded and bounded.
- **HTML is untrusted data.** It is returned as inert text; nothing is rendered or
  executed, scripts in it are returned verbatim and never run, and links, remote images
  and other external resources are described (their URLs are in the text), never fetched.
  No signature verification, sender authentication or trust classification is performed.
- **Embedded messages** are listed as descriptors (`embedded_message: true`) and can be
  extracted like any attachment; the walk opens at most `max_message_depth` levels.

### Limits

`mail-parser`: 50 MiB input, 50 MiB output, 256 MiB address space, two calls at once,
10 s for `inspect`/`attachments.list` and 20 s for `extract`/`attachments.extract`. Its own
registered bounds are: MIME nesting depth 20, 2,000 MIME parts, 1,000 headers per part
and 256 KiB of headers, 200 attachments, 32 MiB per attachment, 64 MiB total attachment
bytes, 4 levels of embedded messages, 4 Mi characters of body text, 64 KiB per header
value, 256 KiB of metadata text, 1,000 listed descriptors and 32 MiB per extracted
attachment. Beyond one of these a result is cut with a warning (`warnings` codes:
`header_bytes_exceeded`, `header_value_truncated`, `headers_truncated`, `metadata_truncated`,
`attachments_truncated`, `attachment_too_large`, `parts_truncated`, `body_truncated`,
`list_truncated`), never a crash; an attachment over the per-attachment limit is listed but
`attachments.extract` answers the `limit_exceeded` refusal (HTTP 422).

`msg-parser`: the same 50 MiB/50 MiB/256 MiB and 2 concurrency; the same attachment,
text and metadata bounds plus: 32 MiB decompressed RTF per message, 4 Mi characters of
RTF-extracted text, 256 KiB transport header block, 1,000 transport header fields, 16 KiB
per transport header value, 4 levels of embedded MSG messages. A compressed-RTF body whose
declared expanded size exceeds the limit is never decompressed (`rtf_truncated`).

## rxing operation (D100)

`rxing` recognises QR codes and barcodes in one image; its operation is `decode`
(JSON, 10 s). The image format is identified from the bytes, never a file name or
MIME type: PNG, JPEG, WebP, BMP and TIFF are decoded, and only the first frame of a
multi-frame file. The filename is never sent. Advertised barcode formats, each
validated by a generated fixture: `QR_CODE`, `DATA_MATRIX`, `AZTEC`, `PDF_417`,
`CODE_128`, `CODE_39`, `CODE_93`, `EAN_13`, `EAN_8`, `UPC_A`, `UPC_E`, `ITF`,
`CODABAR`.

Options (all optional, unknown fields refused): `formats` (a list of advertised
format names; omitted means all), `multiple` (default true: several codes per
image), `try_harder` (rxing's accuracy hint), `inverted` (also try the inverted
image), `max_results` (1–100, default 100) and `max_dimension` (16–4096: decode a
copy at most that many pixels on its longer side and map result points back to the
original pixels).

The result is `image` (`format`, the original `width` and `height`, `frames` 1,
`decoded`; when downscaled also `decoded_width` and `decoded_height`), `codes`,
`warnings` and `truncated`:

```json
{
  "image": {"format": "PNG", "width": 264, "height": 264, "frames": 1, "decoded": true},
  "codes": [{
    "format": "QR_CODE",
    "text": "https://example.com/hello",
    "encoding": "latin-1",
    "raw": {"base64": "aHR0cHM6Ly9leGFtcGxlLmNvbS9oZWxsbw==", "bytes": 25, "bits": 200, "encoding": "latin-1", "truncated": false},
    "points": [{"x": 32.5, "y": 32.5}, {"x": 232.5, "y": 32.5}, {"x": 32.5, "y": 232.5}, {"x": 232.5, "y": 232.5}],
    "orientation": null,
    "inverted": false,
    "metadata": {"error_correction_level": "M", "symbology_identifier": "]Q1"},
    "text_truncated": false,
    "payload_truncated": false
  }],
  "warnings": [],
  "truncated": false
}
```

- **Payloads are untrusted data.** `text` is what rxing decoded as text; `raw.base64`
  (RFC 4648 §4) is the raw payload bytes exactly as rxing reported them, for binary
  payloads that text conversion does not preserve. `raw.encoding` is `latin-1` when
  the text is a 1:1 mapping of the raw bytes (rxing's ISO-8859-1 interpretation of a
  QR byte segment) and `utf-8` otherwise; `encoding` is the same label for `text`.
  Nothing in a payload is opened, followed, executed or logged. A QR code's
  `raw.base64` is its byte segment; 1D numeric codes and QR numeric or alphanumeric
  modes have no raw bytes (`raw` is `null`).
- **Result points** are rxing's own `resultPoints`, in pixels of the image the
  decoder saw, x from the left and y from the top; with `max_dimension` they are
  mapped back to the original image's pixels. Their meaning is the format's: four
  points for a QR code (the three finder-pattern centres and one alignment point),
  two (start and end) for linear codes, eight for PDF 417, detector-dependent for
  Aztec and Data Matrix. `orientation` is rxing's clockwise degrees from upright
  when the detector reports it (`null` otherwise); `inverted` is true when rxing
  recognised the code in the inverted image. Nothing rxing did not report is added:
  there are no confidence scores or bounding boxes.
- **Metadata** carries what rxing attached, when present: `error_correction_level`,
  `symbology_identifier`, `possible_country`, `suggested_price`,
  `upc_ean_extension`, `issue_number`, `structured_append_sequence`,
  `structured_append_parity`, `mirrored`, `content_type`, `byte_segments_base64`
  (with `byte_segments_bytes`) and `other`. A value over the metadata bound is cut
  with `metadata_truncated`; a metadata type not listed is dropped with
  `metadata_truncated`.
- **No code found** is a successful result with `codes: []`. Warnings (with
  `warnings[].code` and a message): `payload_too_large` (a payload over 64 KiB:
  its text and raw bytes are withheld and `payload_truncated` is true),
  `results_truncated` (more results than `max_results` or the examined-results
  limit; `truncated` is true), `unsupported_format` (rxing reported a format the
  extension does not advertise), `text_truncated` (decoded text cut at the registered 16,384
  characters), `raw_truncated` (raw bytes cut at the registered 32 KiB),
  `metadata_truncated`, `downscaled` (the image was decoded downscaled).
- **Limits.** 20 MiB input, 1 MiB output, 256 MiB address space, two calls at once
  across the host, 10 s. Its own registered bounds: 10,000 pixels per side,
  20,000,000 pixels, an 80 MiB decoded RGBA buffer (checked from the header before
  any pixel is decoded), 64 KiB per payload, 16,384 characters of decoded text,
  32 KiB of raw bytes, 4 KiB per metadata value, 100 returned barcodes, 400
  examined results and 4,096 for `max_dimension`. A file beyond a limit answers
  `limit_exceeded` (HTTP 422); an image that is not one of the five formats, is
  truncated or is corrupt answers `malformed_document`.
- **Preprocessing** is rxing's own: its binarizer, detector and hints. There is no
  pipeline of ours and no retry beyond rxing's hints (`inverted` runs rxing once more
  over the inverted image). Rotated, inverted (with `inverted: true`), low-contrast
  and photographed barcodes are recognised to the extent rxing does; there is no
  OCR, no machine-learning model and no PDF input.

## Document operations (D101)

Five extensions share one Python worker and one operation pattern. The three Office formats
and `pypdf` have JSON inspection operations (`output` `application/json`, one file at a
time, never modifying the document) and document-writing operations (`output`
`application/octet-stream`, which answers with the document's bytes and its own content
type: `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`,
`...wordprocessingml.document` or `...presentationml.presentation`, or `application/pdf`;
`pdf.split` answers `application/json` with a list of files). `reportlab` only generates.

| Extension | Inspection (JSON) | Writing (document) |
| --- | --- | --- |
| `openpyxl` | `workbook.inspect`, `cells.read` | `workbook.create`, `workbook.edit`, `template.fill` |
| `python-docx` | `document.inspect`, `paragraphs.list`, `tables.list` | `document.create`, `document.edit`, `template.fill` |
| `python-pptx` | `presentation.inspect`, `slides.list` | `presentation.create`, `presentation.edit`, `template.fill` |
| `pypdf` | `document.inspect`, `forms.list`, `attachments.list` | `pdf.merge`, `pdf.split`, `pdf.edit` |
| `reportlab` | `capabilities` (takes no document) | `pdf.generate` |

Every option is optional unless the operation needs it; unknown fields are refused with
`invalid_options`. Every operation that reads or changes an existing document takes it as
the `document` part (inline) or its first `inputs` entry (workspace); with several workspace
inputs, name the document with the `document` option (an index or a path) and the rest are
assets. `workbook.create`, `document.create`, `presentation.create`, `pdf.generate` and
`capabilities` need no existing document. Images and extra
documents arrive as `options.assets` entries (`{"name", "base64"}` or `{"text"}`, never a
path) and are addressed as `{"asset": "logo"}` or `"@logo"`.

**Inspection** examples: `cells.read` takes `sheet`, `range`, `include` (`value`, `style`,
`comment`, `hyperlink`), `cached`, `include_empty` and `max_cells`; `paragraphs.list` and
`tables.list` take `contains`, `style`, `offset`, `limit` and `include_runs` or give whole
tables; `slides.list` takes `contains`, `layout`, `offset`, `limit` and `full`;
`document.inspect` (pypdf) takes `password`, `pages_limit` and `include_bookmarks`;
`pypdf` `forms.list` and `attachments.list` list field descriptors and attachment names and
sizes (never attachment bytes); `reportlab` `capabilities` takes an optional `character` and
reports the page sizes, fonts, which fonts cover that character, the content model and the
limits.

**Editing** takes a list of edits, each an object with an `op` and its arguments, applied
in order and written back into the whole document. Every engine refuses an unknown `op` or
an argument outside its range with `invalid_options`.

- **openpyxl** `workbook.edit`: `add_sheet`, `rename_sheet`, `delete_sheet`, `move_sheet`,
  `copy_sheet`, `set_sheet` (state, tab colour, zoom, gridlines, headers, right-to-left,
  freeze panes, auto filter, protection), `set_cells`, `set_range`, `append_rows`,
  `clear_range`, `style_range`, `merge`, `unmerge`, `dimensions` (column widths and row
  heights), `insert_rows`/`delete_rows`/`insert_cols`/`delete_cols`, `add_table`,
  `remove_table`, `define_name`, `remove_name`, `validation`, `conditional_format`,
  `clear_conditional_formats`, `page_setup`, `add_chart`, `remove_charts`, `add_image`,
  `remove_images`, `hyperlink`, `comment`, `properties`. Cell values are typed: a number
  stays a number, and `{"formula": "SUM(A1:A3)"}` (stored as text, never calculated),
  `{"date": …}`, `{"datetime": …}` or `{"time": …}` keep their cell type. `workbook.create`
  takes `sheets` (each a name or `{name, rows, start, style, state, tab_color, columns,
  freeze_panes, auto_filter}`), `edits`, `properties`, `assets` and `allow_loss`.
- **python-docx** `document.edit`: `add_paragraph`, `add_heading`, `add_list` (`kind`
  `bullet` or `number`, or `ordered: true`), `add_table`, `add_table_row`,
  `delete_table_row`, `set_cell`, `add_image`, `add_page_break`, `add_section`,
  `section_setup`, `header_footer`, `set_style`, `set_paragraph`, `replace_text` (across
  run boundaries), `move_block`, `delete_block`, `comment`, `properties`. `document.create`
  takes `blocks` (a string or an object with `type`: `paragraph`, `heading`, `list`,
  `table`, `image`, `page_break`, `section`), `properties`, `page`, `styles`,
  `default_font`, `header`, `footer`, `assets` and `allow_loss`.
- **python-pptx** `presentation.edit`: `add_slide`, `move_slide`, `delete_slide`,
  `duplicate_slide` (a slide's chart and its workbook are copied as new parts and deleting
  a slide removes the parts only it used), `set_text`, `add_textbox`, `add_shape`,
  `add_image`, `add_table`, `set_table_cell`, `add_chart`, `update_chart`, `set_notes`,
  `set_background`, `delete_shape`, `format_shape`, `replace_text`, `properties`,
  `slide_size`. `presentation.create` takes `slides` (each `{layout, title, placeholders,
  notes, background, elements}` with `elements` of `textbox`, `shape`, `image`, `table` or
  `chart`), `slide_size`, `edits`, `properties` and `assets`. Layouts are named as the
  presentation names them (e.g. `Title Slide`, `Title and Content`) or by index.
- **pypdf** `pdf.edit`: `extract`, `remove`, `reorder`, `rotate`, `crop`, `overlay`,
  `underlay`, `watermark`, `fill_form`, `metadata`, `bookmarks`, `attach`, `detach`,
  `encrypt`, `decrypt`, `insert_blank`, `merge` (graft pages from another document).
  `pdf.merge` takes the PDFs in order (inline: `document` plus `asset:<name>` parts, or
  `document` naming the first), optional `passwords`, `bookmark`, `blank_page` and
  `metadata`. `pdf.split` takes `mode` (`each`, `ranges` with `ranges`, `chunks` with `size`
  and optional `range`), optional `names` and `metadata`, and answers the files.
- **reportlab** `pdf.generate` takes `content` (a list of blocks: `heading`, `paragraph`,
  `list`, `table`, `image`, `page_break`, `spacer`, `divider`), `positioned` (elements on a
  page: `text`, `image`, `shape`, `line`, `chart` of type `bar`, `line` or `pie`), page setup
  (`page_size`, `margins`, `header`, `footer`, `first_page`, `background`), document
  properties (`title`, `author`, `subject`, `keywords`, `creator`, `metadata`) and
  `assets`. Headers and footers may use `{page}` and `{pages}`. Inline markup in paragraph
  and heading text is limited to `<b>`, `<i>`, `<u>`, `<br/>`, `<super>`, `<sub>` and
  `<font color="…">`; any other tag is `invalid_options` and literal `<`, `>` and `&` are
  safe.

`template.fill` (all four formats) replaces `{{ name }}` placeholders with `values`
(dotted names reach nested objects), `missing` selects `error` (the default), `keep` or
`empty`, and `repeat` (a table row or worksheet row, or `repeat_slides` for a whole slide)
clones the template row or slide once per item with `{{ key.field }}` placeholders.

**Fidelity (the rule that can refuse an edit).** Content the engine would silently drop
or invalidate on a round trip is refused (`422 unsupported_content`) unless the call passes
`allow_loss: true`, which accepts the loss and reports it in `warnings` naming what was
dropped. Macro-enabled packages are refused outright and macros are never kept or run. A
digital signature is refused without `allow_loss` because any edit invalidates it. For the
Office formats the guard compares the package parts before and after the save: parts of a
kind that openpyxl, python-docx or python-pptx cannot keep (ActiveX, embedded objects,
pivot tables, slicers, timelines, connections, SmartArt, web extensions, form controls,
custom XML, VML drawings, OLE objects, chart style parts, printer settings, thumbnails) that
would disappear are reported as `content_dropped` or refused. Warnings name other caveats:
`dangling_references` (a deleted sheet that formulas still name), `rename_scope` (a renamed
sheet's references were rewritten, other places were not), `formula_placeholder` (a
placeholder inside a formula), `references_not_adjusted`, `copy_scope`,
`attachment_not_copied`, `no_match`, `tracked_changes`, `placeholders_unfilled`,
`risky_formula` and `external_reference_formula` (stored as text, never evaluated).

**PDF encryption (pypdf).** An encrypted PDF is refused (`422 encrypted_document`) unless
the call supplies `password` (an empty string for a permissions-only document); a wrong
password is `invalid_options`. Editing an encrypted document with the password writes the
result unencrypted unless the edits re-`encrypt` it. `encrypt` accepts `rc4-128` (the
default) and `rc4-40`; `aes-128` and `aes-256` need the optional `cryptography` package the
pinned requirements do not bundle and are refused with a message saying so. The optional
`permissions` object takes `print`, `modify`, `copy`, `annotate`, `forms`, `extract`,
`assemble` and `print_high_quality` booleans (all allowed unless false).

**Bound typed limits.** From the extension's registered limits: `max_package_bytes`
(128 MiB of a decompressed Office package), `max_package_entries` (20,000),
`max_compression_ratio` (100:1 for entries over 1 MiB, checked from the zip header before
any decompression), `max_operations` (2,000 edits per call), `max_cells` (200,000 cells in
one `cells.read`), `max_blocks`, `max_tables`, `max_table_rows`, `max_slides`,
`max_shapes`, `max_image_bytes` (8 MiB), `max_images` (200), `max_text_chars` (4 Mi
characters), `max_series_points` (50,000), `max_assets` (64), `max_pages` (5,000 for
pypdf, 1,000 for reportlab), `max_forms`, `max_attachments` (500), `max_attachment_bytes`
(16 MiB) and `max_outputs` (64 files from one split). A result beyond a limit answers
`limit_exceeded` (422); a document that cannot be read answers `malformed_document`; an
option that is wrong answers `invalid_options`; an edit the engine cannot keep answers
`unsupported_content`.

**Passive by construction.** Documents arrive as bytes and are parsed from memory; macros,
embedded scripts, formulas and JavaScript are never executed, formula results are never
calculated, external links and references are never fetched, and nothing is written to disk.
Images come only from the supplied assets. Nothing is logged; error messages carry a bounded
excerpt of a value, never the document.

## Limits and failures

The private channel allows four connections per worker and 64 overall. Excess
connections can reset. Two calls of one extension may run across the gateway,
including uploads. There is no queue. Uploads have 30 seconds, 16 KiB for
options and 64 KiB extra for multipart framing. The operator can lower execution
deadlines with `<ENV>_EXTENSION_TIMEOUT_SECONDS`. Allow for upload time and the
calling hook's own timeout.

rxing: 20 MiB input, 1 MiB output, 256 MiB address space, 10 seconds, two calls at
once, and the registered bounds listed under "rxing operation".

The document extensions (D101): 20 MiB input and output for `openpyxl` and `python-docx`,
20 MiB input and 32 MiB output for `python-pptx` and `reportlab`, 32 MiB each way for
`pypdf`; 512 MiB address space; two calls at once; 10 to 30 seconds per inspection, create
or generate call and 45 seconds for edits, merges, splits and template fills, and the
registered bounds listed under "Document operations" below.

PDFium: 32 MiB input, 16 MiB output, 1,536 MiB address space, and its own limits
of 5,000 document pages, 100 selected pages, 8,192 pixels per side, 16,777,216
pixels per image, 20,000 nodes and 50,000 coordinate characters.

Office Oxide: 50 MiB input, 50 MiB output, 768 MiB address space, 30 seconds per
operation (its operations allow up to 30 s). The address-space ceiling is 768 MiB
rather than 256 MiB because a measured 1.8 MB dense workbook (20,000 rows x 20
cells) peaks near 390 MiB resident and aborts under 256 MiB; two Office Oxide calls
at once stay within the container's memory budget beside PDFium's two. Its own bounds are the registered
typed limits: 256 MiB decompressed per OOXML package, 64 MiB per part, 20,000
entries, inflate ratio 100, embedded-package depth 1 (8 packages per document),
8 Mi characters of multiplied text (spreadsheet cell fan-out, shared headers and
notes), a 96 MiB memory budget, 500 sections, 20,000 text units, 50,000
structured nodes, 4 Mi characters of structured text and 8 MiB per extracted
image. A document over one of these is cut, never failed, with the cut reported;
`strict: true` on `text.extract` or `text.markdown` turns an incomplete result
into the `limit_exceeded` refusal (HTTP 422).

Read `error.code` and `error.message` on a refused operation.

| HTTP | Codes |
| --- | --- |
| 400 | `malformed_input`, `invalid_options` |
| 403 | `extension_disabled`, `extension_not_granted`, `extension_not_declared` |
| 404 | `unknown_extension`, `unsupported_operation`, `not_found` |
| 408, 413 | `request_timeout`, `input_too_large` respectively |
| 422 | `malformed_document`, `encrypted_document`, `page_out_of_range`, `section_out_of_range`, `limit_exceeded` (rxing: `malformed_document` for an unsupported, corrupt or truncated image, `limit_exceeded` for dimensions, memory, payload or result bounds) |
| 429 | `busy`. Retry after the indicated delay |
| 502, 503, 504 | `worker_failed`, `extension_unavailable`, `timeout` respectively |

## Security boundary

Each call runs in a fresh process with its own identity (outside the app
range), its own scratch directory, an address-space limit (1,536 MiB for PDFium,
768 MiB for Office Oxide, 256 MiB for each email worker and for rxing), a CPU limit, no sockets of any family, no file data
written (`RLIMIT_FSIZE` 0), no inherited environment and seccomp restrictions. Landlock is added when the
host supports it and is not required. If the worker cannot be isolated, the
call fails closed and nothing runs. The worker receives bytes over pipes and
answers over pipes. The gateway discards worker stderr and does not record
document contents, file names or options. Executables, their files, arguments,
limits and isolation come only from the compiled catalogue, and the bundle is
checked to be root-owned and not writable by any other identity before every
call.

Memory is bounded per worker, not as a total for the container: two PDFium
calls can use up to about 3 GiB of address space together, two Office Oxide
calls up to about 1.5 GiB, and two rxing calls up to 512 MiB, beside the apps. Size the container accordingly. See
the [isolation limits](threat-model.md#trusted-extensions-d95), including
world-readable image files when Landlock is unavailable.

Office Oxide is passive by construction: the document arrives as bytes and is
opened from memory, never from a file; macros are flagged, never executed; links,
external references, linked images and XML external entities are never fetched or
resolved; formulas are never calculated; nothing is written to disk and no socket
is opened.

The email workers are passive too (D97): the message arrives as bytes and is parsed
from memory; filenames and header values are untrusted metadata and never used as
filesystem paths or logged; HTML, scripts, macros and embedded content are never
executed or rendered; remote images, links and external resources are never fetched;
attachments are never auto-unpacked and no other extension is invoked on a result;
nothing is written to disk and no socket is opened. Each email call is bounded by
its typed limits (nesting depths, part/attachment/header counts and sizes, decoded
output, RTF decompression) and fails closed if its isolation preflight fails.

The rxing worker is passive too (D100): the image arrives as bytes and is decoded from
memory; decoded barcode payloads are untrusted data returned to the caller — no URL is
opened, nothing is fetched, no command is run, no payment or network action is taken and
payload contents are never logged; the first frame of a multi-frame image only is decoded;
dimensions and the decoded buffer are bounded from the header before any pixel is decoded;
nothing is written to disk and no socket is opened.

A workspace invocation changes none of this for the worker (D99). The gateway, not the
worker, reads the named files and writes the results: it resolves every path one
component at a time from the workspace's own directory handle without following links,
stages outputs in a directory the app cannot enter, and publishes them with atomic
renames, so the worker still receives bytes over pipes and answers over pipes, has no
filesystem access beyond its empty job directory, and keeps nothing after the call. The
identity, seccomp, resource and optional Landlock settings are the same with and without
a workspace.

Each call, including a refused one, adds one lifecycle entry to the app's log
with the extension, operation, status, code, output size and duration (and, for a
workspace call, the mode and input and output counts, never a path). Grant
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

A further extension plugs into the same catalogue, grants, declarations,
promotion, UI and private API without changing them; Office Oxide (`office-oxide`,
D96), the two email engines (`mail-parser`, `msg-parser`, D97) and `rxing` (D100)
were added this way.

1. **Dependency.** Pin a reviewed upstream revision with a lock file and a
   checksum-verifying fetch or vendored build, as `pdfium.lock` and
   `scripts/fetch-pdfium.sh` do, for AMD64 and ARM64. No run-time downloads.
2. **Worker.** A small program in `extensions/<id>/` that speaks the worker
   protocol (`PROTOCOL_VERSION` in `src/extensions/mod.rs`): one request header
   and the document bytes on stdin, one response header and the payload on
   stdout. It re-checks every limit it is sent, never writes files outside its
   working directory, opens no sockets and never runs subprocesses.
3. **Catalogue entry.** One `Extension` in `CATALOGUE`: ID, name, summary (one short
   phrase for lists, D102), description (the full sentence), versions, upstream URL, licence,
   formats and MIME types, architectures,
   experimental flag, worker and bundled files, operations with output types
   and timeouts, and limits (shared plus its own typed `engine` limits).
   Formats may overlap with other extensions.
4. **Isolation and resources.** The launcher's `extension` mode applies unchanged.
   Choose memory, CPU, concurrency and size limits from measurements.
5. **Packaging.** Build and install the worker in the Dockerfile next to
   `extensions/pdfium`, root-owned and read-only.
6. **Workspace.** Every operation built with `op()` supports workspace invocation over one
   file at a time with no further work. An operation that produces several files, takes no
   input, or modifies files declares its own `WorkspaceCaps` (`process: Together`,
   `Access::ReadWrite`, …) and its worker protocol answers with the files; the engine in
   `src/extensions/invoke.rs` already handles those shapes and the unit tests exercise
   them with fixtures.
7. **Tests.** Functional tests through the e2e fixture app, the hostile-input
   and isolation probes, and the catalogue unit tests.
