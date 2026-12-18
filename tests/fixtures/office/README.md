# Office fixtures

Synthetic Office documents for the Office Oxide extension tests (D96). Everything here is
invented data: no real person, company, account or document.

They were generated against the pinned Office Oxide revision (`office-oxide.lock`, 0.1.17)
with that crate's own writers and test builders (`tests/common`), plus hand-assembled OOXML
packages for the hostile cases. Regenerate them by running the same generator against the
pinned source; the files are committed so the e2e image does not need a toolchain to build
them.

| File | What it is |
| --- | --- |
| `report.docx` | DOCX: heading, Unicode paragraphs (CJK, emoji, accented), a table, a bullet list, an embedded PNG, title/author metadata |
| `minimal.docx` | DOCX with one paragraph |
| `book.xlsx` | XLSX: two worksheets (numbers, booleans, Unicode, a line break in a cell, an embedded image), title/author metadata |
| `formulas.xlsx` | XLSX: formulas with cached values (`A2*2`, `SUM(A2:A3)`, string concatenation), booleans, Unicode, a second sheet |
| `review.pptx` | PPTX: two slides, title placeholders, bullets, an embedded image, speaker notes, a table |
| `minimal.pptx` | PPTX with one title-only slide |
| `legacy.doc` | Legacy Word (Word 97) document with two paragraphs |
| `legacy.xls` | Legacy Excel (BIFF8) workbook with a small grid |
| `legacy.ppt` | Legacy PowerPoint with two text slides |
| `large.docx` | DOCX with 400 paragraphs (bounded structured extraction) |
| `not-office.txt` | Plain text, not an Office file |
| `random.bin` | 2 KB of pseudo-random bytes |
| `empty.docx` | A zero-byte file |
| `truncated.docx` | The first third of `report.docx` |
| `encrypted.docx` | A CFB container shaped like an encrypted OOXML package (`EncryptionInfo`, `EncryptedPackage`) |
| `bomb.xlsx` | A worksheet whose part inflates to tens of MiB from a few KB (archive bomb; refused by the decompression bound) |
| `many-entries.docx` | A DOCX package with 3,000 extra small entries (entry-count bound) |
| `traversal.docx` | A DOCX package with an extra `../../escape.txt` entry (path traversal; nothing is extracted to disk) |
| `external.docx` | A DOCX with an external hyperlink and a linked image pointing at `http://127.0.0.1:1/` (never fetched) |
| `xxe.docx` | A DOCX whose XML declares an external entity referencing `file:///etc/passwd` (never resolved) |
| `macro.docm` | A macro-enabled DOCX package carrying a synthetic `vbaProject.bin` (flagged, never executed or extracted) |
| `injection.xlsx` | A worksheet whose cell text looks like spreadsheet formula injection (`=HYPERLINK(...)`, `@SUM(...)`, `+cmd|...`) — returned verbatim as data |
