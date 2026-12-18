"""Document extension worker (D101)."""

import traceback

from . import common


def run(req):
    ext = req.extension
    if ext == "openpyxl":
        from . import xlsx

        return xlsx.run(req)
    if ext == "python-docx":
        from . import word

        return word.run(req)
    if ext == "python-pptx":
        from . import slides

        return slides.run(req)
    if ext == "pypdf":
        from . import pdfops

        return pdfops.run(req)
    if ext == "reportlab":
        from . import pdfgen

        return pdfgen.run(req)
    raise common.unsupported("no such extension in this worker")


def main():
    try:
        req = common.read_request()
        result = run(req)
        content_type, meta, body = result
        max_out = int(req.limits.get("max_output_bytes", 32 * common.MIB))
        if len(body) > max_out:
            raise common.limit("the result is larger than the output limit")
        common.respond(result)
    except common.Fail as fail:
        common.respond(fail)
    except SystemExit:
        raise
    except BaseException:  # noqa: BLE001 — a crash is a refusal, never a partial answer
        # The traceback goes to stderr, which the gateway discards; no document content.
        traceback.print_exc()
        common.respond(common.Fail("internal", "the worker failed"))
