"""Regression tests: the contract and governing docs stay consistent.

Positive tests assert the real files pass every check; negative tests prove
each check actually catches the defect it exists for.
"""
import copy
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
import contract_checks as cc  # noqa: E402

SPEC = cc.load_contract()
DOCS = {p.name: p.read_text() for p in cc.DOCS.glob("*.md")}


class RealFilesPass(unittest.TestCase):
    def test_openapi_is_valid_3_1(self):
        self.assertEqual(SPEC["openapi"], "3.1.0")
        self.assertEqual(cc.check_openapi_valid(SPEC), [])

    def test_operations_well_formed(self):
        self.assertEqual(cc.check_operations(SPEC), [])

    def test_operation_status_matches_served_phases(self):
        for method, path, op, _ in cc.operations(SPEC):
            # V1 operations and the optional D42 surface are served.
            served = op["x-phase"] <= 6 or path.startswith("/api/v1/sessions") or op["x-phase"] == 10
            status = "implemented" if served else "planned"
            self.assertEqual(op["x-status"], status, (method, path))

    def test_spec_core_paths_present(self):
        self.assertEqual(cc.check_spec_core_paths(SPEC), [])

    def test_permission_matrix_matches_contract(self):
        self.assertEqual(cc.check_permission_matrix(SPEC, DOCS["permissions.md"]), [])

    def test_state_machine_matches_contract(self):
        self.assertEqual(cc.check_state_machine(SPEC, DOCS["state-machine.md"]), [])

    def test_error_codes_catalogued(self):
        self.assertEqual(cc.check_error_codes(cc.CONTRACT.read_text(), "\n".join(DOCS.values())), [])

    def test_decision_references_resolve(self):
        texts = list(DOCS.values()) + [cc.CONTRACT.read_text()]
        self.assertEqual(cc.check_decision_refs(texts, DOCS["contract-decisions.md"]), [])

    def test_naming_rule(self):
        self.assertEqual(cc.check_naming(cc.tracked_files()), [])

    def test_markdown_links(self):
        self.assertEqual(cc.check_links(cc.tracked_files()), [])

    def test_rendered_json_in_sync(self):
        self.assertEqual(cc.check_rendered(SPEC), [])

    def test_single_copy_of_governing_docs(self):
        root = cc.ROOT
        self.assertTrue((root / "docs" / "v1-spec.md").exists())
        self.assertFalse((root / "docs" / "v1-phases.md").exists())
        outer = root.parent / "docs"
        if outer.is_dir():  # only present in the local project layout
            self.assertFalse((outer / "v1-spec.md").exists(), "stale copy of the spec outside repo/")
            self.assertTrue((outer / "v1-phases.md").exists(), "the plan moved outside repo/ is missing")

    def test_secrets_are_write_only_in_contract(self):
        s = SPEC["components"]["schemas"]
        self.assertTrue(s["Superuser"]["properties"]["password"]["writeOnly"])
        self.assertTrue(s["ExportRequest"]["properties"]["passphrase"]["writeOnly"])
        self.assertTrue(s["SessionCreate"]["properties"]["key"]["writeOnly"])
        # No key or secret ever travels as a query parameter.
        for m, p, op, pp in cc.operations(SPEC):
            for param in op.get("parameters", []) + pp:
                if "$ref" in param:
                    param = cc._resolve(SPEC, param["$ref"])
                if param.get("in") in ("query", "path"):
                    self.assertNotRegex(param["name"].lower(), "^key$|token|password|passphrase|secret",
                                        f"{m} {p} puts {param['name']} in the URL")

    def test_example_release_matches_the_bundled_pocketbase(self):
        import json as _json
        lock = _json.loads((cc.ROOT / "pocketbase.lock").read_text())
        manifest = _json.loads((cc.ROOT / "examples/example-app/manifest.json").read_text())
        self.assertEqual(manifest["pocketbase"], lock["version"])
        self.assertRegex(manifest["version"], r"^[A-Za-z0-9][A-Za-z0-9._+-]*$")
        for required in manifest["required_variables"]:
            self.assertRegex(required, r"^[A-Z_][A-Z0-9_]*$")
        self.assertTrue((cc.ROOT / "examples/curl-workflow.sh").is_file())
        self.assertTrue((cc.ROOT / "examples/package-release.sh").is_file())

    def test_deletion_requires_confirmation(self):
        op = SPEC["paths"]["/api/v1/apps/{id}"]["delete"]
        confirm = [p for p in op["parameters"] if p.get("name") == "confirm"]
        self.assertEqual(len(confirm), 1)
        self.assertTrue(confirm[0]["required"])
        self.assertEqual(op["x-scopes"], ["host"])

    def test_app_keys_never_manage_keys_delete_restart_or_export(self):
        host_only = [("POST", "/api/v1/keys"), ("DELETE", "/api/v1/keys/{key_id}"),
                     ("GET", "/api/v1/keys"), ("DELETE", "/api/v1/apps/{id}"),
                     ("POST", "/api/v1/apps/{id}/restart"), ("POST", "/api/v1/apps/{id}/export"),
                     ("POST", "/api/v1/apps"), ("PATCH", "/api/v1/host/settings")]
        ops = {(m, p): op for m, p, op, _ in cc.operations(SPEC)}
        for key in host_only:
            self.assertNotIn("app", ops[key]["x-scopes"], key)


class ComposeNativeBootstrap(unittest.TestCase):
    """Both Compose files are a single platform service whose gateway binary
    initializes a missing/empty /data natively in its early bootstrap and
    drops to the runtime user before serving (see docs/production.md)."""

    # The bootstrap's complete capability set: chown/chmod/list a
    # verified-empty /data, drop the bounding set, setgid/setuid. Nothing
    # else may be added; all of it is dropped before serving.
    BOOTSTRAP_CAPS = {"CHOWN", "DAC_READ_SEARCH", "FOWNER", "SETPCAP", "SETGID", "SETUID"}

    @classmethod
    def setUpClass(cls):
        import yaml
        root = cc.ROOT
        cls.local = yaml.safe_load((root / "compose.yaml").read_text())
        cls.prod = yaml.safe_load((root / "compose.production.yaml").read_text())
        cls.docs = (root / "docs" / "production.md").read_text()

    def _both(self):
        return (self.local["services"], self.prod["services"])

    def test_exactly_one_service_no_initializer(self):
        for services in self._both():
            self.assertEqual(set(services), {"platform"})
        for text in ("compose.yaml", "compose.production.yaml"):
            body = (cc.ROOT / text).read_text()
            self.assertNotIn("data-init", body, text)
            self.assertNotIn("depends_on", body, text)

    def test_no_custom_entrypoint_or_shell(self):
        # The image ENTRYPOINT (the gateway binary, which bootstraps) is
        # used as-is: no Compose entrypoint override, no shell snippet.
        for services in self._both():
            self.assertNotIn("entrypoint", services["platform"])

    def test_bind_mount_and_image(self):
        for services in self._both():
            platform = services["platform"]
            self.assertIn("PLATFORM_IMAGE", platform["image"])
            (bind,) = platform["volumes"]
            self.assertEqual(bind["target"], "/data")
            self.assertEqual(bind["source"], "${PLATFORM_DATA_PATH:-./data}")
            self.assertIs(bind["bind"]["create_host_path"], True)

    def test_early_bootstrap_privileges_are_exact_and_narrow(self):
        for services in self._both():
            platform = services["platform"]
            # Root only so the binary's bootstrap can run; it drops to
            # 10001:10001 and clears all capabilities before serving.
            self.assertEqual(platform["user"], "0:0")
            self.assertEqual(platform["cap_drop"], ["ALL"])
            self.assertEqual(set(platform["cap_add"]), self.BOOTSTRAP_CAPS)
            self.assertTrue(platform["read_only"])
            self.assertNotIn("privileged", platform)
            self.assertIn("no-new-privileges:true", platform["security_opt"])
            (port,) = platform["ports"]
            self.assertTrue(port.startswith("127.0.0.1:"), port)

    def test_docs_cover_registry_and_userns_caveat(self):
        for required in ("early bootstrap", "PLATFORM_IMAGE", "Registry-image installs",
                         "docker compose -f compose.production.yaml up -d",
                         "image and\nthe Compose file must move together", "untested"):
            self.assertIn(required, self.docs)
        self.assertNotIn("data-init", self.docs)


class ChecksCatchDefects(unittest.TestCase):
    def mutated(self):
        return copy.deepcopy(SPEC)

    def test_detects_missing_scope(self):
        spec = self.mutated()
        del spec["paths"]["/api/v1/apps"]["get"]["x-scopes"]
        self.assertTrue(cc.check_operations(spec))

    def test_detects_non_standard_error_body(self):
        spec = self.mutated()
        spec["paths"]["/api/v1/apps"]["get"]["responses"]["401"] = {
            "description": "x", "content": {"application/json": {"schema": {"type": "object"}}}}
        self.assertTrue(cc.check_operations(spec))

    def test_detects_missing_csrf_on_write(self):
        spec = self.mutated()
        del spec["paths"]["/api/v1/apps/{id}/active"]["put"]["parameters"]
        self.assertTrue(cc.check_operations(spec))

    def test_detects_matrix_scope_drift(self):
        spec = self.mutated()
        spec["paths"]["/api/v1/apps/{id}"]["delete"]["x-scopes"] = ["host", "app"]
        self.assertTrue(cc.check_permission_matrix(spec, DOCS["permissions.md"]))

    def test_detects_undocumented_endpoint(self):
        spec = self.mutated()
        spec["paths"]["/api/v1/extra"] = {"get": copy.deepcopy(spec["paths"]["/api/v1/apps"]["get"])}
        spec["paths"]["/api/v1/extra"]["get"]["operationId"] = "extra"
        self.assertTrue(cc.check_permission_matrix(spec, DOCS["permissions.md"]))

    def test_detects_missing_core_path(self):
        spec = self.mutated()
        del spec["paths"]["/api/v1/apps/{id}/restart"]
        self.assertTrue(cc.check_spec_core_paths(spec))

    def test_detects_state_enum_drift(self):
        spec = self.mutated()
        spec["components"]["schemas"]["Lifecycle"]["enum"].append("zombie")
        self.assertTrue(cc.check_state_machine(spec, DOCS["state-machine.md"]))

    def test_detects_uncatalogued_error_code(self):
        self.assertTrue(cc.check_error_codes("", "returns `409 brand_new_code`"))

    def test_detects_dangling_decision(self):
        self.assertTrue(cc.check_decision_refs(["see D999"], "### D1 — x"))

    def test_detects_hard_coded_product_name(self):
        with tempfile.TemporaryDirectory() as d:
            probe = Path(d) / "probe.md"
            probe.write_text("Welcome to " + "Es" + "ky\n")
            self.assertTrue(cc.check_naming([probe]))

    def test_detects_invalid_openapi(self):
        spec = self.mutated()
        spec["paths"]["/api/v1/apps"]["get"]["responses"] = "nope"
        self.assertTrue(cc.check_openapi_valid(spec))


if __name__ == "__main__":
    unittest.main()
