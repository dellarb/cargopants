# Mail fixtures

Synthetic email messages for the Mail Parser extension tests (D97). Everything here is
invented data: no real person, company, account or message.

Regenerate them with `python3 tests/fixtures/mail/generate.py` (every byte is
deterministic); `hashes.json` holds the SHA-256 of each file. The expected attachment
bytes are derived from the same payload constants as the generator.

| File | What it is |
| --- | --- |
| `simple.eml` | Plain-text message: quoted-printable, UTF-8, one recipient, Message-ID and Date |
| `alternative.eml` | multipart/alternative with plain text and HTML; two To, a Cc, Reply-To; HTML contains remote `<img>` and `<script>` (never fetched or run) |
| `unicode-headers.eml` | RFC 2047 encoded-word Subject, From and To (accented, CJK, emoji) |
| `legacy-charset.eml` | Quoted-printable body in ISO-8859-1 |
| `attachments.eml` | multipart/mixed: base64 PDF, quoted-printable CSV, base64 text attachment |
| `inline-image.eml` | multipart/related: HTML with `cid:` image, an inline PNG with Content-ID, and a binary attachment |
| `embedded.eml` | multipart/mixed carrying a `message/rfc822` embedded message |
| `nested-multipart.eml` | multipart/mixed containing a multipart/alternative and a base64 PDF with an RFC 2047 encoded filename |
| `missing-headers.eml` | From only: no Subject, Date, Message-ID or To |
| `empty-body.eml` | Headers with an empty plain-text body |
| `malformed.eml` | Unparseable Date, broken multipart boundary, body that is not valid base64 (recoverable) |
| `missing-boundary.eml` | multipart/mixed without a closing boundary |
| `large-attachment.eml` | ~4.3 MiB with a 3 MiB base64 attachment |
| `large-body.eml` | 501,000-character plain-text body |
| `deep-nesting.eml` | multipart nested 30 levels (depth bound) |
| `many-parts.eml` | 300 tiny text/plain parts (part count) |
| `oversized-headers.eml` | 600 small headers plus a 300 KiB header and a 4 MiB total block (header bounds) |
| `hostile-names.eml` | Attachment filenames `../../etc/passwd`, `..\..\windows\system32\evil.exe`, `/etc/shadow`; HTML with external references |
| `not-a-message.txt` | Plain text with no header fields (malformed) |
