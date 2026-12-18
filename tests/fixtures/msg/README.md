# MSG fixtures

Synthetic Microsoft Outlook MSG (OLE compound file) messages for the MSG Parser
extension tests (D97). Everything here is invented data: no real person, company,
account or message. `generate.py` writes the `__substg` streams the upstream `msg_parser`
crate reads into a small stdlib-only compound-file writer; `hashes.json` holds the
SHA-256 of each file. Regenerate with `python3 tests/fixtures/msg/generate.py`.

| File | What it is |
| --- | --- |
| `simple.msg` | Subject, text body, sender and To recipient, transport headers with Message-ID and Date, delivery times |
| `recipients.msg` | Two To, one Cc and one Bcc recipient |
| `unicode.msg` | UTF-16 Subject, sender and recipient names (accented, CJK, emoji) |
| `html-body.msg` | `Html` property containing a remote `<img>` and `<script>` (never fetched or run) |
| `rtf-body.msg` | Compressed (LZFu) RTF carrying HTML through `\fromhtml1` (HTML body fallback) |
| `plain-rtf-body.msg` | Compressed RTF without HTML: no HTML body is reported |
| `attachments.msg` | A PDF, a text attachment and an inline PNG with a Content-ID |
| `embedded.msg` | An embedded MSG (attach method 5) with its own attachment, plus a sibling text attachment |
| `hostile-names.msg` | Attachment filenames `../../etc/passwd`, `/etc/shadow`, `..\..\windows\system32\evil.exe` |
| `missing-fields.msg` | No subject, sender or recipients |
| `large-attachment.msg` | A 3 MiB attachment |
| `many-attachments.msg` | 40 small attachments (listing/limit bound) |
| `truncated.msg` | The first 1536 bytes of `attachments.msg` (corrupt compound file) |
| `corrupt.msg` | Valid compound-file magic followed by nonsense (corrupt) |
| `not-a-message.txt` | A plain EML, not an MSG (malformed for this engine) |
