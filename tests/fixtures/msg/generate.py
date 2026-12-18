#!/usr/bin/env python3
"""Generate synthetic Outlook MSG (OLE compound file) fixtures for the MSG Parser tests (D97).

Everything here is invented data: no real person, company, account or message. It writes the
substg streams a minimal Outlook message is made of (see [MS-OXMSG]) into a compound file
with a small stdlib-only CFB writer. Run to regenerate (every byte is deterministic):

    python3 tests/fixtures/msg/generate.py
"""
import hashlib
import json
import struct
from pathlib import Path

HERE = Path(__file__).resolve().parent

# ---------------------------------------------------------------- CFB writer

SECTOR = 512
MINI = 64
CUTOFF = 4096
ENDOFCHAIN = 0xFFFFFFFE
FREESECT = 0xFFFFFFFF
FATSECT = 0xFFFFFFFD
NOSTREAM = 0xFFFFFFFF


def u32(n):
    return struct.pack("<I", n)


class Entry:
    def __init__(self, name, kind, data=b"", left=NOSTREAM, right=NOSTREAM, child=NOSTREAM):
        # A 128-byte CFB entry: 128-64-2-1-1-4-4-4-16-4-16-8-4 = 8 bytes left at the end
        # (unused in v3; a v4 entry's stream size high word).
        self.name = name
        self.kind = kind  # 1 storage, 2 stream, 5 root
        self.data = data
        self.left = left
        self.right = right
        self.child = child
        self.start = ENDOFCHAIN
        self.size = len(data)

    def packed(self):
        # A CFB directory entry is exactly 128 bytes: 64 name, 2 name length, 1 type,
        # 1 colour, 4 left, 4 right, 4 child, 16 clsid, 4 state, 8 creation, 8 modification,
        # 4 start sector, 4 (v3) stream size.
        units = self.name.encode("utf-16-le")
        assert len(units) <= 62, f"OLE entry name too long: {self.name}"
        name = (units + b"\0\0").ljust(64, b"\0")
        packed = (
            name
            + struct.pack("<HBB", len(units) + 2, self.kind, 1)
            + u32(self.left)
            + u32(self.right)
            + u32(self.child)
            + b"\0" * 16  # clsid
            + u32(0)  # state bits
            + b"\0" * 16  # creation and modification times
            + u32(self.start)
            + struct.pack("<Q", self.size)  # stream size (8 bytes; low 4 in v3)
        )
        assert len(packed) == 128, len(packed)
        return packed


def build_cfb(root_children):
    """root_children: list of (name, dict) trees; a leaf is a stream (bytes), a dict is a
    storage. Returns the compound file bytes (version 3, 512-byte sectors)."""
    entries = [Entry("Root Entry", 5)]

    def add_storage(children):
        first = None
        prev = None
        for name, value in children:
            idx = len(entries)
            if first is None:
                first = idx
            if prev is not None:
                entries[prev].right = idx
            if isinstance(value, dict):
                entries.append(Entry(name, 1))
                entries[idx].child = add_storage(list(value.items()))
            else:
                entries.append(Entry(name, 2, value))
            prev = idx
        return first

    entries[0].child = add_storage(root_children)

    # Phase 1: lay out the payload sectors of every stream, the mini stream, the mini FAT
    # chain, the FAT sectors and the directory sectors. Sector ids are handed out in that
    # order; the FAT is filled in as sectors are allocated.
    fat = {}
    body = bytearray()  # sectors, in id order
    ids = {"stream": [], "minifat": [], "fat": [], "dir": []}

    def alloc_sector():
        sid = len(body) // SECTOR
        body.extend(b"\0" * SECTOR)
        return sid

    # Mini stream: streams smaller than CUTOFF live in 64-byte mini sectors inside the mini
    # stream, which itself is stored in normal sectors.
    mini_data = bytearray()
    mini_fat = []
    for e in entries:
        if e.kind != 2 or not e.data:
            e.start = ENDOFCHAIN
            continue
        if len(e.data) >= CUTOFF:
            start = None
            prev = None
            for off in range(0, len(e.data), SECTOR):
                sid = alloc_sector()
                body[sid * SECTOR : sid * SECTOR + SECTOR] = e.data[off : off + SECTOR].ljust(SECTOR, b"\0")
                if start is None:
                    start = sid
                if prev is not None:
                    fat[prev] = sid
                prev = sid
            fat[prev] = ENDOFCHAIN
            e.start = start
        else:
            n = (len(e.data) + MINI - 1) // MINI
            start_mini = len(mini_data) // MINI
            mini_data.extend(e.data.ljust(n * MINI, b"\0"))
            for k in range(n):
                mini_fat.append(start_mini + k + 1 if k + 1 < n else ENDOFCHAIN)
            e.start = start_mini

    # The mini stream: the root entry points at it.
    if mini_data:
        start = None
        prev = None
        for off in range(0, len(mini_data), SECTOR):
            sid = alloc_sector()
            body[sid * SECTOR : sid * SECTOR + SECTOR] = mini_data[off : off + SECTOR].ljust(SECTOR, b"\0")
            if start is None:
                start = sid
            if prev is not None:
                fat[prev] = sid
            prev = sid
        fat[prev] = ENDOFCHAIN
        entries[0].start = start
        entries[0].size = len(mini_data)
    else:
        entries[0].start = ENDOFCHAIN
        entries[0].size = 0

    # Mini FAT sectors.
    if mini_fat:
        table = b"".join(u32(x) for x in mini_fat)
        table = table.ljust(((len(table) + SECTOR - 1) // SECTOR) * SECTOR, b"\xff")
        start = None
        prev = None
        for off in range(0, len(table), SECTOR):
            sid = alloc_sector()
            body[sid * SECTOR : sid * SECTOR + SECTOR] = table[off : off + SECTOR]
            if start is None:
                start = sid
            if prev is not None:
                fat[prev] = sid
            prev = sid
        fat[prev] = ENDOFCHAIN
        minifat_start = start
        minifat_count = len(table) // SECTOR
    else:
        minifat_start = ENDOFCHAIN
        minifat_count = 0

    # Directory sectors.
    dir_bytes = b"".join(e.packed() for e in entries)
    while len(dir_bytes) % SECTOR:
        empty = bytearray(Entry("", 0).packed())
        empty[67] = 1
        dir_bytes += bytes(empty)
    start = None
    prev = None
    for off in range(0, len(dir_bytes), SECTOR):
        sid = alloc_sector()
        body[sid * SECTOR : sid * SECTOR + SECTOR] = dir_bytes[off : off + SECTOR]
        if start is None:
            start = sid
        if prev is not None:
            fat[prev] = sid
        prev = sid
    fat[prev] = ENDOFCHAIN
    dir_start = start

    # FAT sectors: their count depends on the final sector count. Reserve them, then fill
    # the table in.
    fat_sectors = 1
    while True:
        total = len(body) // SECTOR + fat_sectors
        need = (total * 4 + SECTOR - 1) // SECTOR
        if need <= fat_sectors:
            break
        fat_sectors = need
    fat_ids = []
    for _ in range(fat_sectors):
        sid = alloc_sector()
        fat_ids.append(sid)
        fat[sid] = FATSECT
    table = [FREESECT] * (fat_sectors * SECTOR // 4)
    for k, v in fat.items():
        table[k] = v
    fat_bytes = b"".join(u32(x) for x in table).ljust(fat_sectors * SECTOR, b"\xff")
    for n, sid in enumerate(fat_ids):
        body[sid * SECTOR : sid * SECTOR + SECTOR] = fat_bytes[n * SECTOR : (n + 1) * SECTOR]
    assert len(fat_ids) <= 109, "too large for a header-only DIFAT"

    header = bytearray(SECTOR)
    header[0:8] = bytes([0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
    header[24:26] = struct.pack("<H", 0x3E)
    header[26:28] = struct.pack("<H", 0x03)
    header[28:30] = struct.pack("<H", 0xFFFE)
    header[30:32] = struct.pack("<H", 9)
    header[32:34] = struct.pack("<H", 6)
    header[44:48] = u32(fat_sectors)
    header[48:52] = u32(dir_start)
    header[56:60] = u32(CUTOFF)
    header[60:64] = u32(minifat_start)
    header[64:68] = u32(minifat_count)
    header[68:72] = u32(ENDOFCHAIN)
    header[72:76] = u32(0)
    for i in range(109):
        header[76 + 4 * i : 80 + 4 * i] = u32(fat_ids[i] if i < len(fat_ids) else FREESECT)

    return bytes(header) + bytes(body)


# ---------------------------------------------------------------- MSG streams

def utf16(s):
    return s.encode("utf-16-le")


def ascii_(s):
    return s.encode("ascii")


def substg(prop_id, typ, data):
    return (f"__substg1.0_{prop_id:04X}{typ:04X}", data)


def props(props_list, root=False):
    """__properties_version1.0 stream: header 32 bytes (root) or 8 bytes, then 16-byte entries.
    props_list: [(prop_id, type, i32 or None, 8-byte value bytes)]."""
    hdr = b"\0" * (32 if root else 8)
    out = hdr
    for prop_id, typ, val8 in props_list:
        out += struct.pack("<HH", typ, prop_id) + u32(0) + val8
    return out


def fixed_value(typ, value):
    if typ == 0x0003:
        return u32(value) + b"\0" * 4
    if typ == 0x000B:
        return u32(value) + b"\0" * 4
    if typ == 0x0040:
        return struct.pack("<Q", value)
    return b"\0" * 8


def make_msg(
    subject,
    body,
    sender_name,
    sender_email,
    to=(),
    cc=(),
    bcc=(),
    html=None,
    rtf_compressed=None,
    attachments=(),
    transport_headers=None,
    message_class="IPM.Note",
    delivery_time=None,
    submit_time=None,
    unicode_msg=True,
):
    """Build an MSG document. Attachments: list of dicts:
       {name, data, mime, content_id?, method (1 file, 5 embedded msg), long_name?}"""
    str_type = 0x001F if unicode_msg else 0x001E
    enc = utf16 if unicode_msg else ascii_

    root = []
    root_props = []

    def add_str(prop_id, s, typ=str_type, e=enc):
        root.append(substg(prop_id, typ, e(s)))
        root_props.append((prop_id, typ, b"\0" * 8))

    add_str(0x0037, subject)  # Subject
    add_str(0x1000, body)  # Body
    add_str(0x001A, message_class)  # MessageClass
    if html is not None:
        add_str(0x1013, html)  # Html
    if rtf_compressed is not None:
        root.append(substg(0x1009, 0x0102, rtf_compressed))  # RtfCompressed
        root_props.append((0x1009, 0x0102, b"\0" * 8))
    add_str(0x0C1A, sender_name)  # SenderName
    add_str(0x0C1F, sender_email)  # SenderEmailAddress
    add_str(0x5D01, sender_email)  # SenderSmtpAddress
    root_props.append((0x5D01, str_type, b"\0" * 8))
    if transport_headers is not None:
        add_str(0x007D, transport_headers)  # TransportMessageHeaders
    if delivery_time is not None:
        root.append(substg(0x0E06, 0x0040, struct.pack("<Q", delivery_time)))
        root_props.append((0x0E06, 0x0040, fixed_value(0x0040, delivery_time)))
    if submit_time is not None:
        root.append(substg(0x0039, 0x0040, struct.pack("<Q", submit_time)))
        root_props.append((0x0039, 0x0040, fixed_value(0x0040, submit_time)))
    # fixed-size props in root: Importance (0x0017), Sensitivity (0x0036), AttachMethod etc.
    root_props.append((0x0017, 0x0003, fixed_value(0x0003, 1)))  # Importance Normal
    root_props.append((0x0036, 0x0003, fixed_value(0x0003, 0)))
    root.append(("__properties_version1.0", props(root_props, root=True)))

    # Recipients.
    all_recipients = [(1, p) for p in to] + [(2, p) for p in cc] + [(3, p) for p in bcc]
    for i, (rtype, (rname, remail)) in enumerate(all_recipients):
        recip = []
        recip.append(substg(0x3001, str_type, enc(rname)))  # DisplayName
        recip.append(substg(0x39FE, str_type, enc(remail)))  # SmtpAddress
        recip.append(substg(0x3003, str_type, enc(remail)))  # EmailAddress
        rprops = [
            (0x3001, str_type, b"\0" * 8),
            (0x39FE, str_type, b"\0" * 8),
            (0x3003, str_type, b"\0" * 8),
            (0x0C15, 0x0003, fixed_value(0x0003, rtype)),  # RecipientType
        ]
        recip.append(("__properties_version1.0", props(rprops)))
        root.append((f"__recip_version1.0_#{i:08X}", {k: v for k, v in recip}))

    for i, att in enumerate(attachments):
        storage = []
        method = att.get("method", 1)
        name = att["name"]
        lname = att.get("long_name", name)
        storage.append(substg(0x3001, str_type, enc(lname)))  # DisplayName
        storage.append(substg(0x3707, str_type, enc(lname)))  # AttachLongFilename
        short = name[:8].replace(" ", "_") + "." + name.rsplit(".", 1)[-1] if "." in name else name[:8]
        storage.append(substg(0x3704, str_type, enc(short)))  # AttachFilename
        if att.get("mime"):
            storage.append(substg(0x370E, str_type, enc(att["mime"])))  # AttachMimeTag
        if att.get("content_id"):
            storage.append(substg(0x3712, str_type, enc(att["content_id"])))  # AttachContentId
        storage.append(substg(0x3701, 0x0102, att["data"]))  # AttachDataBinary
        aprops = [
            (0x3707, str_type, b"\0" * 8),
            (0x3704, str_type, b"\0" * 8),
            (0x3701, 0x0102, b"\0" * 8),
            (0x3705, 0x0003, fixed_value(0x0003, method)),  # AttachMethod
            (0x3703, 0x0003, fixed_value(0x0003, 1 if att.get("inline") else 0)),  # AttachFlags
        ]
        if att.get("mime"):
            aprops.append((0x370E, str_type, b"\0" * 8))
        if att.get("content_id"):
            aprops.append((0x3712, str_type, b"\0" * 8))
        storage.append(("__properties_version1.0", props(aprops)))
        root.append((f"__attach_version1.0_#{i:08X}", {k: v for k, v in storage}))

    return build_cfb([(k, v) for k, v in root])


# ---------------------------------------------------------------- compressed RTF

INIT_DICT = (
    b"{\\rtf1\\ansi\\mac\\deff0\\deftab720{\\fonttbl;}"
    b"{\\f0\\fnil \\froman \\fswiss \\fmodern \\fscript \\fdecor MS Sans SerifSymbolArial"
    b"Times New RomanCourier{\\colortbl\\red0\\green0\\blue0\r\n\\par "
    b"\\pard\\plain\\f0\\fs20\\b\\i\\ul\\ob\\strike\\scaps\\shad\\outl\\pn\\v\\super\\sub\\nosupersub"
    b"{\\*\\teletypertab{\\stylesheet{\\Normal;}}"
)


def compress_rtf(rtf: bytes) -> bytes:
    """Store the RTF uncompressed (MELA magic): valid per MS-OXRTFCP and the simplest. The
    LZFu compressed variant is produced for the compressed fixture separately."""
    comp_size = len(rtf) + 12
    header = u32(comp_size) + u32(len(rtf)) + u32(0x414C454D) + u32(0)
    return header + rtf


def compress_rtf_lzfu(rtf: bytes) -> bytes:
    """A literal-only LZFu stream: each byte is emitted as a literal in 8-byte groups."""
    out = bytearray()
    for i in range(0, len(rtf), 8):
        group = rtf[i : i + 8]
        out.append(0)  # all literals
        out += group
    comp_size = len(out) + 12
    header = u32(comp_size) + u32(len(rtf)) + u32(0x75465A4C) + u32(0)
    return header + bytes(out)


# ---------------------------------------------------------------- fixtures

PNG = b"\x89PNG\r\n\x1a\n" + bytes((i * 37 + 11) % 251 + 1 for i in range(64))
PDF = b"%PDF-1.4\n" + bytes((i * 37 + 11) % 251 + 1 for i in range(128)) + b"\n%%EOF\n"
TXT = b"Synthetic attachment: hello from the msg fixture.\n"

FILES = {}

FILES["simple.msg"] = make_msg(
    "Simple synthetic MSG",
    "Hello from a synthetic MSG message.\r\nSecond line.",
    "Ada Lovelace",
    "ada@example.test",
    to=[("Grace Hopper", "grace@example.test")],
    transport_headers=(
        "From: Ada Lovelace <ada@example.test>\r\n"
        "To: Grace Hopper <grace@example.test>\r\n"
        "Subject: Simple synthetic MSG\r\n"
        "Date: Thu, 01 Jan 2026 09:30:00 +0000\r\n"
        "Message-ID: <simple-msg@example.test>\r\n"
        "Content-Type: text/plain; charset=utf-8\r\n"
    ),
    delivery_time=134120000000000000,
    submit_time=134119990000000000,
)

FILES["recipients.msg"] = make_msg(
    "Multiple recipients",
    "Body for several recipients.",
    "Ada Lovelace",
    "ada@example.test",
    to=[("Grace Hopper", "grace@example.test"), ("Alan Turing", "alan@example.test")],
    cc=[("Edsger Dijkstra", "edsger@example.test")],
    bcc=[("Barbara Liskov", "barbara@example.test")],
    transport_headers=(
        "Message-ID: <recipients-msg@example.test>\r\nDate: Fri, 02 Jan 2026 10:00:00 +0200\r\n"
        "From: Ada Lovelace <ada@example.test>\r\nTo: Grace Hopper <grace@example.test>, Alan Turing <alan@example.test>\r\n"
        "Cc: Edsger Dijkstra <edsger@example.test>\r\n"
    ),
)

FILES["unicode.msg"] = make_msg(
    "Résumé — 😀 unicode",
    "Unicode body: café, 日本語, 😀\r\n",
    "Café Sender",
    "cafe@example.test",
    to=[("日本語 Receiver", "jp@example.test")],
)

FILES["html-body.msg"] = make_msg(
    "HTML synthetic MSG",
    "Plain alternative.",
    "Ada Lovelace",
    "ada@example.test",
    to=[("Grace Hopper", "grace@example.test")],
    html="<html><body><p>HTML synthetic body.</p><img src=\"http://127.0.0.1:1/remote.png\"><script>alert(1)</script></body></html>",
)

FILES["rtf-body.msg"] = make_msg(
    "Compressed RTF body",
    "",
    "Ada Lovelace",
    "ada@example.test",
    to=[("Grace Hopper", "grace@example.test")],
    rtf_compressed=compress_rtf_lzfu(
        b"{\\rtf1\\ansi\\mac\\fromhtml1{\\*\\htmltag <html><body>}{\\*\\htmltag <p>}RTF synthetic HTML body.{\\*\\htmltag </p></body></html>}}"
    ),
)

FILES["plain-rtf-body.msg"] = make_msg(
    "Plain RTF only",
    "",
    "Ada Lovelace",
    "ada@example.test",
    rtf_compressed=compress_rtf(b"{\\rtf1\\ansi Plain synthetic RTF text.}"),
)

FILES["attachments.msg"] = make_msg(
    "Message with synthetic attachments",
    "See the attached synthetic files.",
    "Ada Lovelace",
    "ada@example.test",
    to=[("Grace Hopper", "grace@example.test")],
    attachments=[
        {"name": "report.pdf", "data": PDF, "mime": "application/pdf"},
        {"name": "notes.txt", "data": TXT, "mime": "text/plain"},
        {"name": "logo.png", "data": PNG, "mime": "image/png", "content_id": "logo-1@example.test", "inline": True},
    ],
)

NESTED = make_msg(
    "Embedded synthetic message",
    "Inner synthetic body.",
    "Nested Sender",
    "nested@example.test",
    to=[("Nested Receiver", "nested-receiver@example.test")],
    attachments=[{"name": "inner.txt", "data": TXT, "mime": "text/plain"}],
)

FILES["embedded.msg"] = make_msg(
    "Message with an embedded message",
    "Outer body forwards the inner message.",
    "Ada Lovelace",
    "ada@example.test",
    to=[("Grace Hopper", "grace@example.test")],
    attachments=[
        {"name": "inner.msg", "data": NESTED, "mime": "application/octet-stream", "method": 5},
        {"name": "outer.txt", "data": TXT, "mime": "text/plain"},
    ],
)

FILES["hostile-names.msg"] = make_msg(
    "Malicious file names",
    "Attachment names from the hostile fixture.",
    "Hostile",
    "h@example.test",
    attachments=[
        {"name": "../../etc/passwd", "data": b"passwd-shaped data", "mime": "application/octet-stream"},
        {"name": "/etc/shadow", "data": b"shadow-shaped data", "mime": "application/octet-stream"},
        {"name": "..\\..\\windows\\system32\\evil.exe", "data": b"windows-shaped data", "mime": "application/octet-stream"},
    ],
)

FILES["missing-fields.msg"] = make_msg(
    "",
    "",
    "",
    "",
)

LARGE = bytes((i * 37 + 11) % 251 + 1 for i in range(3 * 1024 * 1024))
FILES["large-attachment.msg"] = make_msg(
    "Message with a large synthetic attachment",
    "The attachment is large.",
    "Ada Lovelace",
    "ada@example.test",
    attachments=[{"name": "large.bin", "data": LARGE, "mime": "application/octet-stream"}],
)

FILES["many-attachments.msg"] = make_msg(
    "Many attachments",
    "Many small attachments.",
    "Ada Lovelace",
    "ada@example.test",
    attachments=[{"name": f"part-{i}.txt", "data": f"part {i}\n".encode(), "mime": "text/plain"} for i in range(40)],
)


def truncate_cfb(data: bytes, keep: int) -> bytes:
    return data[:keep]


FILES["truncated.msg"] = truncate_cfb(FILES["attachments.msg"], 1536)

# A corrupt compound file: valid magic and a few bytes of nonsense.
FILES["corrupt.msg"] = bytes([0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) + bytes(range(256)) * 4

FILES["not-a-message.txt"] = b"From: a@b\r\n\r\nThis is an EML, not an MSG.\r\n"


def main():
    for name, data in sorted(FILES.items()):
        (HERE / name).write_bytes(data)
    manifest = {name: hashlib.sha256(data).hexdigest() for name, data in sorted(FILES.items())}
    (HERE / "hashes.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    print(f"wrote {len(FILES)} fixtures to {HERE}")


if __name__ == "__main__":
    main()
