#!/usr/bin/env python3
"""Generate the synthetic barcode image fixtures for the rxing extension tests.

Everything here is invented data: no real person, company, account or document. The files
are committed so the e2e image and the worker's unit tests do not need a generator; run this
script to regenerate them. Deterministic except for the noise in the photographed image,
which is seeded.

    python3 tests/fixtures/rxing/generate.py

Needs: segno, qrcode, python-barcode, Pillow. The 2D and 1D symbols that neither segno nor
python-barcode can draw (Aztec, Data Matrix, PDF 417, Code 93, Codabar, UPC-E) are drawn with
rxing's own encoders: build and run `scripts/rxing-fixtures.sh` (see docs/extensions.md) and
re-run this script with `--rxing <rxgen>`.
"""
import hashlib
import io
import json
import sys
import zlib
from pathlib import Path

import qrcode
import segno
from PIL import Image, ImageDraw
from barcode import EAN8, EAN13, UPCA, Code39, Code128, ITF
from barcode.writer import ImageWriter

HERE = Path(__file__).resolve().parent


def save(img, name, **kw):
    img.save(HERE / name, **kw)
    print(name, img.size, Image.open(HERE / name).format)


def qr(data, box=8, border=4, error="m"):
    q = qrcode.QRCode(border=border, box_size=box, error_correction={"l": 1, "m": 0, "q": 3, "h": 2}[error])
    q.add_data(data)
    q.make()
    return q.make_image().get_image().convert("RGB")


def barcode(cls, data):
    b = cls(data, writer=ImageWriter())
    buf = io.BytesIO()
    b.write(buf, options={"module_height": 12.0, "quiet_zone": 4.0, "dpi": 200})
    buf.seek(0)
    return Image.open(buf).convert("RGB")


def main(rxgen):
    # --- QR: plain text, URL, Unicode, binary, inverted, rotated, damaged, low contrast.
    save(qr("https://example.com/hello"), "qr-url.png")
    save(qr("https://example.com/hello"), "qr-url.jpg", quality=95)
    save(qr("https://example.com/hello"), "qr-url.webp")
    save(qr("https://example.com/hello"), "qr-url.bmp")
    save(qr("https://example.com/hello"), "qr-url.tiff")
    save(qr("HELLO WORLD 123", box=6), "plain-text.png")
    save(qr("café 日本語 😀", box=6), "qr-unicode.jpg", quality=95)
    # A small QR code to paste into a larger synthetic canvas by the tests (e2e/perf).
    save(qr("LARGE-IMG-QR", box=3), "large-qr.png")

    # Binary payload: 00 01 02 ff fe 'hello' in QR byte mode.
    from qrcode.util import QRData, MODE_8BIT_BYTE
    binary = qrcode.QRCode(border=4, box_size=8)
    binary.add_data(QRData(b"\x00\x01\x02\xff\xfehello", mode=MODE_8BIT_BYTE))
    binary.make()
    save(binary.make_image().get_image().convert("RGB"), "qr-binary.png")

    # Inverted: white bars on black.
    plain = qr("https://example.com/hello")
    save(Image.eval(plain, lambda x: 255 - x), "inverted.png")

    # Rotated by 30 degrees (bicubic, white background) and exactly 90 degrees.
    save(plain.rotate(30, resample=Image.BICUBIC, expand=True, fillcolor="white"), "rotated.png")
    save(plain.rotate(90, expand=True), "rotated-90.png")

    # Damaged: one corner of the symbol covered (error correction level M repairs it).
    d = plain.copy()
    ImageDraw.Draw(d).rectangle([200, 200, 240, 240], fill="white")
    save(d, "damaged.png")

    # Low contrast: black/white mapped to 60..200 (still decodable), and 140..180 (not).
    g = plain.convert("L")
    save(g.point(lambda x: 60 + (x * 140) // 255).convert("RGB"), "low-contrast.png")
    save(g.point(lambda x: 140 + (x * 40) // 255).convert("RGB"), "unreadable-contrast.png")

    # Photographed: upsampled, uneven lighting, sensor noise, 7 degrees rotation, JPEG.
    import numpy as np
    big = plain.resize((plain.width * 2, plain.height * 2), Image.BICUBIC)
    arr = np.asarray(big).astype(np.float32)
    h, w = arr.shape[:2]
    yy, xx = np.mgrid[0:h, 0:w]
    light = 200 + 40 * (xx / w) + 20 * (yy / h)
    noise = np.random.default_rng(1).normal(0, 10, arr.shape)
    photo = np.clip((arr / 255) * light[:, :, None] + noise, 0, 255).astype(np.uint8)
    save(Image.fromarray(photo).rotate(7, resample=Image.BICUBIC, expand=True, fillcolor=200), "photo.jpg", quality=92)

    # Plain image without any barcode.
    save(Image.new("RGB", (640, 480), "white"), "no-barcode.png")

    # --- Several codes.
    a, b = qr("FIRST-CODE", box=6, border=2), qr("SECOND-CODE", box=6, border=2)
    canvas = Image.new("RGB", (a.width + b.width + 120, max(a.height, b.height) + 80), "white")
    canvas.paste(a, (20, 20))
    canvas.paste(b, (a.width + 80, 40))
    save(canvas, "multi-qr.png")

    mixed = Image.new("RGB", (1000, 420), "white")
    mixed.paste(qr("MIXED-QR", box=4, border=3), (20, 20))
    mixed.paste(barcode(Code128, "MIXED-128"), (330, 30))
    mixed.paste(barcode(EAN13, "590123412345"), (330, 220))
    save(mixed, "mixed.png")

    # --- 1D formats python-barcode draws.
    save(barcode(EAN13, "590123412345"), "ean13.png")
    save(barcode(EAN8, "9638507"), "ean8.png")
    save(barcode(UPCA, "04252614320"), "upca.png")
    save(barcode(Code39, "CODE39TEST"), "code39.png")
    save(barcode(Code128, "Code128-test"), "code128.png")
    save(barcode(ITF, "1234567890"), "itf.png")

    # --- Formats drawn with rxing's own encoders.
    if rxgen:
        import subprocess
        for fmt, text, name, size in (
            ("AZTEC", "AZTEC-TEST-123", "aztec.png", "120"),
            ("DATA_MATRIX", "DM-TEST-123", "datamatrix.png", "120"),
            ("PDF_417", "PDF417 TEST PAYLOAD", "pdf417.png", "0"),
            ("CODE_93", "CODE93TEST", "code93.png", "0"),
            ("CODABAR", "A123456A", "codabar.png", "0"),
            ("UPC_E", "01234565", "upce.png", "0"),
        ):
            subprocess.run([rxgen, fmt, text, str(HERE / name), size, size], check=True, stdout=subprocess.DEVNULL)
        # rxing's Aztec and Data Matrix detectors need a larger symbol than its encoder's
        # minimum: scale those fixtures 4x with nearest-neighbour so the modules stay crisp.
        for name in ("aztec.png", "datamatrix.png"):
            im = Image.open(HERE / name).convert("L")
            im.resize((im.width * 4, im.height * 4), Image.NEAREST).save(HERE / name)
            print(name, Image.open(HERE / name).size)
    else:
        print("skipped rxing-drawn fixtures (pass --rxing <rxgen>)", file=sys.stderr)

    # --- Hostile and malformed inputs.
    (HERE / "not-an-image.txt").write_text("This is plain text, not an image.\n")
    gif = b"GIF89a" + (10).to_bytes(2, "little") + (10).to_bytes(2, "little") + b"\x80\x00\x00" + b"\x00\x00\x00" + b";"
    (HERE / "unsupported.gif").write_bytes(gif)
    (HERE / "unsupported.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="black"/></svg>\n'
    )
    good = (HERE / "qr-url.png").read_bytes()
    (HERE / "corrupt.png").write_bytes(good[:40] + b"\xff" * 60 + good[100:])
    (HERE / "truncated.png").write_bytes(good[: len(good) // 2])
    # A decompression bomb: a PNG header claiming 100,000 x 100,000 pixels.
    def chunk(t, data):
        return len(data).to_bytes(4, "big") + t + data + (zlib.crc32(t + data) & 0xFFFFFFFF).to_bytes(4, "big")
    ihdr = (100000).to_bytes(4, "big") * 2 + bytes([8, 2, 0, 0, 0])
    (HERE / "bomb.png").write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(b"\x00" * 1024)) + chunk(b"IEND", b"")
    )
    # A multi-frame TIFF: the first frame holds FRAME-ONE, the second FRAME-TWO. Only the first
    # frame is ever decoded.
    f1, f2 = qr("FRAME-ONE", box=4, border=3), qr("FRAME-TWO", box=4, border=3)
    f1.save(HERE / "multi-frame.tiff", save_all=True, append_images=[f2])
    print("multi-frame.tiff", f1.size)

    hashes = {}
    for p in sorted(HERE.iterdir()):
        if p.name in ("hashes.json", "generate.py") or p.is_dir():
            continue
        hashes[p.name] = hashlib.sha256(p.read_bytes()).hexdigest()
    (HERE / "hashes.json").write_text(json.dumps(hashes, indent=2) + "\n")
    print(len(hashes), "fixtures")


if __name__ == "__main__":
    rxgen = None
    if "--rxing" in sys.argv:
        rxgen = sys.argv[sys.argv.index("--rxing") + 1]
    main(rxgen)
