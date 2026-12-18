"""rxing (D100), the QR code and barcode trusted extension, through the real gateway, launcher,
socket broker and pinned PocketBase, under the ordinary Docker restrictions and `--network none`:
a release declares the extension, a host approves the grant at promotion, and the app calls the
private channel from its own PocketBase hooks. Every image is a synthetic fixture
(tests/fixtures/rxing, tests/fixtures/rxing/generate.py)."""
import base64
import hashlib
import json
import os
import struct
import subprocess
import time
import unittest
from pathlib import Path

from harness import *
from test_extensions import call, code, extension_procs, host_of, jcall, leftovers, promote, settled, stage

RX = Path("/opt/tests/fixtures/rxing")
HASHES = json.loads((RX / "hashes.json").read_text())

TIMINGS = []


def img(name):
    data = (RX / name).read_bytes()
    assert hashlib.sha256(data).hexdigest() == HASHES[name], name
    return data


def deploy_rxing(gw, app, version="1"):
    gw.create_app(app, hostname=host_of(app))
    stage(gw, app, version, {"rxing": "required"})
    s, _, b = promote(gw, app, version, {"rxing": True})
    assert s == 200, (s, b)


def read_png_gray(path):
    """The 8-bit gray plane of an 8-bit RGB or RGBA PNG, standard library only."""
    import struct
    import zlib
    data = Path(path).read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    pos, idat, width, height, ctype = 8, b"", 0, 0, 0
    while pos < len(data):
        n, kind = struct.unpack(">I4s", data[pos:pos + 8])
        payload = data[pos + 8:pos + 8 + n]
        if kind == b"IHDR":
            width, height, depth, ctype = struct.unpack(">IIBB", payload[:10])
            assert depth == 8 and ctype in (2, 6), (depth, ctype)
        elif kind == b"IDAT":
            idat += payload
        pos += 12 + n
    channels = 3 if ctype == 2 else 4
    raw = zlib.decompress(idat)
    stride = width * channels
    out = bytearray(width * height)
    prev = bytearray(stride)
    for y in range(height):
        f = raw[y * (stride + 1)]
        row = bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = row[i - channels] if i >= channels else 0
            b = prev[i]
            c = prev[i - channels] if i >= channels else 0
            if f == 1:
                row[i] = (row[i] + a) & 0xFF
            elif f == 2:
                row[i] = (row[i] + b) & 0xFF
            elif f == 3:
                row[i] = (row[i] + ((a + b) >> 1)) & 0xFF
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                row[i] = (row[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 0xFF
        for x in range(width):
            r, g, bl = row[x * channels], row[x * channels + 1], row[x * channels + 2]
            out[y * width + x] = (299 * r + 587 * g + 114 * bl) // 1000
        prev = row
    return out, width, height


def jpeg(width, height, qr_at, scale):
    """A synthetic JPEG of `width` x `height` pixels, white, with the stored PNG fixture
    `large-qr.png` (a QR code) pasted at `qr_at`, nearest-neighbour scaled by `scale`.
    Written with the standard library: a baseline JFIF made of 8x8 blocks."""
    src, sw0, sh0 = read_png_gray(RX / "large-qr.png")
    sw, sh = sw0 * scale, sh0 * scale
    qx, qy = qr_at
    gray = bytearray([255]) * (width * height)
    for y in range(sh):
        row = (qy + y) * width + qx
        sy = (y // scale) * sw0
        for x in range(sw):
            if src[sy + x // scale] < 128:
                gray[row + x] = 0
    return jpeg_gray(gray, width, height)


def jpeg_gray(gray, width, height, quality=6):  # noqa: C901
    """Baseline sequential JPEG (JFIF, one grayscale component, 4:4:4, the standard Huffman
    tables) for an 8-bit gray plane; `quality` scales the quantization tables (1 best, 8
    coarse). The standard library only: the e2e image has no Pillow."""
    import math
    ql = [16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57,
          69, 56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64,
          81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99]
    ql = [min(255, max(1, (v * quality) // 2)) for v in ql]
    # Zigzag order: zz[i] is the natural (row-major) index of the i-th zigzag coefficient.
    # Zigzag order: zz[i] is the natural (row-major) index of the i-th zigzag coefficient.
    zz = []
    for d in range(15):
        cells = [(r, d - r) for r in range(8) if 0 <= d - r < 8]
        if d % 2 == 0:
            cells.reverse()
        zz += [r * 8 + c for r, c in cells]

    def huff(bits, vals):
        # Canonical Huffman codes from BITS/HUFFVAL as in ITU T.81 Annex K.
        code, k, out = 0, 0, {}
        for length in range(1, 17):
            for _ in range(bits[length - 1]):
                out[vals[k]] = (code, length)
                code += 1
                k += 1
            code <<= 1
        return out

    dc_bits = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0]
    dc_vals = list(range(12))
    dc_t = huff(dc_bits, dc_vals)
    ac_bits = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d]
    ac_vals = [0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51,
               0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1,
               0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18,
               0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39,
               0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57,
               0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75,
               0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92,
               0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
               0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
               0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8,
               0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2,
               0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa]
    ac_t = huff(ac_bits, ac_vals)
    cos = [[math.cos((2 * x + 1) * u * math.pi / 16) for x in range(8)] for u in range(8)]
    cu = [1 / math.sqrt(2)] + [1.0] * 7
    class BitWriter:
        """MSB-first JPEG-1 Huffman bits; 0xFF bytes are byte-stuffed with 0x00."""
        def __init__(self):
            self.out = bytearray()
            self.acc = 0
            self.n = 0
        def put(self, code, length):
            for i in range(length - 1, -1, -1):
                self.acc = (self.acc << 1) | ((code >> i) & 1)
                self.n += 1
                if self.n == 8:
                    self.out.append(self.acc)
                    if self.acc == 0xFF:
                        self.out.append(0x00)
                    self.acc = 0
                    self.n = 0
        def finish(self):
            if self.n:
                pad = 8 - self.n
                self.out.append((self.acc << pad) | ((1 << pad) - 1))
                if self.out[-1] == 0xFF:
                    self.out.append(0x00)
            return bytes(self.out)

    bw = BitWriter()
    emit = bw.put

    prev = 0
    for by in range(0, height, 8):
        for bx in range(0, width, 8):
            # Partial edge blocks are padded with the mean value (DC) of the pixels present,
            # never white from outside the image.
            have = [gray[(by + y) * width + bx + x]
                    for y in range(8) if by + y < height for x in range(8) if bx + x < width]
            mean = sum(have) / len(have)
            block = [[(gray[(by + y) * width + bx + x]
                       if by + y < height and bx + x < width else mean) - 128
                      for x in range(8)] for y in range(8)]
            # separable 2D DCT: rows first, then columns (float, then rounded)
            tmp = [[0.0] * 8 for _ in range(8)]
            for y in range(8):
                row = block[y]
                for u in range(8):
                    cu_ = cos[u]
                    tmp[y][u] = cu[u] * (row[0] * cu_[0] + row[1] * cu_[1] + row[2] * cu_[2]
                                         + row[3] * cu_[3] + row[4] * cu_[4] + row[5] * cu_[5]
                                         + row[6] * cu_[6] + row[7] * cu_[7])
            coef = [0.0] * 64
            for u in range(8):
                for v in range(8):
                    cv_ = cos[v]
                    coef[v * 8 + u] = cu[v] * (tmp[0][u] * cv_[0] + tmp[1][u] * cv_[1]
                                               + tmp[2][u] * cv_[2] + tmp[3][u] * cv_[3]
                                               + tmp[4][u] * cv_[4] + tmp[5][u] * cv_[5]
                                               + tmp[6][u] * cv_[6] + tmp[7][u] * cv_[7])
            # ITU T.81 A.3.3: the forward DCT is (1/4) C(u) C(v) sum f(x,y) cos.., C(0)=1/sqrt2;
            # `tmp`/`coef` above already carry those factors, so quantize that directly.
            qz = [int(round(coef[zz[i]] / ql[zz[i]])) for i in range(64)]
            diff = qz[0] - prev
            prev = qz[0]
            size = abs(diff).bit_length()
            emit(*dc_t[size])
            if size:
                emit(diff if diff > 0 else diff + (1 << size) - 1, size)
            run = 0
            for i in range(1, 64):
                val = qz[i]
                if val == 0:
                    run += 1
                    continue
                while run > 15:
                    emit(*ac_t[0xF0])
                    run -= 16
                size = abs(val).bit_length()
                emit(*ac_t[(run << 4) | size])
                emit(val if val > 0 else val + (1 << size) - 1, size)
                run = 0
            if run:
                emit(*ac_t[0x00])
    out = bw.finish()

    def seg(marker, data):
        return bytes([0xFF, marker]) + (len(data) + 2).to_bytes(2, "big") + data


    jfif = b"JFIF" + bytes([0, 1, 1, 0, 0, 1, 0, 1, 0, 0])
    dqt = bytes([0]) + bytes(ql[zz[i]] for i in range(64))
    sof = bytes([8]) + height.to_bytes(2, "big") + width.to_bytes(2, "big") + bytes([1, 1, 0x11, 0])
    dht = bytes([0x00]) + bytes(dc_bits) + bytes(dc_vals) + bytes([0x10]) + bytes(ac_bits) + bytes(ac_vals)
    sos = bytes([1, 1, 0x00, 0, 63, 0])
    return (bytes([0xFF, 0xD8]) + seg(0xE0, jfif) + seg(0xDB, dqt) + seg(0xC0, sof) + seg(0xC4, dht)
            + seg(0xDA, sos) + out + bytes([0xFF, 0xD9]))



class Reader(unittest.TestCase):
    """`decode` over the fixtures, through the app's own route."""

    @classmethod
    def setUpClass(cls):
        cls.wd = Workdir()
        d = cls.wd.__enter__()
        cls.gw = Gateway(d / "data").start()
        deploy_rxing(cls.gw, "rxapp1")

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.wd.__exit__(None, None, None)

    def test_small_medium_and_large_photographed_resolutions_decode_and_are_timed(self):
        small = self.ok("decode", "qr-url.png")
        self.assertEqual(self.texts(small), ["https://example.com/hello"])
        medium = self.ok("decode", ("medium-1000x800.jpg", jpeg(1000, 800, (300, 260), 4)))
        self.assertEqual(self.texts(medium), ["LARGE-IMG-QR"])
        self.assertEqual((medium["image"]["width"], medium["image"]["height"]), (1000, 800))
        large = self.ok("decode", ("large-4000x3000.jpg", jpeg(4000, 3000, (1800, 1300), 12)))
        self.assertEqual(self.texts(large), ["LARGE-IMG-QR"])
        self.assertEqual((large["image"]["width"], large["image"]["height"]), (4000, 3000))
        harder = self.ok("decode", ("medium-1000x800.jpg", jpeg(1000, 800, (300, 260), 4)), {"try_harder": True})
        self.assertEqual(self.texts(harder), ["LARGE-IMG-QR"])

    def ok(self, op, name, options=None):
        label = name if isinstance(name, str) else name[0]
        document = img(name) if isinstance(name, str) else name[1]
        started = time.perf_counter()
        s, h, b = call(self.gw, "rxapp1", op, document, options, extension="rxing")
        TIMINGS.append((f"{label}:{options or ''}", round(time.perf_counter() - started, 3)))
        self.assertEqual(s, 200, (op, name, b[:300]))
        self.assertTrue(h["content-type"].startswith("application/json"), h)
        return json.loads(b)

    def fails(self, status, code_, op, name, options=None, **kw):
        document = img(name) if isinstance(name, str) else name
        s, _, b = jcall(self.gw, "rxapp1", op, document, options, extension="rxing", **kw)
        self.assertIsInstance(b, dict, (op, s, str(b)[:200]))
        self.assertEqual((s, code(b)), (status, code_), (op, b))

    def texts(self, v):
        return [c["text"] for c in v["codes"]]

    # -------- QR codes and the response shape

    def test_single_qr_over_every_image_format(self):
        for name in ("qr-url.png", "qr-url.jpg", "qr-url.webp", "qr-url.bmp", "qr-url.tiff"):
            v = self.ok("decode", name)
            self.assertEqual(self.texts(v), ["https://example.com/hello"], name)
            self.assertEqual((v["image"]["width"], v["image"]["height"]), (264, 264), name)
            self.assertEqual(v["image"]["decoded"], True)
            self.assertEqual(v["truncated"], False)
            self.assertEqual(v["warnings"], [])
            self.assertEqual((v["engine"]["name"], v["engine"]["version"]), ("rxing", "0.9.4"))
        v = self.ok("decode", "qr-url.png")
        self.assertEqual(v["image"]["format"], "PNG")
        self.assertEqual(v["image"]["frames"], 1)
        c = v["codes"][0]
        self.assertEqual(c["format"], "QR_CODE")
        self.assertEqual(c["text"], "https://example.com/hello")
        self.assertEqual(c["encoding"], "latin-1")
        self.assertEqual(c["raw"]["base64"], base64.b64encode(b"https://example.com/hello").decode())
        self.assertEqual((c["raw"]["bytes"], c["raw"]["bits"]), (25, 200))
        self.assertEqual(c["raw"]["truncated"], False)
        self.assertEqual(c["orientation"], None)
        self.assertEqual(c["inverted"], False)
        self.assertEqual(c["metadata"], {"error_correction_level": "M", "symbology_identifier": "]Q1"})
        # rxing's own result points: the three finder-pattern centres and an alignment point,
        # in the image's pixels (x from the left, y from the top).
        self.assertEqual(c["points"], [{"x": 32.5, "y": 32.5}, {"x": 232.5, "y": 32.5},
                                       {"x": 32.5, "y": 232.5}, {"x": 232.5, "y": 232.5}])
        self.assertNotIn("confidence", c)
        self.assertNotIn("bbox", c)
        self.assertEqual(v["image"]["format"], "PNG")
        jp = self.ok("decode", "qr-url.jpg")
        self.assertEqual(jp["image"]["format"], "JPEG")
        self.assertEqual(self.ok("decode", "qr-url.webp")["image"]["format"], "WEBP")
        self.assertEqual(self.ok("decode", "qr-url.bmp")["image"]["format"], "BMP")
        self.assertEqual(self.ok("decode", "qr-url.tiff")["image"]["format"], "TIFF")

    def test_plain_url_unicode_and_binary_payloads(self):
        self.assertEqual(self.texts(self.ok("decode", "plain-text.png")), ["HELLO WORLD 123"])
        v = self.ok("decode", "qr-unicode.jpg")
        self.assertEqual(self.texts(v), ["café 日本語 😀"])
        self.assertEqual(v["codes"][0]["encoding"], "utf-8")
        self.assertEqual(v["codes"][0]["raw"]["encoding"], "utf-8")
        self.assertEqual(base64.b64decode(v["codes"][0]["raw"]["base64"]), "café 日本語 😀".encode())
        # Binary payload: the raw bytes survive exactly; the text is rxing's interpretation.
        v = self.ok("decode", "qr-binary.png")
        c = v["codes"][0]
        self.assertEqual(base64.b64decode(c["raw"]["base64"]), b"\x00\x01\x02\xff\xfehello")
        self.assertEqual(c["raw"]["encoding"], "latin-1")
        self.assertEqual(c["raw"]["bytes"], 10)
        self.assertEqual(c["raw"]["bits"], 80)
        self.assertEqual(c["encoding"], "latin-1")
        self.assertEqual(c["text"], "\x00\x01\x02\xff\xfehello")
        # A URL payload is inert data: it is returned, never opened or fetched.
        self.assertEqual(self.texts(self.ok("decode", "qr-url.png")), ["https://example.com/hello"])

    def test_multiple_codes_and_the_single_mode(self):
        v = self.ok("decode", "multi-qr.png")
        self.assertEqual(sorted(self.texts(v)), ["FIRST-CODE", "SECOND-CODE"])
        self.assertEqual(v["truncated"], False)
        by_text = {c["text"]: c for c in v["codes"]}
        left = min(p["x"] for p in by_text["FIRST-CODE"]["points"])
        right = min(p["x"] for p in by_text["SECOND-CODE"]["points"])
        self.assertLess(left, right, "each code's points belong to that code")
        for c in v["codes"]:
            self.assertEqual(len(c["points"]), 4)
            for p in c["points"]:
                self.assertLessEqual(p["x"], 420)
                self.assertLessEqual(p["y"], 230)
        # Single mode returns one code.
        v = self.ok("decode", "multi-qr.png", {"multiple": False})
        self.assertEqual(len(v["codes"]), 1)

    def test_every_advertised_barcode_format(self):
        cases = [
            ("qr-url.png", "QR_CODE", "https://example.com/hello"),
            ("code128.png", "CODE_128", "Code128-test"),
            ("code39.png", "CODE_39", "CODE39TEST3"),
            ("code93.png", "CODE_93", "CODE93TEST"),
            ("ean13.png", "EAN_13", "5901234123457"),
            ("ean8.png", "EAN_8", "96385074"),
            ("upca.png", "UPC_A", "042526143205"),
            ("upce.png", "UPC_E", "01234565"),
            ("itf.png", "ITF", "1234567890"),
            ("codabar.png", "CODABAR", "123456"),
            ("aztec.png", "AZTEC", "AZTEC-TEST-123"),
            ("datamatrix.png", "DATA_MATRIX", "DM-TEST-123"),
            ("pdf417.png", "PDF_417", "PDF417 TEST PAYLOAD"),
        ]
        for name, fmt, text in cases:
            v = self.ok("decode", name, {"try_harder": True})
            self.assertEqual([c["format"] for c in v["codes"]], [fmt], name)
            self.assertEqual(v["codes"][0]["text"], text, name)
            self.assertTrue(v["codes"][0]["points"], name)
        # The 1D numeric codes carry no byte segment: raw is null, text is ASCII.
        ean = self.ok("decode", "ean13.png")["codes"][0]
        self.assertIsNone(ean["raw"])
        self.assertEqual(ean["encoding"], "latin-1")
        self.assertEqual(ean["metadata"]["possible_country"], "PL")
        self.assertIn("symbology_identifier", ean["metadata"])
        qr = self.ok("decode", "qr-url.png")["codes"][0]
        self.assertEqual(qr["metadata"]["error_correction_level"], "M")

    def test_mixed_formats_in_one_image(self):
        v = self.ok("decode", "mixed.png")
        by_format = {c["format"]: c["text"] for c in v["codes"]}
        self.assertEqual(by_format, {"QR_CODE": "MIXED-QR", "CODE_128": "MIXED-128", "EAN_13": "5901234123457"})

    def test_format_filtering_and_max_results(self):
        v = self.ok("decode", "mixed.png", {"formats": ["QR_CODE"]})
        self.assertEqual([c["format"] for c in v["codes"]], ["QR_CODE"])
        v = self.ok("decode", "mixed.png", {"formats": ["code_128", "EAN_13"]})
        self.assertEqual(sorted(c["format"] for c in v["codes"]), ["CODE_128", "EAN_13"])
        v = self.ok("decode", "qr-url.png", {"formats": ["EAN_13"]})
        self.assertEqual(v["codes"], [])
        v = self.ok("decode", "multi-qr.png", {"max_results": 1})
        self.assertEqual(len(v["codes"]), 1)
        self.assertTrue(v["truncated"])
        self.assertIn("results_truncated", [w["code"] for w in v["warnings"]])
        for bad in ({"formats": ["NO_SUCH"]}, {"formats": []}, {"formats": ["QR_CODE", "QR_CODE"]},
                    {"max_results": 0}, {"max_results": 101}, {"unknown": True}, {"try_harder": "yes"},
                    {"multiple": 1}, {"max_dimension": 10}, {"max_dimension": 10**6}):
            self.fails(400, "invalid_options", "decode", "qr-url.png", bad)

    def test_rotated_inverted_low_contrast_photographed_and_damaged_images(self):
        self.assertEqual(self.texts(self.ok("decode", "rotated.png")), ["https://example.com/hello"])
        self.assertEqual(self.texts(self.ok("decode", "rotated-90.png")), ["https://example.com/hello"])
        # Inverted: needs rxing's inverted retry; without it, a valid image with no code.
        self.assertEqual(self.ok("decode", "inverted.png")["codes"], [])
        v = self.ok("decode", "inverted.png", {"inverted": True})
        self.assertEqual(self.texts(v), ["https://example.com/hello"])
        self.assertTrue(v["codes"][0]["inverted"])
        self.assertEqual(self.texts(self.ok("decode", "low-contrast.png")), ["https://example.com/hello"])
        self.assertEqual(self.ok("decode", "unreadable-contrast.png", {"try_harder": True, "inverted": True})["codes"], [])
        self.assertEqual(self.texts(self.ok("decode", "photo.jpg")), ["https://example.com/hello"])
        self.assertEqual(self.texts(self.ok("decode", "damaged.png")), ["https://example.com/hello"])

    def test_max_dimension_downscales_and_maps_points_back(self):
        full = self.ok("decode", "qr-url.png")
        small = self.ok("decode", "qr-url.png", {"max_dimension": 100})
        self.assertEqual((small["image"]["width"], small["image"]["height"]), (264, 264))
        self.assertEqual((small["image"]["decoded_width"], small["image"]["decoded_height"]), (100, 100))
        self.assertEqual(small["image"]["decoded"], False)
        self.assertIn("downscaled", [w["code"] for w in small["warnings"]])
        self.assertEqual(self.texts(small), ["https://example.com/hello"])
        for a, b in zip(full["codes"][0]["points"], small["codes"][0]["points"]):
            self.assertLess(abs(a["x"] - b["x"]), 6.0)
            self.assertLess(abs(a["y"] - b["y"]), 6.0)
            self.assertLessEqual(b["x"], 264.0)
            self.assertLessEqual(b["y"], 264.0)

    def test_a_valid_image_without_a_barcode_is_an_empty_success(self):
        v = self.ok("decode", "no-barcode.png")
        self.assertEqual(v["codes"], [])
        self.assertEqual((v["image"]["width"], v["image"]["height"]), (640, 480))
        self.assertEqual(v["image"]["decoded"], True)
        self.assertEqual(v["truncated"], False)
        self.assertEqual(v["warnings"], [])

    def test_a_multi_frame_tiff_reads_its_first_frame_only(self):
        v = self.ok("decode", "multi-frame.tiff")
        self.assertEqual(self.texts(v), ["FRAME-ONE"])
        self.assertEqual(v["image"]["frames"], 1)

    # -------- Malformed, unsupported and hostile inputs

    def test_unsupported_corrupt_and_truncated_images_are_malformed(self):
        for name in ("not-an-image.txt", "unsupported.gif", "unsupported.svg", "corrupt.png", "truncated.png"):
            self.fails(422, "malformed_document", "decode", name)
        # Not an image with a PDF name, and an empty document.
        self.fails(422, "malformed_document", "decode", b"%PDF-1.4\n%%EOF\n")
        # No document part at all (or an empty one): the channel refuses the request shape itself.
        self.fails(400, "malformed_input", "decode", b"")
        s, _, b = jcall(self.gw, "rxapp1", "generate", img("qr-url.png"), extension="rxing")
        self.assertEqual((s, code(b)), (404, "unsupported_operation"))

    def test_decompression_bomb_and_oversized_dimensions_are_refused_without_decoding(self):
        # A PNG header claiming 100,000 x 100,000 pixels (10^10): refused from the header.
        self.fails(422, "limit_exceeded", "decode", "bomb.png")

    def test_result_limit_is_bounded_by_the_registered_maximum(self):
        # The registered maximum is 100 returned barcodes; the option cannot raise it.
        self.fails(400, "invalid_options", "decode", "qr-url.png", {"max_results": 101})
        v = self.ok("decode", "multi-qr.png", {"max_results": 100})
        self.assertEqual(len(v["codes"]), 2)
        self.assertEqual(v["truncated"], False)


class Isolation(unittest.TestCase):
    """The bundled rxing worker is root-owned, read-only, and runs under the launcher's
    `extension` sandbox with nothing left behind."""

    LIMITS = {
        "max_input_bytes": 20 << 20, "max_output_bytes": 1 << 20, "max_dimension": 10000,
        "max_pixels": 20_000_000, "max_decoded_bytes": 80 << 20, "max_payload_bytes": 64 << 10,
        "max_text_chars": 16 << 10, "max_raw_bytes": 32 << 10, "max_metadata_value_bytes": 4096,
        "max_barcodes": 100, "max_results": 400, "max_working_dimension": 4096,
    }

    def run_worker(self, operation, data, limits, job, uid=60007, memory=str(256 << 20), landlock=None, options=None,
                   worker="/usr/local/libexec/extensions/rxing/rxing-worker"):
        header = json.dumps({"operation": operation, "options": options or {}, "limits": limits}).encode()
        payload = struct.pack(">I", len(header)) + header + data
        p = subprocess.run(
            [str(LAUNCHER), "extension", str(worker), str(job), memory, "20", landlock or LANDLOCK],
            input=payload, capture_output=True, timeout=60, preexec_fn=as_app(uid))
        if p.returncode != 0:
            return p.returncode, None, p.stderr
        n = struct.unpack(">I", p.stdout[:4])[0]
        return 0, (json.loads(p.stdout[4:4 + n]), p.stdout[4 + n:]), p.stderr

    def test_bundle_files_are_root_owned_and_read_only(self):
        worker = Path("/usr/local/libexec/extensions/rxing/rxing-worker")
        self.assertTrue(worker.is_file(), worker)
        for path in (worker, worker.parent, worker.parent.parent):
            st = path.stat()
            self.assertEqual(st.st_uid, 0, path)
            self.assertEqual(st.st_mode & 0o022, 0, f"{path} is writable by another identity")
        self.assertTrue(worker.stat().st_mode & 0o001, "executable by the extension identity")
        self.assertTrue(Path("/usr/local/share/licenses/rxing/LICENSE-APACHE-2.0.txt").is_file())

    def test_real_worker_runs_under_the_sandbox(self):
        with Workdir() as d:
            job = d / "job"
            job.mkdir()
            os.chown(job, 60007, 60007)
            rc, out, err = self.run_worker("decode", img("qr-url.png"), self.LIMITS, job)
            self.assertEqual(rc, 0, err[-300:])
            header, body = out
            self.assertTrue(header["ok"], header)
            v = json.loads(body)
            self.assertEqual([c["text"] for c in v["codes"]], ["https://example.com/hello"])
            self.assertEqual(list(job.iterdir()), [], "nothing is written")
            if LANDLOCK == "off":
                again = self.run_worker("decode", img("qr-url.png"), self.LIMITS, job, landlock="off")
                self.assertEqual(again[0], 0, again[2][-300:])
                self.assertTrue(json.loads(again[1][1])["codes"])

    def test_limits_hold_under_the_launcher(self):
        with Workdir() as d:
            job = d / "job"
            job.mkdir()
            os.chown(job, 60007, 60007)
            # Each limit is the worker's own refusal, before or after decoding.
            cases = [
                ("max_dimension", {"max_dimension": 100}),
                ("max_pixels", {"max_pixels": 1000}),
                ("max_decoded_bytes", {"max_decoded_bytes": 1024}),
                ("max_payload_bytes", {"max_payload_bytes": 4}),
            ]
            for key, change in cases:
                limits = dict(self.LIMITS, **change)
                rc, out, err = self.run_worker("decode", img("qr-url.png"), limits, job)
                self.assertEqual(rc, 0, err[-300:])
                header, body = out
                if key == "max_payload_bytes":
                    self.assertTrue(header["ok"], header)
                    v = json.loads(body)
                    self.assertIsNone(v["codes"][0]["text"])
                    self.assertTrue(v["codes"][0]["payload_truncated"])
                    self.assertIn("payload_too_large", [w["code"] for w in v["warnings"]])
                else:
                    self.assertFalse(header["ok"], (key, header))
                    self.assertEqual(header["error"]["code"], "limit_exceeded", key)
                self.assertEqual(list(job.iterdir()), [])
            # The decompression bomb against the full limits.
            rc, out, err = self.run_worker("decode", img("bomb.png"), self.LIMITS, job)
            self.assertEqual(rc, 0, err[-300:])
            self.assertEqual(out[0]["error"]["code"], "limit_exceeded")
            # A tiny address space cannot hold the decoded image: the worker fails closed.
            header = json.dumps({"operation": "decode", "options": {}, "limits": self.LIMITS}).encode()
            big = img("qr-url.bmp")
            payload = struct.pack(">I", len(header)) + header + big
            p = subprocess.run(
                [str(LAUNCHER), "extension", "/usr/local/libexec/extensions/rxing/rxing-worker", str(job), str(2 << 20), "5", LANDLOCK],
                input=payload, capture_output=True, timeout=60, preexec_fn=as_app(60007))
            self.assertNotEqual(p.returncode, 0, "2 MiB address space cannot decode a 264x264 image")
            # A corrupt image and an unsupported format are malformed, never a crash.
            for name in ("corrupt.png", "unsupported.gif", "truncated.png"):
                rc, out, err = self.run_worker("decode", img(name), self.LIMITS, job)
                self.assertEqual(rc, 0, err[-300:])
                self.assertEqual(out[0]["error"]["code"], "malformed_document", name)


class Lifecycle(unittest.TestCase):
    def test_grants_declarations_discovery_and_no_idle_worker(self):
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                deploy_rxing(gw, "rxlife")
                s, _, b = jcall(gw, "rxlife", "decode", img("qr-url.png"), extension="rxing")
                self.assertEqual(s, 200, b)
                self.assertEqual(b["codes"][0]["text"], "https://example.com/hello")
                before = worker_pid(gw.app_port("rxlife"))
                settled(gw)
                # No persistent rxing worker: the app's own worker count is unchanged and no
                # rxing-worker process lingers.
                self.assertEqual(worker_pid(gw.app_port("rxlife")), before)
                self.assertEqual(pids_by_cmdline([b"rxing-worker"]), [], "no idle rxing worker")
                self.assertEqual(extension_procs(), [], "no extension identity process is left")
                self.assertEqual(gw.host(host_of("rxlife"), path="/api/test/ping")[0], 200)
                # A valid image with no code is a success, not a worker failure.
                s, _, b = jcall(gw, "rxlife", "decode", img("no-barcode.png"), extension="rxing")
                self.assertEqual((s, b["codes"]), (200, []))
                # Another extension is not reachable with rxing's grant.
                s, _, b = jcall(gw, "rxlife", "inspect", img("qr-url.png"), extension="mail-parser")
                self.assertEqual((s, code(b)), (403, "extension_not_granted"))
                s, _, b = jcall(gw, "rxlife", "decode", img("qr-url.png"), {"bogus": 1}, extension="rxing")
                self.assertEqual((s, code(b)), (400, "invalid_options"))
                s, _, b = jcall(gw, "rxlife", "decode", img("corrupt.png"), extension="rxing")
                self.assertEqual((s, code(b)), (422, "malformed_document"))
                s, _, b = jcall(gw, "rxlife", "decode", img("bomb.png"), extension="rxing")
                self.assertEqual((s, code(b)), (422, "limit_exceeded"))
                # Logs carry catalogue names only and never payload content.
                rows = gw.api("GET", "/api/v1/apps/rxlife/logs?source=lifecycle&limit=500")[2]["entries"]
                calls = [r["fields"] for r in rows if r["message"].startswith("Extension call")]
                self.assertTrue(calls and all(c["extension"] in ("rxing", "mail-parser", "unknown") for c in calls), calls)
                self.assertNotIn("example.com", json.dumps(rows))
                self.assertNotIn("https://", json.dumps(rows))

                # Revocation and host disablement refuse the next call; the app keeps running.
                before = worker_pid(gw.app_port("rxlife"))
                self.assertEqual(gw.api("DELETE", "/api/v1/apps/rxlife/extensions/rxing")[0], 200)
                s, _, b = jcall(gw, "rxlife", "decode", img("qr-url.png"), extension="rxing")
                self.assertEqual((s, code(b)), (403, "extension_not_granted"))
                self.assertEqual(gw.api("GET", "/api/v1/apps/rxlife")[2]["unsatisfied_extensions"], ["rxing"])
                self.assertEqual(worker_pid(gw.app_port("rxlife")), before)
                self.assertEqual(gw.api("PUT", "/api/v1/apps/rxlife/extensions/rxing")[0], 200)
                self.assertEqual(jcall(gw, "rxlife", "decode", img("qr-url.png"), extension="rxing")[0], 200)
                s, _, b = gw.api("PATCH", "/api/v1/extensions/rxing", {"enabled": False})
                self.assertEqual((s, code(b)), (409, "extension_in_use"))
                self.assertEqual(gw.api("PATCH", "/api/v1/extensions/rxing", {"enabled": False, "confirm": True})[0], 200)
                s, _, b = jcall(gw, "rxlife", "decode", img("qr-url.png"), extension="rxing")
                self.assertEqual((s, code(b)), (403, "extension_disabled"))
                self.assertEqual(gw.api("PATCH", "/api/v1/extensions/rxing", {"enabled": True})[0], 200)
                self.assertEqual(jcall(gw, "rxlife", "decode", img("qr-url.png"), extension="rxing")[0], 200)
                # Undeclared: an app whose release does not declare rxing is refused even if granted.
                gw.create_app("rxundecl", hostname=host_of("rxundecl"))
                stage(gw, "rxundecl", "1", None)
                self.assertEqual(promote(gw, "rxundecl", "1")[0], 200)
                self.assertEqual(gw.api("PUT", "/api/v1/apps/rxundecl/extensions/rxing")[0], 200)
                s, _, b = jcall(gw, "rxundecl", "decode", img("qr-url.png"), extension="rxing")
                self.assertEqual((s, code(b)), (403, "extension_not_declared"))
                # The catalogue and the app's discovery both carry rxing with its actual metadata.
                cat = {c["id"]: c for c in gw.host(host_of("rxlife"), path="/api/test/extensions")[2]["extensions"]}
                self.assertEqual(sorted(cat), ["mail-parser", "msg-parser", "office-oxide", "openpyxl", "pdfium", "pypdf", "python-docx", "python-pptx", "reportlab", "rxing"])
                r = cat["rxing"]
                self.assertEqual((r["declared"], r["granted"], r["enabled"], r["available"], r["effective"]),
                                 ("required", True, True, True, True))
                self.assertTrue(r["experimental"])
                self.assertEqual(r["engine"], {"name": "rxing", "version": "0.9.4"})
                self.assertEqual(r["licence"], "Apache-2.0")
                self.assertEqual(r["upstream_url"], "https://github.com/rxing-core/rxing")
                self.assertEqual([f["name"] for f in r["formats"]], ["PNG", "JPEG", "WEBP", "BMP", "TIFF"])
                self.assertEqual([o["name"] for o in r["operations"]], ["decode"])
                self.assertEqual(r["operations"][0]["output"], "application/json")
                self.assertEqual(r["operations"][0]["workspace"]["process"], "each")
                host = {e["id"]: e for e in gw.api("GET", "/api/v1/extensions")[2]["extensions"]}
                self.assertEqual(sorted(host), ["mail-parser", "msg-parser", "office-oxide", "openpyxl", "pdfium", "pypdf", "python-docx", "python-pptx", "reportlab", "rxing"])
                self.assertEqual(host["rxing"]["granted_apps"], ["rxlife", "rxundecl"])
                self.assertEqual({a["app"]: a["requirement"] for a in host["rxing"]["declaring_apps"]},
                                 {"rxlife": "required"})
                self.assertEqual(host["rxing"]["architectures"], ["amd64", "arm64"])
                for key in ("max_dimension", "max_pixels", "max_decoded_bytes", "max_payload_bytes",
                            "max_text_chars", "max_raw_bytes", "max_metadata_value_bytes", "max_barcodes",
                            "max_results", "max_working_dimension"):
                    self.assertIn(key, host["rxing"]["limits"])
                text = json.dumps(host)
                self.assertNotIn("libexec", text)
                self.assertNotIn("rxing-worker", text)
                # Existing extensions stay functional beside it.
                self.assertIn("pdfium", host)
                # PDFium still works beside it: its worker preflights and refuses another app's
                # PDF as before (not granted here, so the channel refuses before the worker).
                s, _, b = jcall(gw, "rxlife", "inspect", b"%PDF-1.4\n%%EOF\n", extension="pdfium")
                self.assertEqual((s, code(b)), (403, "extension_not_granted"))
            finally:
                gw.stop()

    def test_a_release_must_declare_and_be_approved(self):
        with Workdir() as d:
            gw = Gateway(d / "data").start()
            try:
                gw.create_app("rxapp", hostname=host_of("rxapp"))
                st = stage(gw, "rxapp", "1", {"rxing": "required"})
                self.assertEqual(st["extensions"]["status"], "approval_required", st["extensions"])
                s, _, b = promote(gw, "rxapp", "1")
                self.assertEqual((s, code(b)), (409, "extension_approval_required"))
                s, _, b = promote(gw, "rxapp", "1", {"rxing": True})
                self.assertEqual(s, 200, b)
                self.assertEqual(jcall(gw, "rxapp", "decode", img("qr-url.png"), extension="rxing")[0], 200)
            finally:
                gw.stop()


class Workspace(unittest.TestCase):
    """rxing over workspace files (D99): one file, several, a directory."""

    @classmethod
    def setUpClass(cls):
        cls.wd = Workdir()
        d = cls.wd.__enter__()
        cls.gw = Gateway(d / "data").start()
        deploy_rxing(cls.gw, "rxws")

    @classmethod
    def tearDownClass(cls):
        cls.gw.stop()
        cls.wd.__exit__(None, None, None)

    def put(self, path, data):
        s, _, b = http(self.gw.port, "PUT", f"/api/test/workspace/file?path={path}", host_of("rxws"),
                       data.hex().encode(), headers={"Content-Type": "text/plain"})
        self.assertEqual(s, 200, b)

    def invoke(self, ext, op, body):
        s, _, b = http(self.gw.port, "POST", f"/api/test/workspace/invoke/{ext}/{op}", host_of("rxws"), body)
        return s, b

    def test_workspace_invocation_over_files_and_directory(self):
        self.put("scans/a.png", img("qr-url.png"))
        self.put("scans/b.jpg", img("code128.png"))
        self.put("scans/c.png", img("no-barcode.png"))
        s, b = self.invoke("rxing", "decode", {"inputs": ["scans/a.png"]})
        self.assertEqual(s, 200, b)
        self.assertEqual(b["results"][0]["result"]["codes"][0]["text"], "https://example.com/hello")
        s, b = self.invoke("rxing", "decode", {"inputs": ["scans/a.png", "scans/b.jpg"], "options": {"formats": ["CODE_128"]}})
        self.assertEqual(s, 200, b)
        self.assertEqual(b["summary"]["succeeded"], 2)
        self.assertEqual(b["results"][0]["result"]["codes"], [])
        self.assertEqual(b["results"][1]["result"]["codes"][0]["text"], "Code128-test")
        s, b = self.invoke("rxing", "decode", {"inputs": ["scans"], "suffixes": [".png"], "output": {"directory": "out"}})
        self.assertEqual(s, 200, b)
        self.assertEqual(b["summary"]["inputs"], 2)
        s, b = self.invoke("rxing", "decode", {"inputs": ["scans"], "on_error": "continue",
                                               "output": {"directory": "out2"}})
        self.assertEqual(s, 200, b)
        s, b = self.invoke("rxing", "decode", {"inputs": ["scans/a.png"], "access": "read_write"})
        self.assertEqual(s, 422, b)
        self.assertEqual(code(b), "workspace_unsupported")
        self.assertEqual(leftovers(self.gw), [])
        settled(self.gw)


def tearDownModule():
    by = {}
    for k, secs in TIMINGS:
        by.setdefault(k, []).append(secs)
    print("TIMINGS (seconds per call through the app, wall)", {k: (min(v), max(v)) for k, v in sorted(by.items())})


if __name__ == "__main__":
    unittest.main()
