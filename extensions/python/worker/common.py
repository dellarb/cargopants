"""Shared protocol, limits, errors and option helpers for the document worker (D101).

The gateway–worker protocol (PROTOCOL_VERSION 1): the request is a big-endian u32 header length,
a JSON header and then bytes. An inline call sends one document (no `inputs` in the header); a
workspace `together` call sends `inputs`: [{path, size}] followed by each file's bytes in that
order. The answer is a big-endian u32 header length, a JSON header
`{"ok": true, "content_type": ..., "meta": ...}` and the payload, or
`{"ok": false, "error": {"code": ..., "message": ...}}` with no payload.

A document operation answers with the document's bytes and its MIME type, or — when it produced
more than one file (`pdf.split`) — with `application/json` and `{"files": [{"name",
"content_type", "data" (base64)}]}`. Nothing is ever written to disk by the worker.
"""

import base64
import io
import json
import struct
import sys

HEADER_LIMIT = 64 * 1024
MIB = 1024 * 1024


class Fail(Exception):
    """A refusal with a stable code (mapped by the gateway to its HTTP status)."""

    def __init__(self, code, message):
        super().__init__(message)
        self.code = code
        self.message = message[:4000]


def invalid(message):
    return Fail("invalid_options", message)


def malformed(message):
    return Fail("malformed_document", message)


def limit(message):
    return Fail("limit_exceeded", message)


def unsupported(message):
    return Fail("unsupported_operation", message)


class Request:
    def __init__(self, header, inputs):
        self.extension = header.get("extension") or ""
        self.operation = header.get("operation") or ""
        self.options = header.get("options")
        if self.options is None:
            self.options = {}
        self.limits = header.get("limits") or {}
        self.inputs = inputs  # [(path, bytes)]

    @property
    def document(self):
        """The one inline document (bytes), or the first input's bytes."""
        if len(self.inputs) == 1:
            return self.inputs[0][1]
        raise malformed("this operation takes one document")


def _read_exact(stream, n):
    data = stream.read(n)
    if data is None or len(data) != n:
        raise Fail("malformed_request", "the request is truncated")
    return data


def read_request():
    stdin = sys.stdin.buffer
    raw = stdin.read(4)
    if len(raw) != 4:
        raise Fail("malformed_request", "missing request header")
    (n,) = struct.unpack(">I", raw)
    if n == 0 or n > HEADER_LIMIT:
        raise Fail("malformed_request", "invalid request header length")
    header = json.loads(_read_exact(stdin, n).decode("utf-8"))
    if not isinstance(header, dict):
        raise Fail("malformed_request", "the request header is not an object")
    limits = header.get("limits") or {}
    max_input = int(limits.get("max_input_bytes", 32 * MIB))
    named = header.get("inputs")
    inputs = []
    if named is None:
        body = stdin.read(max_input + 1)
        if len(body) > max_input:
            raise Fail("limit_exceeded", "the document is larger than the input limit")
        inputs.append(("", body))
    else:
        if not isinstance(named, list):
            raise Fail("malformed_request", "`inputs` is not a list")
        total = 0
        for entry in named:
            if not isinstance(entry, dict) or not isinstance(entry.get("size"), int):
                raise Fail("malformed_request", "an input is not {path, size}")
            size = entry["size"]
            total += size
            if size < 0 or total > max_input:
                raise Fail("limit_exceeded", "the inputs are larger than the input limit")
        for entry in named:
            data = _read_exact(stdin, entry["size"])
            inputs.append((str(entry.get("path") or ""), data))
    return Request(header, inputs)


def respond(result):
    """Write one answer (a Result-like (content_type, meta, body) or a Fail)."""
    out = sys.stdout.buffer
    try:
        content_type, meta, body = result
        header = {"ok": True, "content_type": content_type, "meta": meta}
        payload = body
    except TypeError:
        fail = result
        header = {"ok": False, "error": {"code": fail.code, "message": fail.message}}
        payload = b""
    encoded = json.dumps(header, ensure_ascii=True, separators=(",", ":")).encode("ascii")
    if len(encoded) > HEADER_LIMIT:
        encoded = b'{"ok":false,"error":{"code":"internal","message":"the answer header is too large"}}'
        payload = b""
    out.write(struct.pack(">I", len(encoded)))
    out.write(encoded)
    out.write(payload)
    out.flush()


def json_result(value, warnings=None):
    """A JSON result. `warnings` (a list of {code, message}) is added when non-empty."""
    if warnings:
        value = dict(value)
        value["warnings"] = list(warnings)
    return ("application/json", None, json.dumps(value, ensure_ascii=False, default=str).encode("utf-8"))


def document_result(data, content_type, meta=None):
    if not data:
        raise Fail("internal", "the operation produced no document")
    return (content_type, meta, bytes(data))


def files_result(files, meta=None):
    """Several produced files (pdf.split): [{"name", "content_type", "data"}] with base64 data."""
    encoded = []
    for item in files:
        encoded.append(
            {
                "name": item["name"],
                "content_type": item["content_type"],
                "data": base64.b64encode(item["data"]).decode("ascii"),
            }
        )
    return ("application/json", meta, json.dumps({"files": encoded}).encode("utf-8"))


# ---------------------------------------------------------------------------- option checks

def is_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def is_number(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def check_options(options, allowed, required=()):
    """Refuse unknown option fields and missing required ones (D95 strict options)."""
    if not isinstance(options, dict):
        raise invalid("`options` must be a JSON object")
    unknown = sorted(k for k in options if k not in allowed)
    if unknown:
        raise invalid(f"unknown option: {unknown[0]}")
    for key in required:
        if key not in options or options[key] is None:
            raise invalid(f"the option `{key}` is required")


def opt_str(options, key, default=None, *, allow_empty=False, max_len=1_000_000):
    v = options.get(key, default)
    if v is None:
        return default
    if not isinstance(v, str):
        raise invalid(f"`{key}` must be a string")
    if not allow_empty and v == "":
        raise invalid(f"`{key}` cannot be empty")
    if len(v) > max_len:
        raise invalid(f"`{key}` is longer than {max_len} characters")
    return v


def opt_int(options, key, default=None, *, minimum=None, maximum=None, required=False):
    v = options.get(key, default)
    if v is None:
        if required:
            raise invalid(f"the option `{key}` is required")
        return default
    if not is_int(v):
        raise invalid(f"`{key}` must be an integer")
    if minimum is not None and v < minimum:
        raise invalid(f"`{key}` must be at least {minimum}")
    if maximum is not None and v > maximum:
        raise invalid(f"`{key}` must be at most {maximum}")
    return v


def opt_num(options, key, default=None, *, minimum=None, maximum=None, required=False):
    v = options.get(key, default)
    if v is None:
        if required:
            raise invalid(f"the option `{key}` is required")
        return default
    if not is_number(v):
        raise invalid(f"`{key}` must be a number")
    if minimum is not None and v < minimum:
        raise invalid(f"`{key}` must be at least {minimum}")
    if maximum is not None and v > maximum:
        raise invalid(f"`{key}` must be at most {maximum}")
    return float(v)


def opt_bool(options, key, default=None):
    v = options.get(key, default)
    if v is None:
        return default
    if not isinstance(v, bool):
        raise invalid(f"`{key}` must be true or false")
    return v


def opt_list(options, key, default=None, *, max_items=None, item_type=None, allow_none=False):
    v = options.get(key, default)
    if v is None:
        return default
    if not isinstance(v, list):
        raise invalid(f"`{key}` must be a list")
    if max_items is not None and len(v) > max_items:
        raise limit(f"`{key}` holds more than {max_items} entries")
    if item_type is not None:
        for item in v:
            if not isinstance(item, item_type):
                raise invalid(f"every entry of `{key}` must be {item_type.__name__}")
    return v


def opt_obj(options, key, default=None):
    v = options.get(key, default)
    if v is None:
        return default
    if not isinstance(v, dict):
        raise invalid(f"`{key}` must be an object")
    return v


def check_str(value, what, *, allow_empty=False, max_len=1_000_000):
    if not isinstance(value, str):
        raise invalid(f"`{what}` must be a string")
    if not allow_empty and value == "":
        raise invalid(f"`{what}` cannot be empty")
    if len(value) > max_len:
        raise invalid(f"`{what}` is longer than {max_len} characters")
    return value


def check_choice(value, what, choices):
    if value not in choices:
        raise invalid(f"`{what}` must be one of: {', '.join(choices)}")
    return value


def to_bytes(value, what="data"):
    """Bytes for a supplied binary value: {"base64": ...} or a plain string (UTF-8)."""
    if isinstance(value, dict):
        check_options(value, {"base64"}, required=("base64",))
        text = value["base64"]
        if not isinstance(text, str):
            raise invalid(f"`{what}.base64` must be a string")
        try:
            return base64.b64decode(text.encode("ascii"), validate=True)
        except Exception:
            raise invalid(f"`{what}.base64` is not valid base64")
    if isinstance(value, str):
        return value.encode("utf-8")
    raise invalid(f"`{what}` must be a string or {{\"base64\": ...}}")


def b64(data):
    return base64.b64encode(data).decode("ascii")


def clip(text, n=200):
    """A bounded, harmless excerpt for a message: never the whole document."""
    if text is None:
        return ""
    text = str(text).replace("\r", " ").replace("\n", " ")
    return text if len(text) <= n else text[: n - 1] + "…"


def warn(warnings, code, message):
    warnings.append({"code": code, "message": message})


# ---------------------------------------------------------------------------- package guards

def package_limits(limits, defaults=None):
    base = {
        "max_package_bytes": 128 * MIB,
        "max_package_entries": 20_000,
        "max_compression_ratio": 100,
    }
    if defaults:
        base.update(defaults)
    for k in base:
        if k in limits:
            base[k] = int(limits[k])
    return base


def scan_package(data, limits, what="document"):
    """Check an OOXML zip package before a library opens it: size, entry count and each entry's
    declared uncompressed size (against the compression ratio), so a zip bomb or a package
    with absurd entries is refused before decompression starts."""
    import zipfile

    lim = package_limits(limits)
    if len(data) > lim["max_package_bytes"]:
        raise limit(f"the {what} package is larger than the registered package limit")
    try:
        zf = zipfile.ZipFile(io.BytesIO(data))
    except zipfile.BadZipFile:
        raise malformed(f"the {what} is not a valid Office Open XML package")
    with zf:
        infos = zf.infolist()
        if len(infos) > lim["max_package_entries"]:
            raise limit(f"the {what} package has more than {lim['max_package_entries']} entries")
        total = 0
        for info in infos:
            if info.file_size < 0:
                raise malformed(f"the {what} package has an invalid entry")
            total += info.file_size
            if total > lim["max_package_bytes"]:
                raise limit(f"the {what} package expands past the registered package limit")
            if info.compress_size > 0:
                ratio = info.file_size / max(info.compress_size, 1)
                if ratio > lim["max_compression_ratio"] and info.file_size > 1 * MIB:
                    raise limit(f"the {what} package has an entry compressed past the allowed ratio")
        return [i.filename for i in infos]


def check_output_size(data, limits):
    if len(data) > int(limits.get("max_output_bytes", 32 * MIB)):
        raise limit("the produced document is larger than the output limit")
    return data


# ---------------------------------------------------------------------------- assets

class Assets:
    """Images and other assets supplied with one call.

    Two ways, both bounded by the registered `max_assets` and `max_image_bytes` limits:
    - `options["assets"]`: a list of `{"name": "logo", "content_type": "image/png", "base64":
      "..."}` (or `"text": "..."` for text assets); referenced by name in options.
    - workspace/inline inputs after the first document: `[{"input": 1}]` style references in
      options address `req.inputs[index]` directly (see `ref`), or by name with
      `{"asset": "logo"}` when the asset list holds a named entry.
    An asset is only ever read as bytes; its content type is checked where the format needs it.
    """

    def __init__(self, req):
        self.req = req
        self.limits = req.limits
        self.max_assets = int(req.limits.get("max_assets", 64))
        self.max_image_bytes = int(req.limits.get("max_image_bytes", 8 * MIB))
        self.by_name = {}
        declared = (req.options or {}).get("assets")
        if declared is not None:
            if not isinstance(declared, list):
                raise invalid("`assets` must be a list")
            if len(declared) > self.max_assets:
                raise limit(f"at most {self.max_assets} assets may be supplied")
            for i, item in enumerate(declared):
                if not isinstance(item, dict):
                    raise invalid(f"`assets[{i}]` must be an object")
                check_options(item, {"name", "content_type", "base64", "text", "filename"})
                name = item.get("name")
                if not isinstance(name, str) or not name or len(name) > 200:
                    raise invalid(f"`assets[{i}].name` must be a short non-empty string")
                if name in self.by_name:
                    raise invalid(f"asset `{name}` is supplied twice")
                if "base64" in item and "text" in item:
                    raise invalid(f"asset `{name}` cannot have both base64 and text")
                if "base64" in item:
                    raw = item["base64"]
                    if not isinstance(raw, str):
                        raise invalid(f"asset `{name}`.base64 must be a string")
                    try:
                        data = base64.b64decode(raw.encode("ascii"), validate=True)
                    except Exception:
                        raise invalid(f"asset `{name}` is not valid base64")
                elif "text" in item:
                    if not isinstance(item["text"], str):
                        raise invalid(f"asset `{name}`.text must be a string")
                    data = item["text"].encode("utf-8")
                else:
                    raise invalid(f"asset `{name}` needs base64 or text data")
                if len(data) > self.max_image_bytes:
                    raise limit(f"asset `{name}` is larger than {self.max_image_bytes // MIB} MiB")
                ctype = item.get("content_type")
                if ctype is not None and not isinstance(ctype, str):
                    raise invalid(f"asset `{name}`.content_type must be a string")
                self.by_name[name] = (data, ctype)

    def resolve(self, ref, what="image"):
        """Bytes for a reference: a named supplied asset, or an input by index."""
        if isinstance(ref, str):
            if ref.startswith("@"):
                ref = ref[1:]
            if ref in self.by_name:
                return self.by_name[ref][0]
            for path, data in self.req.inputs:
                if path == "asset:" + ref or path == ref:
                    if len(data) > self.max_image_bytes:
                        raise limit(f"asset `{clip(ref, 80)}` is larger than {self.max_image_bytes // MIB} MiB")
                    return data
            raise invalid(f"`{what}` refers to unknown asset `{ref}`")
        if isinstance(ref, dict):
            if set(ref) == {"input"}:
                idx = ref["input"]
                if not is_int(idx) or idx < 0 or idx >= len(self.req.inputs):
                    raise invalid(f"`{what}`.input must name one of the {len(self.req.inputs)} supplied inputs")
                data = self.req.inputs[idx][1]
                if len(data) > self.max_image_bytes:
                    raise limit(f"input {idx} is larger than {self.max_image_bytes // MIB} MiB")
                return data
            if set(ref) == {"path"}:
                want = ref["path"]
                for path, data in self.req.inputs:
                    if path == want or path == "asset:" + str(want):
                        if len(data) > self.max_image_bytes:
                            raise limit(f"`{what}` is larger than {self.max_image_bytes // MIB} MiB")
                        return data
                raise invalid(f"`{what}`.path `{clip(want, 80)}` is not one of the supplied inputs")
            if set(ref) == {"asset"}:
                return self.resolve(ref["asset"], what)
            if set(ref) == {"base64"}:
                data = to_bytes(ref, what)
                if len(data) > self.max_image_bytes:
                    raise limit(f"`{what}` is larger than {self.max_image_bytes // MIB} MiB")
                return data
        raise invalid(f"`{what}` must be a supplied asset name or an object: asset, input or base64")


def lossy(message):
    """A refusal because saving would silently drop or invalidate content (D101 fidelity rule)."""
    return Fail("unsupported_content", message)


def encrypted(message):
    return Fail("encrypted_document", message)


def primary_inputs(req, options=None, *, key="document"):
    """The inputs that are documents (not assets). `options[key]` may name one by index or path;
    otherwise every input except those supplied as `asset:<name>` parts, in order."""
    options = options if options is not None else req.options
    sel = options.get(key) if isinstance(options, dict) else None
    if sel is not None:
        if is_int(sel) and 0 <= sel < len(req.inputs):
            return [req.inputs[sel]]
        if isinstance(sel, str):
            for item in req.inputs:
                if item[0] == sel:
                    return [item]
        raise invalid(f"`{key}` must be the index or workspace path of one of the {len(req.inputs)} supplied inputs")
    return [i for i in req.inputs if not i[0].startswith("asset:")]


def one_document(req, options=None):
    docs = primary_inputs(req, options)
    if len(docs) != 1:
        if not docs:
            raise invalid("this operation needs a document")
        raise invalid(
            "this operation takes one document; with several inputs name the document with the "
            "`document` option (an index or a workspace path), the others are assets"
        )
    return docs[0][1]


def _preserve(node):
    if node.tag.startswith("{http://schemas.openxmlformats.org/wordprocessingml/"):
        node.set("{http://www.w3.org/XML/1998/namespace}space", "preserve")


def replace_in_nodes(nodes, pattern, make, limit_n=None):
    """Replace regex matches in a paragraph across run boundaries; the replacement takes the
    formatting of the first run the match touches. Returns the number replaced."""
    if not nodes:
        return 0
    text = "".join(t.text or "" for t in nodes)
    matches = list(pattern.finditer(text))
    if limit_n is not None:
        matches = matches[:limit_n]
    if not matches:
        return 0
    bounds, pos = [], 0
    for t in nodes:
        n = len(t.text or "")
        bounds.append((pos, pos + n))
        pos += n
    for m in reversed(matches):
        s, e = m.span()
        hit = [i for i, (a, b) in enumerate(bounds) if b > a and a < e and b > s]
        if not hit:
            hit = [next((i for i, (a, b) in enumerate(bounds) if a <= s <= b), 0)]
        first = hit[0]
        a0, b0 = bounds[first]
        t0 = nodes[first]
        old0 = t0.text or ""
        new = make(m)
        if isinstance(new, str):
            t0.text = old0[: s - a0] + new + (old0[e - a0:] if len(hit) == 1 else "")
            _preserve(t0)
        else:
            t0.text = old0[: s - a0] + (old0[e - a0:] if len(hit) == 1 else "")
            _preserve(t0)
            new(t0)
        for i in hit[1:]:
            a, b = bounds[i]
            old = nodes[i].text or ""
            nodes[i].text = old[max(e - a, 0):] if e < b else ""
            _preserve(nodes[i])
        # rebuild offsets after this edit is not needed: later matches are before this one
    return len(matches)


