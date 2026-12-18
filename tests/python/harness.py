"""Speak the document worker's stdin/stdout protocol (D101) for the Python-level tests."""
import json
import os
import struct
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
WORKER = os.path.join(ROOT, "extensions", "python", "document-worker")
PY = os.environ.get("DOCUMENT_WORKER_PYTHON", sys.executable)

LIMITS = {
    "max_input_bytes": 20 * 1024 * 1024, "max_output_bytes": 32 * 1024 * 1024,
    "max_package_bytes": 128 * 1024 * 1024, "max_package_entries": 20000, "max_compression_ratio": 100,
    "max_operations": 2000, "max_cells": 200000, "max_image_bytes": 8 * 1024 * 1024, "max_images": 200,
    "max_text_chars": 4 * 1024 * 1024, "max_series_points": 50000, "max_assets": 64,
}


class Reply:
    def __init__(self, header, body):
        self.header, self.body = header, body
        self.ok = header.get("ok", False)
        self.meta = header.get("meta") or {}
        self.error = header.get("error") or {}
        self.content_type = header.get("content_type")

    @property
    def json(self):
        return json.loads(self.body)

    @property
    def warnings(self):
        return (self.json.get("warnings") if self.content_type == "application/json" else self.meta.get("warnings")) or []


def call(extension, operation, options=None, inputs=None, limits=None, named=None):
    """inputs: list of bytes (inline when one and `named` is falsy) or [(path, bytes)]."""
    lim = dict(LIMITS)
    lim.update(limits or {})
    header = {"extension": extension, "operation": operation, "options": options or {}, "limits": lim}
    inputs = inputs or []
    body = b""
    if named or len(inputs) != 1:
        pairs = [(p, b) for p, b in inputs] if inputs and isinstance(inputs[0], tuple) else [(f"in{i}", b) for i, b in enumerate(inputs)]
        header["inputs"] = [{"path": p, "size": len(b)} for p, b in pairs]
        body = b"".join(b for _, b in pairs)
    else:
        body = inputs[0]
    h = json.dumps(header).encode()
    proc = subprocess.run([PY, "-I", WORKER], input=struct.pack(">I", len(h)) + h + body,
                          capture_output=True, timeout=120, cwd="/tmp")
    out = proc.stdout
    (n,) = struct.unpack(">I", out[:4])
    return Reply(json.loads(out[4:4 + n]), out[4 + n:])
