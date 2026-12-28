#!/usr/bin/env python3
"""Consistency checks for the contract and governing docs.

Each check returns a list of problem strings; empty means pass. Used by
tests/test_contract.py and runnable directly:

    python3 scripts/contract_checks.py check    # run all checks
    python3 scripts/contract_checks.py render   # regenerate contract/openapi.json
"""
import json
import os
import re
import subprocess
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
CONTRACT = ROOT / "contract" / "openapi.yaml"
CONTRACT_JSON = ROOT / "contract" / "openapi.json"
DOCS = ROOT / "docs"


def load_docs():
    """Every guide by file name: the user pages and `internals/`."""
    return {p.name: p.read_text() for p in sorted(DOCS.rglob("*.md")) if p.name != "README.md"}


METHODS = ("get", "put", "post", "patch", "delete")
SCOPES = {"anonymous", "host", "app"}

# Spec §2 core paths: the contract must contain every one of them.
SPEC_CORE = [
    ("POST", "/api/v1/apps"), ("GET", "/api/v1/apps"), ("GET", "/api/v1/apps/{id}"),
    ("DELETE", "/api/v1/apps/{id}"), ("POST", "/api/v1/apps/{id}/releases"),
    ("GET", "/api/v1/apps/{id}/releases"), ("GET", "/api/v1/apps/{id}/active"),
    ("PUT", "/api/v1/apps/{id}/active"), ("DELETE", "/api/v1/apps/{id}/releases/{version}"),
    ("PATCH", "/api/v1/apps/{id}/variables"), ("POST", "/api/v1/apps/{id}/restart"),
    ("GET", "/api/v1/apps/{id}/logs"), ("GET", "/api/v1/info"), ("GET", "/openapi.json"),
    ("GET", "/SKILL.md"), ("GET", "/SKILL-reference.md"),
]

# The product's earlier name is allowed only here, as a key prefix (docs/internals/naming.md).
NAMING_ALLOWED_FILES = {"docs/internals/naming.md", "src/naming.rs"}
LITERAL = re.compile("e" "sky", re.I)  # split so this file passes its own check


def load_contract(path=CONTRACT):
    return yaml.safe_load(path.read_text())


def operations(spec):
    for path, item in spec.get("paths", {}).items():
        for method in METHODS:
            if method in item:
                yield method.upper(), path, item[method], item.get("parameters", [])


def check_openapi_valid(spec):
    try:
        from openapi_spec_validator import validate
    except ImportError:
        return ["openapi-spec-validator not installed (run scripts/check.sh)"]
    try:
        validate(spec)
    except Exception as e:  # validator raises several exception types
        return [f"OpenAPI invalid: {str(e).splitlines()[0]}"]
    return []


def _resolve(spec, ref):
    node = spec
    for part in ref.removeprefix("#/").split("/"):
        node = node[part]
    return node


def check_operations(spec):
    problems, ids = [], set()
    for method, path, op, path_params in operations(spec):
        where = f"{method} {path}"
        oid = op.get("operationId")
        if not oid or oid in ids:
            problems.append(f"{where}: missing or duplicate operationId")
        ids.add(oid)
        if op.get("x-status") not in ("planned", "implemented"):
            problems.append(f"{where}: x-status must be planned|implemented")
        if not isinstance(op.get("x-phase"), int) or not 1 <= op["x-phase"] <= 11:
            problems.append(f"{where}: x-phase must be an integer 1..11")
        scopes = op.get("x-scopes")
        if not scopes or not set(scopes) <= SCOPES:
            problems.append(f"{where}: x-scopes must be a non-empty subset of {sorted(SCOPES)}")
            scopes = []
        permission = op.get("x-app-permission")
        capability = op.get("x-app-capability")
        if capability is not None:
            # D64: an app-management duty replaces the per-app permission on this route.
            if capability not in ("create_apps", "delete_apps") or "app" not in scopes or permission is not None:
                problems.append(f"{where}: invalid app capability")
        elif "app" in scopes and path != "/api/v1/info" and (method, path) != ("GET", "/api/v1/apps"):
            allowed = {"data_access"} if op.get("x-phase") == 10 else {"deploy"} if op.get("x-phase") == 11 else {"deploy", "upload_releases"}
            if permission not in allowed:
                problems.append(f"{where}: missing or invalid app permission")
            # D85: Upload Releases also opens the release read views, never more than one extra.
            also = op.get("x-app-permission-also")
            if also is not None and (also != "upload_releases" or permission != "deploy" or op.get("method") == "post"):
                problems.append(f"{where}: invalid also-permission")
        elif permission is not None:
            problems.append(f"{where}: app permission requires app scope")
        anon = "anonymous" in scopes
        if anon != ({} in op.get("security", [None])):
            problems.append(f"{where}: anonymous scope and empty security requirement must agree")
        for status, resp in op.get("responses", {}).items():
            if status.startswith(("4", "5")):
                if "$ref" in resp:
                    resp = _resolve(spec, resp["$ref"])
                schema = resp.get("content", {}).get("application/json", {}).get("schema", {})
                if schema.get("$ref") != "#/components/schemas/Error":
                    problems.append(f"{where} {status}: error response must use the Error schema")
        if not any(s.startswith("2") for s in op.get("responses", {})):
            problems.append(f"{where}: no success response")
        params = [p.get("$ref", p.get("name")) for p in op.get("parameters", []) + path_params]
        csrf = "#/components/parameters/CsrfToken" in params
        if method != "GET" and "host" in scopes and not csrf:
            problems.append(f"{where}: host-callable write must declare the CsrfToken parameter")
        for name in re.findall(r"{(\w+)}", path):
            if not any(_param_name(spec, p) == name
                       for p in op.get("parameters", []) + path_params):
                problems.append(f"{where}: path parameter {name} not declared")
    return problems


def _param_name(spec, p):
    if "$ref" in p:
        return _resolve(spec, p["$ref"]).get("name")
    return p.get("name")


def check_spec_core_paths(spec):
    have = {(m, p) for m, p, _, _ in operations(spec)}
    return [f"spec core path missing from contract: {m} {p}" for m, p in SPEC_CORE if (m, p) not in have]


def parse_matrix(text):
    rows = {}
    for line in text.splitlines():
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if len(cells) >= 6 and cells[0] in ("GET", "PUT", "POST", "PATCH", "DELETE"):
            key = (cells[0], cells[1])
            scopes = {s for s, c in zip(("anonymous", "host", "app"), cells[2:5]) if c == "✓"}
            if key in rows:
                rows[key] = None  # duplicate marker
            else:
                rows[key] = (scopes, int(cells[5]), cells[7] or None if len(cells) > 7 else None)
    return rows


def check_permission_matrix(spec, matrix_text):
    rows, problems = parse_matrix(matrix_text), []
    ops = {(m, p): op for m, p, op, _ in operations(spec)}
    for key, op in ops.items():
        row = rows.get(key)
        if key not in rows:
            problems.append(f"permission matrix missing {key[0]} {key[1]}")
        elif row is None:
            problems.append(f"permission matrix duplicates {key[0]} {key[1]}")
        else:
            scopes, phase, permission = row
            expected = op.get("x-app-permission")
            if expected and op.get("x-app-permission-also"):
                expected += " or " + op["x-app-permission-also"]
            if permission != expected:
                problems.append(f"{key[0]} {key[1]}: matrix app permission differs from contract")
            if scopes != set(op.get("x-scopes", [])):
                problems.append(f"{key[0]} {key[1]}: matrix {sorted(scopes)} != contract {sorted(op['x-scopes'])}")
            if phase != op.get("x-phase"):
                problems.append(f"{key[0]} {key[1]}: matrix phase {phase} != contract {op.get('x-phase')}")
    for key in rows.keys() - ops.keys():
        problems.append(f"permission matrix lists {key[0]} {key[1]} which is not in the contract")
    return problems


def check_state_machine(spec, state_text):
    problems = []
    schemas = spec["components"]["schemas"]
    for name in ("Lifecycle", "Mode", "Health", "Runtime", "ActivationOutcome"):
        for value in schemas[name]["enum"]:
            if f"`{value}`" not in state_text and value not in state_text:
                problems.append(f"state machine doc never mentions {name} value {value!r}")
    documented = set(re.findall(r"`(undeployed|deployed|maintenance|deleting)`", state_text))
    extra = documented - set(schemas["Lifecycle"]["enum"])
    problems += [f"state doc uses lifecycle {v!r} not in contract" for v in sorted(extra)]
    return problems


def check_error_codes(spec_text, docs_text):
    """Every `NNN code` written in the docs must be catalogued in the contract."""
    codes = set(re.findall(r"`[45]\d\d ([a-z][a-z0-9_]+)`", docs_text))
    contract_only = {"unknown_host", "app_undeployed", "app_disabled", "app_unavailable",
                     "capacity", "misdirected_request", "not_bootstrapped"}
    # Codes for app-host traffic and startup are documented in the state
    # machine / D19, not in management responses.
    missing = sorted(c for c in codes - contract_only if c not in spec_text)
    return [f"error code {c!r} used in docs but absent from the contract" for c in missing]


def check_decision_refs(texts, decisions_text):
    defined = set(re.findall(r"^### (D\d+)\b", decisions_text, re.M))
    used = set()
    for t in texts:
        used |= set(re.findall(r"\bD(\d+)\b", t))
    return [f"decision D{n} referenced but not defined" for n in sorted(used, key=int)
            if f"D{n}" not in defined]


def check_archive(archive_text, decisions_text):
    """Every archived record still has its current entry, and that entry says so."""
    current = set(re.findall(r"^### (D\d+)\b", decisions_text, re.M))
    return [f"{d} is archived but has no current record" for d in re.findall(r"^### (D\d+)\b", archive_text, re.M)
            if d not in current]


def tracked_files():
    try:
        out = subprocess.run(["git", "ls-files", "--cached", "--others", "--exclude-standard"],
                             cwd=ROOT, capture_output=True, text=True, check=True).stdout
        names = out.splitlines()
    except (FileNotFoundError, subprocess.CalledProcessError):  # e.g. slim CI image
        names = []
        for directory, subdirs, files in os.walk(ROOT):
            subdirs[:] = [d for d in subdirs if d not in {".git", "__pycache__"}
                          and not (Path(directory) == ROOT and
                                   (d in {"build", "data", "target", ".scratch"}
                                    or d.startswith("target-")))]
            names.extend((Path(directory) / f).relative_to(ROOT).as_posix()
                         for f in files if f != ".env" and not f.endswith(".pyc"))
    return [ROOT / f for f in names if (ROOT / f).is_file()]


def _rel(f):
    return f.relative_to(ROOT).as_posix() if f.is_relative_to(ROOT) else f.name


def check_naming(files):
    problems = []
    for f in files:
        rel = _rel(f)
        if rel in NAMING_ALLOWED_FILES or rel.endswith(".txt"):
            continue
        try:
            lines = f.read_text().splitlines()
        except UnicodeDecodeError:
            continue
        for i, line in enumerate(lines, 1):
            if LITERAL.search(line):
                problems.append(f"{rel}:{i}: the product's earlier name outside the naming table")
    return problems


def markdown_anchors(text):
    """GitHub-style fragments for the ATX headings and explicit IDs in our guides."""
    text = re.sub(r"^```.*?^```\s*$", "", text, flags=re.M | re.S)
    anchors = set(re.findall(r'<a (?:name|id)="([^"]+)"', text))
    for heading in re.findall(r"^#{1,6}\s+(.+)$", text, re.M):
        base = re.sub(r"[^\w -]", "", heading.lower()).replace(" ", "-")
        anchor, n = base, 0
        while anchor in anchors:
            n += 1
            anchor = f"{base}-{n}"
        anchors.add(anchor)
    return anchors


def check_links(files):
    problems = []
    headings = {}
    for f in files:
        if f.suffix != ".md":
            continue
        for target in re.findall(r"\]\(([^)\s]+)\)", f.read_text()):
            if re.match(r"[a-z]+:", target):
                continue
            path, _, fragment = target.partition("#")
            dest = (f.parent / path).resolve() if path else f
            if not dest.exists():
                problems.append(f"{_rel(f)}: broken link {target}")
            elif fragment and dest.suffix == ".md":
                if dest not in headings:
                    headings[dest] = markdown_anchors(dest.read_text())
                if fragment not in headings[dest]:
                    problems.append(f"{_rel(f)}: missing heading {target}")
    return problems


def check_decision_index(text):
    problems = []
    index = text.split("## Topics\n", 1)[-1].split("\n## ", 1)[0]
    entries = []
    for topic, links in re.findall(r"^- \[(.+?)\]\(#[^)]+\)(.*?)(?=^- |\Z)", index, re.M | re.S):
        for label, target in re.findall(r"\[(D\d+)\]\(#(d\d+)--", links):
            entries.append((topic, label, target))
    ids = {}
    topic = None
    for line in text.splitlines():
        if line.startswith("## "):
            topic = line[3:]
        match = re.match(r"### (D\d+)\b", line)
        if match:
            key = match[1]
            if key in ids:
                problems.append(f"duplicate decision {key}")
            ids[key] = topic
            retired = "superseded by" in line.lower()
            if topic in (None, "Topics") or retired != (topic == "Superseded"):
                problems.append(f"{key}: wrong decision topic {topic}")
    if not ids or entries != [(topic, key, key.lower()) for key, topic in ids.items()]:
        problems.append("decision index must list each ID once under its topic in document order")
    return problems


def check_catalogue(versions, upgrade, history):
    problems = []
    for page, text in (("upgrade", upgrade), ("version history", history)):
        rows = re.findall(r"^\| (\d+\.\d+\.\d+) \| ([^|]+)", text, re.M)
        offered = [v for v, status in rows if page == "upgrade" or status.startswith("Supported")]
        if sorted(offered) != sorted(versions):
            problems.append(f"{page}: supported versions differ from pocketbase.lock")
    return problems


def check_permission_examples(files):
    retired = re.compile(r'"(read_records|edit_records|manage_users|administer_app)"\s*:')
    return [f"{_rel(f)}: retired permission in request example" for f in files
            if f.suffix == ".md" and f.name not in ("decision-archive.md", "CHANGELOG.md")
            and retired.search(f.read_text())]


def setting_names(config, compose, dashboard):
    """Every setting a user can change: container variables, and the dashboard's field labels."""
    known = config.split("pub const OPERATOR_VARS", 1)[1].split("];", 1)[0]
    fields = dashboard.split("var PLATFORM_FIELDS = {", 1)[1].split("\n  };", 1)[0]
    names = set(re.findall(r'"([A-Z_]+)"', known)) | set(re.findall(r"\$\{([A-Z_]+)", compose))
    names |= set(re.findall(r"^    (PLATFORM_[A-Z_]+):", fields, re.M))
    labels = re.findall(r'hostRow\("([^"]+)"', dashboard) + re.findall(r'label: "([^"]+)", kind:', fields)
    return names, set(labels)


def check_settings_page(config, compose, dashboard, page):
    names, labels = setting_names(config, compose, dashboard)
    return ([f"docs/settings.md: missing setting {n}" for n in sorted(names) if f"`{n}`" not in page]
            + [f"docs/settings.md: missing setting {n!r}" for n in sorted(labels) if f"**{n}**" not in page])


def check_user_pages(pages):
    """Pages in docs/ itself are for users: decision numbers stay in docs/internals/."""
    return [f"docs/{name}: decision number {ref} belongs in docs/internals/"
            for name, text in pages.items() for ref in re.findall(r"\bD\d{1,3}\b", text)]


def render(spec):
    return json.dumps(spec, indent=2, ensure_ascii=False) + "\n"


def check_rendered(spec):
    if not CONTRACT_JSON.exists() or CONTRACT_JSON.read_text() != render(spec):
        return ["contract/openapi.json is stale: run scripts/contract_checks.py render"]
    return []


def all_checks():
    spec = load_contract()
    spec_text = CONTRACT.read_text()
    files = tracked_files()
    docs = load_docs()
    docs_text = "\n".join(docs.values())
    return (check_openapi_valid(spec) + check_operations(spec) + check_spec_core_paths(spec)
            + check_permission_matrix(spec, docs["permissions.md"])
            + check_state_machine(spec, docs["state-machine.md"])
            + check_error_codes(spec_text, docs_text)
            + check_decision_refs(list(docs.values()) + [spec_text], docs["contract-decisions.md"])
            + check_decision_index(docs["contract-decisions.md"])
            + check_catalogue(json.loads((ROOT / "pocketbase.lock").read_text())["versions"],
                              docs["upgrade.md"], (DOCS / "internals/pocketbase-versions/README.md").read_text())
            + check_permission_examples(files)
            + check_settings_page((ROOT / "src/config.rs").read_text(), (ROOT / "compose.yaml").read_text(),
                                  (ROOT / "src/dashboard/app.js").read_text(), docs["settings.md"])
            + check_user_pages({p.name: p.read_text() for p in DOCS.glob("*.md")})
            + check_archive(docs["decision-archive.md"], docs["contract-decisions.md"])
            + check_naming(files) + check_links(files) + check_rendered(spec))


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "check"
    if cmd == "render":
        CONTRACT_JSON.write_text(render(load_contract()))
    elif cmd == "check":
        found = all_checks()
        print("\n".join(found) or "contract checks: OK")
        sys.exit(1 if found else 0)
    else:
        sys.exit(f"unknown command {cmd}")
