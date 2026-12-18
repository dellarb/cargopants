#!/usr/bin/env python3
"""Generate the synthetic EML fixtures for the Mail Parser extension tests (D97).

Everything here is invented data: no real person, company, account or message. The files
are committed so the e2e image does not need a generator; run this script to regenerate
them (every byte is deterministic: fixed dates, fixed payloads).

    python3 tests/fixtures/mail/generate.py
"""
import base64
import hashlib
import quopri
from email.header import Header
from pathlib import Path

HERE = Path(__file__).resolve().parent
BOUNDARY = "synthetic-boundary-7d2c"

# Deterministic binary payloads.
def pattern(n, seed=0):
    out = bytearray()
    i = seed
    while len(out) < n:
        out.append(((i * 37 + 11) % 251) + 1)
        i += 1
    return bytes(out)

PNG = b"\x89PNG\r\n\x1a\n" + pattern(64, 1)
PDF = b"%PDF-1.4\n" + pattern(128, 2) + b"\n%%EOF\n"
TXT = b"Synthetic attachment: hello from the mail fixture.\n"
CSV = b"name,qty\nwidget,3\n"
BIG = pattern(3 * 1024 * 1024, 3)

def b64(data, per_line=76):
    s = base64.b64encode(data).decode()
    return "\r\n".join(s[i:i + per_line] for i in range(0, len(s), per_line))

def qp(data):
    return quopri.encodestring(data).decode().replace("\n", "\r\n")

def message(headers, body):
    head = "\r\n".join(headers) + "\r\n\r\n"
    if isinstance(body, str):
        body = body.encode()
    return head.encode() + body

def multipart(subtype, boundary, parts, extra=()):
    out = b""
    for part in parts:
        if isinstance(part, str):
            part = part.encode()
        out += b"--" + boundary.encode() + b"\r\n" + part + b"\r\n"
    out += b"--" + boundary.encode() + b"--\r\n"
    return out

FILES = {}

FILES["simple.eml"] = message([
    "From: Ada Lovelace <ada@example.test>",
    "To: Grace Hopper <grace@example.test>",
    "Subject: Simple synthetic message",
    "Date: Thu, 01 Jan 2026 09:30:00 +0000",
    "Message-ID: <simple-1@example.test>",
    "Content-Type: text/plain; charset=utf-8",
    "Content-Transfer-Encoding: quoted-printable",
], "Hello Grace,\r\n\r\nThis is a simple synthetic message with a caf=C3=A9 and a long line that is =\r\nfolded by quoted-printable.\r\n")

FILES["alternative.eml"] = message([
    "From: Ada Lovelace <ada@example.test>",
    "To: Grace Hopper <grace@example.test>, Alan Turing <alan@example.test>",
    "Cc: Edsger Dijkstra <edsger@example.test>",
    "Reply-To: Secretary <secretary@example.test>",
    "Subject: Alternative synthetic message",
    "Date: Fri, 02 Jan 2026 10:00:00 +0200",
    "Message-ID: <alternative-1@example.test>",
    'Content-Type: multipart/alternative; boundary="' + BOUNDARY + '"',
], multipart("alternative", BOUNDARY, [
    b"Content-Type: text/plain; charset=utf-8\r\n\r\nPlain synthetic body.\r\nSecond line.",
    b"Content-Type: text/html; charset=utf-8\r\n\r\n<html><body><p>HTML synthetic body.</p><img src=\"http://127.0.0.1:1/remote.png\" alt=\"remote\"><script>alert(1)</script></body></html>",
]))

FILES["unicode-headers.eml"] = message([
    "From: =?UTF-8?Q?Caf=C3=A9_Sender?= <cafe@example.test>",
    "To: =?UTF-8?B?" + base64.b64encode("日本語 Receiver".encode()).decode() + "?= <jp@example.test>",
    "Subject: =?UTF-8?Q?R=C3=A9sum=C3=A9_=E2=80=94_=F0=9F=98=80?=",
    "Date: Sat, 03 Jan 2026 11:00:00 -0500",
    "Message-ID: <unicode-1@example.test>",
    "Content-Type: text/plain; charset=utf-8",
], "Unicode body: café, 日本語, 😀\r\n")

FILES["legacy-charset.eml"] = message([
    "From: Legacy Sender <legacy@example.test>",
    "To: Receiver <receiver@example.test>",
    "Subject: Legacy charset",
    "Date: Sun, 04 Jan 2026 12:00:00 +0000",
    "Message-ID: <legacy-1@example.test>",
    "Content-Type: text/plain; charset=iso-8859-1",
    "Content-Transfer-Encoding: quoted-printable",
], "Caf=E9 na=EFve r=E9sum=E9\r\n")

FILES["attachments.eml"] = message([
    "From: Ada Lovelace <ada@example.test>",
    "To: Grace Hopper <grace@example.test>",
    "Subject: Message with synthetic attachments",
    "Date: Mon, 05 Jan 2026 13:00:00 +0000",
    "Message-ID: <attachments-1@example.test>",
    'Content-Type: multipart/mixed; boundary="' + BOUNDARY + '"',
], multipart("mixed", BOUNDARY, [
    b"Content-Type: text/plain; charset=utf-8\r\n\r\nSee the attached synthetic files.",
    b"Content-Type: application/pdf; name=\"report.pdf\"\r\nContent-Disposition: attachment; filename=\"report.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\n" + b64(PDF).encode(),
    b"Content-Type: text/csv; name=\"data.csv\"\r\nContent-Disposition: attachment; filename=\"data.csv\"\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n" + qp(CSV).encode(),
    b"Content-Type: text/plain; name=\"notes.txt\"\r\nContent-Disposition: attachment; filename=\"notes.txt\"\r\nContent-Transfer-Encoding: base64\r\n\r\n" + b64(TXT).encode(),
]))

FILES["inline-image.eml"] = message([
    "From: Ada Lovelace <ada@example.test>",
    "To: Grace Hopper <grace@example.test>",
    "Subject: Message with an inline image",
    "Date: Tue, 06 Jan 2026 14:00:00 +0000",
    "Message-ID: <inline-1@example.test>",
    'Content-Type: multipart/related; boundary="' + BOUNDARY + '"',
], multipart("related", BOUNDARY, [
    b"Content-Type: text/html; charset=utf-8\r\n\r\n<html><body><p>Inline image below.</p><img src=\"cid:logo-1@example.test\"></body></html>",
    b"Content-Type: image/png; name=\"logo.png\"\r\nContent-Disposition: inline; filename=\"logo.png\"\r\nContent-ID: <logo-1@example.test>\r\nContent-Transfer-Encoding: base64\r\n\r\n" + b64(PNG).encode(),
    b"Content-Type: application/octet-stream; name=\"blob.bin\"\r\nContent-Disposition: attachment; filename=\"blob.bin\"\r\nContent-Transfer-Encoding: base64\r\n\r\n" + b64(pattern(40, 9)).encode(),
]))

EMBEDDED = message([
    "From: Nested Sender <nested@example.test>",
    "To: Nested Receiver <nested-receiver@example.test>",
    "Subject: Embedded synthetic message",
    "Date: Wed, 07 Jan 2026 15:00:00 +0000",
    "Message-ID: <embedded-1@example.test>",
    "Content-Type: text/plain; charset=utf-8",
], "Inner synthetic body.\r\n")

FILES["embedded.eml"] = message([
    "From: Ada Lovelace <ada@example.test>",
    "To: Grace Hopper <grace@example.test>",
    "Subject: Message with an embedded message",
    "Date: Wed, 07 Jan 2026 15:05:00 +0000",
    "Message-ID: <embedded-outer@example.test>",
    'Content-Type: multipart/mixed; boundary="' + BOUNDARY + '"',
], multipart("mixed", BOUNDARY, [
    b"Content-Type: text/plain; charset=utf-8\r\n\r\nOuter body forwards the inner message.",
    b"Content-Type: message/rfc822\r\nContent-Disposition: attachment; filename=\"inner.eml\"\r\n\r\n" + EMBEDDED,
]))

FILES["missing-headers.eml"] = message([
    "From: Minimal Sender <minimal@example.test>",
    "Content-Type: text/plain; charset=utf-8",
], "Body without Subject, Date or Message-ID.\r\n")

FILES["empty-body.eml"] = message([
    "From: Empty Sender <empty@example.test>",
    "To: Receiver <receiver@example.test>",
    "Subject: Empty body",
    "Date: Thu, 08 Jan 2026 16:00:00 +0000",
    "Message-ID: <empty-1@example.test>",
    "Content-Type: text/plain; charset=utf-8",
], "")

FILES["malformed.eml"] = (
    "From: Malformed Sender <malformed@example.test>\r\n"
    "To: Receiver <receiver@example.test>\r\n"
    "Subject: Malformed but recoverable\r\n"
    "Date: not a date at all\r\n"
    "Content-Type: multipart/mixed; boundary=\"broken\r\n"
    "Content-Transfer-Encoding: base64\r\n"
    "\r\n"
    "This is not valid base64 !!! and there is no boundary.\r\n"
).encode()

FILES["missing-boundary.eml"] = message([
    "From: Sender <s@example.test>",
    "To: Receiver <r@example.test>",
    "Subject: Multipart with a missing closing boundary",
    "Date: Fri, 09 Jan 2026 17:00:00 +0000",
    "Content-Type: multipart/mixed; boundary=\"" + BOUNDARY + "\"",
], b"--" + BOUNDARY.encode() + b"\r\nContent-Type: text/plain\r\n\r\nFirst part without a closing delimiter.\r\n")

FILES["large-attachment.eml"] = message([
    "From: Ada Lovelace <ada@example.test>",
    "To: Grace Hopper <grace@example.test>",
    "Subject: Message with a large synthetic attachment",
    "Date: Sat, 10 Jan 2026 18:00:00 +0000",
    "Message-ID: <large-1@example.test>",
    'Content-Type: multipart/mixed; boundary="' + BOUNDARY + '"',
], multipart("mixed", BOUNDARY, [
    b"Content-Type: text/plain\r\n\r\nThe attachment is large.",
    b"Content-Type: application/octet-stream; name=\"large.bin\"\r\nContent-Disposition: attachment; filename=\"large.bin\"\r\nContent-Transfer-Encoding: base64\r\n\r\n" + b64(BIG).encode(),
]))

# The hostile fixture: multipart nested deeply (30 levels). Built bottom-up.
deep = b"Content-Type: text/plain\r\n\r\nDeep leaf.\r\n"
for level in range(30):
    b = f"deep-boundary-{level}"
    deep = (f"Content-Type: multipart/mixed; boundary=\"{b}\"\r\n\r\n--{b}\r\n".encode() + deep + f"\r\n--{b}--\r\n".encode())
FILES["deep-nesting.eml"] = message([
    "From: Hostile <h@example.test>",
    "To: Receiver <r@example.test>",
    "Subject: Deeply nested multipart",
    "Date: Sun, 11 Jan 2026 19:00:00 +0000",
    "Content-Type: multipart/mixed; boundary=\"deep-boundary-29\"",
], deep.split(b"\r\n\r\n", 1)[1])

# Many parts: 300 tiny text/plain parts.
parts = [f"Content-Type: text/plain\r\n\r\nPart {i}.\r\n".encode() for i in range(300)]
FILES["many-parts.eml"] = message([
    "From: Hostile <h@example.test>",
    "To: Receiver <r@example.test>",
    "Subject: Many parts",
    "Date: Sun, 11 Jan 2026 19:05:00 +0000",
    "Content-Type: multipart/mixed; boundary=\"" + BOUNDARY + "\"",
], multipart("mixed", BOUNDARY, parts))

# Oversized headers: a 4 MiB X-Padding header and many small headers.
many_headers = [f"X-Small-{i}: v\r\n".rstrip("\r\n") for i in range(600)]
FILES["oversized-headers.eml"] = message([
    "From: Hostile <h@example.test>",
    "To: Receiver <r@example.test>",
    "Subject: Oversized headers",
    "Date: Sun, 11 Jan 2026 19:10:00 +0000",
] + many_headers + ["X-Padding: " + "A" * (300 * 1024)], "Body after oversized headers.\r\n")

# Malicious filenames and external content references.
FILES["hostile-names.eml"] = message([
    "From: Hostile <h@example.test>",
    "To: Receiver <r@example.test>",
    "Subject: Malicious file names and external references",
    "Date: Sun, 11 Jan 2026 19:15:00 +0000",
    "Content-Type: multipart/mixed; boundary=\"" + BOUNDARY + "\"",
], multipart("mixed", BOUNDARY, [
    b"Content-Type: text/html; charset=utf-8\r\n\r\n<html><body><img src=\"http://127.0.0.1:1/x.png\"><a href=\"https://example.invalid/link\">link</a></body></html>",
    b"Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"../../etc/passwd\"\r\n\r\npasswd-shaped data",
    b"Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"..\\..\\windows\\system32\\evil.exe\"\r\n\r\nwindows-shaped data",
    b"Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"/etc/shadow\"\r\n\r\nshadow-shaped data",
]))

# Decompression bomb: a tiny quoted-printable/base64 payload that decodes to a lot? Base64
# is 3:4 at most, so instead a large text body (20 MiB of 'A' repeated via QP soft breaks).
FILES["large-body.eml"] = message([
    "From: Ada Lovelace <ada@example.test>",
    "To: Grace Hopper <grace@example.test>",
    "Subject: Large synthetic body",
    "Date: Sun, 11 Jan 2026 19:20:00 +0000",
    "Content-Type: text/plain; charset=utf-8",
], ("A" * 1000 + "\r\n") * 500)

# Encoded-word filename and nested multipart/alternative inside multipart/mixed.
FILES["nested-multipart.eml"] = message([
    "From: Ada Lovelace <ada@example.test>",
    "To: Grace Hopper <grace@example.test>",
    "Subject: Nested multipart structure",
    "Date: Sun, 11 Jan 2026 19:25:00 +0000",
    "Content-Type: multipart/mixed; boundary=\"outer-" + BOUNDARY + "\"",
], multipart("mixed", "outer-" + BOUNDARY, [
    ("Content-Type: multipart/alternative; boundary=\"" + BOUNDARY + "\"\r\n\r\n").encode() + multipart("alternative", BOUNDARY, [
        b"Content-Type: text/plain; charset=utf-8\r\n\r\nNested plain body.",
        b"Content-Type: text/html; charset=utf-8\r\n\r\n<p>Nested HTML body.</p>",
    ]),
    b"Content-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"=?UTF-8?Q?r=C3=A9sum=C3=A9.pdf?=\"\r\nContent-Transfer-Encoding: base64\r\n\r\n" + b64(PDF).encode(),
]))

FILES["not-a-message.txt"] = b"This text has no header fields and is not an RFC 5322 message at all.\n"

def main():
    for name, data in sorted(FILES.items()):
        (HERE / name).write_bytes(data)
    manifest = {name: hashlib.sha256(data).hexdigest() for name, data in sorted(FILES.items())}
    (HERE / "hashes.json").write_text(__import__("json").dumps(manifest, indent=2, sort_keys=True) + "\n")
    print(f"wrote {len(FILES)} fixtures to {HERE}")

if __name__ == "__main__":
    main()
