# Trusted add-ons

PDF Reader lets a stock PocketBase hook inspect a PDF or render a page
locally. The image includes the worker and a pinned PDFium build without
V8 or XFA. No download happens during a call. For a source build, run
`scripts/fetch-pdfium.sh` alongside `scripts/fetch-pocketbase.sh` before
building the image. The lock records the archive digest for each architecture.
Licences ship under `/usr/local/share/licenses/pdfium`.

## Enable one app

In the app's Variables tab, set **PDF Reader** to **on** and save. A host
can also send this body to `PATCH /api/v1/apps/{id}/variables`.

```json
{"variables":{"PLATFORM_ADDON_PDF_READER":{"value":"on"}}}
```

The setting defaults to `off`. Setting it to `off` or deleting it blocks the
next call, including on an existing connection. PocketBase keeps running.
A call already executing can finish. The grant covers all 16 operations for
all code in that app. An app key cannot grant access. Grants stay out of
backups, new imports start off and restores keep the current grant (D94).

## Call from a serving hook

The launcher sets `PLATFORM_ADDON_URL`. Use it only inside the worker.
The gateway identifies the app from the broker connection. No token, app
ID, network egress or public route is needed. Authenticate and authorize
users in your own hook before accepting a file. This example assumes
`e` is the authorized request event with a PDF upload named `document`.

```js
const base = $os.getenv("PLATFORM_ADDON_URL") + "/v1/addons";
const form = new FormData();
form.append("document", e.findUploadedFiles("document")[0]);
form.append("options", JSON.stringify({page: 1, scale: 1}));
const reply = $http.send({
    method: "POST", url: base + "/pdf-reader/render.page",
    body: form, timeout: 35
});
if (reply.statusCode !== 200) return e.json(reply.statusCode, reply.json);
return e.blob(200, "image/png", reply.body);
```

- `GET /v1/addons` returns `{"addons":[...]}` with each ID, name, API
  version, setting, limits and operations. Check both `granted` (app policy)
  and `available` (worker preflight). Each operation lists its default timeout.
- `POST /v1/addons/pdf-reader/{operation}` accepts multipart/form-data.
  Send one nonempty `document` file and optionally one `options` JSON object
  as text. Omit unused options. Unknown options and extra parts are refused.
  Send the file again for each operation. No document handle survives a call.
- Success is HTTP 200 with JSON except where marked below. Binary replies
  can carry JSON in the `Addon-Meta` header. Treat extracted data as
  untrusted. Never execute embedded files or follow links automatically.

## PDF Reader v1

Page numbers start at 1. Optional `pages` defaults to all pages and accepts
a number or a string such as `"1-3,7"`, `"5-"` or `"all"`. Results use
ascending page order. Use smaller ranges for long documents. Image and
attachment indices start at 0. Regions use upright page points from the
top left, for example `{"left":70,"top":60,"right":250,"bottom":100}`.
Boxes use that same order as an array.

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

For `render.page`, choose at most one of `scale` (0.01–32, default 2),
`dpi` (1–1200), `width`, `height` or `max_dimension` in pixels. Scale 1
means 72 dpi. Optional `background` is `white` or `transparent`.
`annotations` defaults to true and `grayscale` to false.

## Limits and failures

The private channel allows four connections per worker and 64 overall.
Excess connections can reset. Two PDF calls may run across the gateway,
including uploads. There is no queue. Uploads have 30 seconds, 32 MiB
for the PDF, 16 KiB for options and 64 KiB extra for multipart framing.
Output is limited to 16 MiB. Limits are 5,000 document pages, 100 selected
pages, 8,192 pixels per side, 16,777,216 pixels per image, 20,000 nodes and
50,000 coordinate characters. The operator can lower execution deadlines
with `<ENV>_ADDON_TIMEOUT_SECONDS`. Allow for upload time and the calling
hook's own timeout.

Read `error.code` and `error.message` on a refused operation.

| HTTP | Codes |
| --- | --- |
| 400 | `malformed_input`, `invalid_options` |
| 403 | `addon_not_granted` |
| 404 | `unknown_addon`, `unsupported_operation`, `not_found` |
| 408, 413 | `request_timeout`, `input_too_large` respectively |
| 422 | `malformed_document`, `encrypted_document`, `page_out_of_range`, `limit_exceeded` |
| 429 | `busy`. Retry after the indicated delay |
| 502, 503, 504 | `worker_failed`, `addon_unavailable`, `timeout` respectively |

Each call runs in a fresh process with its own identity, scratch directory,
1,536 MiB address-space limit, CPU limit and seccomp restrictions. The
worker receives bytes over pipes and cannot open network sockets. The
gateway discards worker stderr and does not record document contents or
options. Each call, including a refusal for a missing grant, adds one
lifecycle entry to the app's log with the add-on, operation, status, code,
output size and duration (D94). [Isolation limits](threat-model.md#trusted-add-ons-d94)
include world-readable image files when Landlock is unavailable.
