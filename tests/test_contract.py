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
DOCS = cc.load_docs()


class RealFilesPass(unittest.TestCase):
    def test_openapi_is_valid_3_1(self):
        self.assertEqual(SPEC["openapi"], "3.1.0")
        self.assertEqual(cc.check_openapi_valid(SPEC), [])

    def test_operations_well_formed(self):
        self.assertEqual(cc.check_operations(SPEC), [])

    def test_operation_status_matches_served_phases(self):
        for method, path, op, _ in cc.operations(SPEC):
            # V1 operations, the optional D42 surface and the D51 hostname operations are served.
            served = op["x-phase"] <= 6 or path.startswith("/api/v1/sessions") or op["x-phase"] in (10, 11)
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
        self.assertTrue((root / "docs" / "internals" / "v1-spec.md").exists())
        self.assertFalse((root / "docs" / "v1-phases.md").exists())
        outer = root.parent / "docs"
        if outer.is_dir():  # only present in the local project layout
            self.assertFalse((outer / "v1-spec.md").exists(), "stale copy of the spec outside repo/")
            self.assertTrue((outer / "v1-phases.md").exists(), "the plan moved outside repo/ is missing")

    def test_secrets_are_write_only_in_contract(self):
        s = SPEC["components"]["schemas"]
        self.assertTrue(s["Superuser"]["properties"]["password"]["writeOnly"])
        self.assertNotIn("ExportRequest", s)
        self.assertNotIn("passphrase", s["ImportOptions"]["properties"])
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
        manifest = _json.loads((cc.ROOT / "examples/sample-app/manifest.json").read_text())
        # D84: the example targets the default runtime, the newest in the catalogue.
        newest = max(lock["versions"], key=lambda v: tuple(int(p) for p in v.split(".")))
        self.assertEqual(manifest["pocketbase"], newest)
        for version, digests in lock["versions"].items():
            # D148: the catalogue is the security floor 0.41.1 and the current line; every
            # entry is an exact release with both architecture digests, the default is newest.
            self.assertGreaterEqual(tuple(int(p) for p in version.split(".")), (0, 41, 1), version)
            self.assertNotIn("archives", lock)
            self.assertEqual(set(digests), {"amd64", "arm64"}, version)
            for digest in digests.values():
                self.assertRegex(digest, r"^[0-9a-f]{64}$")
        self.assertRegex(manifest["version"], r"^[A-Za-z0-9][A-Za-z0-9._+-]*$")
        # D139: the sample deploys in one click, so there is nothing to fill in first.
        self.assertNotIn("required_variables", manifest)
        self.assertTrue((cc.ROOT / "examples/curl-workflow.sh").is_file())
        self.assertTrue((cc.ROOT / "examples/package-release.sh").is_file())

    def test_deletion_requires_confirmation(self):
        op = SPEC["paths"]["/api/v1/apps/{id}"]["delete"]
        confirm = [p for p in op["parameters"] if p.get("name") == "confirm"]
        self.assertEqual(len(confirm), 1)
        self.assertTrue(confirm[0]["required"])
        # D64: only an app-set key issued the delete duty reaches it, never by a permission bit.
        self.assertEqual(op["x-scopes"], ["host", "app"])
        self.assertEqual(op["x-app-capability"], "delete_apps")
        self.assertNotIn("x-app-permission", op)

    def test_app_keys_never_manage_keys_hostnames_or_backup_policy(self):
        host_only = [("POST", "/api/v1/keys"), ("DELETE", "/api/v1/keys/{key_id}"),
                     ("GET", "/api/v1/keys"), ("GET", "/api/v1/backups"),
                     ("GET", "/api/v1/backup-schedules"), ("POST", "/api/v1/backup-schedules"),
                     ("PATCH", "/api/v1/backup-schedules/{schedule}"),
                     ("DELETE", "/api/v1/backup-schedules/{schedule}"),
                     ("POST", "/api/v1/backup-schedules/{schedule}/run"),
                     ("GET", "/api/v1/backup-schedules/preview"),
                     ("GET", "/api/v1/backup-deploy"), ("PATCH", "/api/v1/backup-deploy"),
                     ("POST", "/api/v1/apps/{id}/superusers"),
                     ("POST", "/api/v1/apps/{id}/pocketbase/identity/rotate"), ("PATCH", "/api/v1/host/settings")]
        ops = {(m, p): op for m, p, op, _ in cc.operations(SPEC)}
        for key in host_only:
            self.assertNotIn("app", ops[key]["x-scopes"], key)

    def test_external_hostnames_ride_deploy_and_the_base_stays_host_only(self):
        # D92: the three hostname operations accept app keys with Deploy on the app; the
        # host's own range is enforced in the handler, not by a new permission.
        ops = {(m, p): op for m, p, op, _ in cc.operations(SPEC)}
        for key in [("POST", "/api/v1/apps/{id}/hostnames"),
                    ("DELETE", "/api/v1/apps/{id}/hostnames/{hostname}"),
                    ("PUT", "/api/v1/apps/{id}/primary-hostname")]:
            self.assertEqual((ops[key]["x-scopes"], ops[key]["x-app-permission"]), (["host", "app"], "deploy"), key)
            self.assertNotIn("x-app-capability", ops[key], key)
        self.assertIn("D92", ops[("DELETE", "/api/v1/apps/{id}/hostnames/{hostname}")]["description"])

    def test_an_apps_own_backups_need_host_and_import_needs_the_create_duty(self):
        ops = {(m, p): op for m, p, op, _ in cc.operations(SPEC)}
        for key in [("GET", "/api/v1/apps/{id}/backups"), ("POST", "/api/v1/apps/{id}/backups"),
                    ("POST", "/api/v1/apps/{id}/backups/import"),
                    ("PATCH", "/api/v1/apps/{id}/backups/{backup}"),
                    ("GET", "/api/v1/apps/{id}/backups/{backup}/download"),
                    ("DELETE", "/api/v1/apps/{id}/backups/{backup}"),
                    ("POST", "/api/v1/apps/{id}/restores")]:
            self.assertEqual(ops[key]["x-scopes"], ["host"], key)
            self.assertNotIn("x-app-permission", ops[key])
        self.assertNotIn(("PATCH", "/api/v1/apps/{id}/backups"), ops)
        imp = ops[("POST", "/api/v1/imports")]
        self.assertEqual((imp["x-scopes"], imp["x-app-capability"]), (["host", "app"], "create_apps"))

    def test_app_management_and_lifecycle_routes_are_declared_for_app_keys(self):
        # D64: create is a capability, start/stop/restart ride the Deploy permission.
        ops = {(m, p): op for m, p, op, _ in cc.operations(SPEC)}
        self.assertEqual(ops[("POST", "/api/v1/apps")]["x-app-capability"], "create_apps")
        for action in ("restart", "start", "stop"):
            op = ops[("POST", f"/api/v1/apps/{{id}}/{action}")]
            self.assertEqual((op["x-scopes"], op["x-app-permission"]), (["host", "app"], "deploy"))
        schema = SPEC["components"]["schemas"]["KeyScope"]["properties"]["apps"]
        self.assertNotIn("maxItems", schema)


class ComposeNativeBootstrap(unittest.TestCase):
    """Both Compose files are a single platform service whose gateway binary
    initializes a missing/empty /data natively in its early bootstrap and
    drops to the runtime user before serving (see docs/internals/isolation.md)."""

    # D49 supervisor capabilities plus bootstrap-only FOWNER and SETPCAP.
    BOOTSTRAP_CAPS = {"CHOWN", "DAC_OVERRIDE", "KILL", "FOWNER", "SETPCAP", "SETGID", "SETUID"}

    @classmethod
    def setUpClass(cls):
        import yaml
        root = cc.ROOT
        cls.platform = yaml.safe_load((root / "compose.yaml").read_text())["services"]
        cls.docs = DOCS["install.md"] + DOCS["upgrade.md"]

    def _both(self):
        return (self.platform,)

    def test_one_compose_file_with_limits_restart_and_health_check(self):
        self.assertEqual([p.name for p in cc.ROOT.glob("*compose*.y*ml")], ["compose.yaml"])
        platform = self.platform["platform"]
        self.assertEqual(platform["restart"], "unless-stopped")
        self.assertEqual(platform["healthcheck"]["test"], ["CMD", "/usr/local/bin/gateway", "healthcheck"])
        for limit in ("pids_limit", "ulimits", "logging"):
            self.assertIn(limit, platform)
        # No default CPU or memory cap: the file must work on a 1-vCPU host.
        for unbounded in ("mem_limit", "memswap_limit", "cpus"):
            self.assertNotIn(unbounded, platform)
        self.assertNotIn("PLATFORM_CPUS", (cc.ROOT / "compose.yaml").read_text())
        self.assertNotIn("PLATFORM_MEM_LIMIT", (cc.ROOT / "compose.yaml").read_text())

    def test_exactly_one_service_no_initializer(self):
        for services in self._both():
            self.assertEqual(set(services), {"platform"})
        for text in ("compose.yaml",):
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
            # 10001:10001 and keeps only supervisor capabilities before serving.
            self.assertEqual(platform["user"], "0:0")
            self.assertEqual(platform["cap_drop"], ["ALL"])
            self.assertEqual(set(platform["cap_add"]), self.BOOTSTRAP_CAPS)
            self.assertTrue(platform["read_only"])
            # D68: the container's /dev/shm is a root-owned 0700 tmpfs, not the shared 1777 one.
            shm = [t for t in platform["tmpfs"] if t.startswith("/dev/shm:")]
            self.assertEqual(len(shm), 1)
            for opt in ("mode=0700", "noexec", "nosuid", "nodev"):
                self.assertIn(opt, shm[0])
            self.assertEqual(platform["tmpfs"], shm, "no other tmpfs, in particular none for /tmp")
            self.assertNotIn("privileged", platform)
            self.assertIn("no-new-privileges:true", platform["security_opt"])
            (port,) = platform["ports"]
            self.assertTrue(port.startswith("127.0.0.1:"), port)

    def test_readme_quickstart_is_the_bare_path(self):
        """The README snippet is the whole file a newcomer writes: image on
        `latest`, the port published on all interfaces, a MANAGEMENT_KEY to
        generate, and ./data. Plain HTTP is the gateway default (D128); the
        hardening flags and COOKIE_SECURE live in compose.yaml and
        docs/install.md."""
        import re
        import yaml
        readme = (cc.ROOT / "README.md").read_text()
        block = re.search(r"```yaml\n(.*?)```", readme, re.S).group(1)
        service = yaml.safe_load(block)["services"]["cargopants"]
        key = service["environment"]["MANAGEMENT_KEY"]
        self.assertIn("openssl rand -hex 32", key, "D139: how to generate the key")
        self.assertEqual(service["image"], "ghcr.io/dellarb/cargopants:latest")
        self.assertEqual(service["ports"], ["8080:8080"])
        self.assertEqual(service["volumes"], ["./data:/data"])
        for line in ("cap_drop", "cap_add", "security_opt", "user:", "COOKIE_SECURE"):
            self.assertNotIn(line, block)

    def test_hardened_compose_is_the_secure_install(self):
        # D128: compose.yaml sets the Secure cookie, and docs/install.md points at it
        # and at the HTTPS proxy.
        platform = self.platform["platform"]
        self.assertEqual(platform["environment"]["COOKIE_SECURE"], "true")
        # D132: an empty value in .env switches the trust off, so `-`, not `:-`. It is safe only
        # with the loopback port that test_early_bootstrap_privileges_are_exact_and_narrow pins.
        self.assertEqual(platform["environment"]["TRUSTED_PROXIES"], "${TRUSTED_PROXIES-gateway}")
        install = DOCS["install.md"]
        for needed in ("compose.yaml", "HTTPS", "reverse_proxy 127.0.0.1:8080", "BASE_DOMAIN="):
            self.assertIn(needed, install)

    def test_docs_cover_registry_and_userns_caveat(self):
        for required in ("PLATFORM_IMAGE", "docker compose pull", "docker compose up -d", "untested"):
            self.assertIn(required, self.docs)
        for gone in ("data-init", "compose.production"):
            self.assertNotIn(gone, self.docs)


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
        spec["paths"]["/api/v1/backup-schedules"]["post"]["x-scopes"] = ["host", "app"]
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

    def test_decision_index_matches_current_and_retired_records(self):
        doc = "## Topics\n- [Rules](#rules)\n  [D1](#d1--rule)\n## Rules\n### D1 — Rule\n"
        self.assertEqual(cc.check_decision_index(doc), [])
        for bad in (doc + "### D1 — Rule\n", doc.replace("[D1]", "[D2]"),
                    doc.replace("[Rules]", "[Other]"), doc.replace("## Rules", "## Superseded"),
                    doc.replace("[D1](#d1--rule)", "")):
            self.assertTrue(cc.check_decision_index(bad))

    def test_detects_stale_runtime_tables(self):
        table = "| 1.2.3 | Supported |"
        self.assertEqual(cc.check_catalogue(["1.2.3"], table, table + "\n| 1.2.2 | Withdrawn |"), [])
        self.assertEqual(len(cc.check_catalogue(["1.2.4"], table, table)), 2)

    def test_detects_an_undocumented_setting_and_a_decision_number(self):
        config = 'pub const OPERATOR_VARS: &[&str] = &[\n    "LISTEN",\n];'
        compose = "image: ${PLATFORM_IMAGE:-x}"
        js = ('hostRow("Base domain", x\n  var PLATFORM_FIELDS = {\n'
              '    PLATFORM_MODE: { label: "Mode", kind: "choice" },\n  };')
        page = "`LISTEN` `PLATFORM_IMAGE` `PLATFORM_MODE` **Base domain** **Mode**"
        self.assertEqual(cc.check_settings_page(config, compose, js, page), [])
        for name in page.split(" ", 3)[:3] + ["**Base domain**", "**Mode**"]:
            self.assertEqual(len(cc.check_settings_page(config, compose, js, page.replace(name, ""))), 1, name)
        self.assertTrue(cc.check_user_pages({"x.md": "see (D51)"}))
        self.assertEqual(cc.check_user_pages({"x.md": "see addresses"}), [])

    def test_detects_broken_fragments_and_retired_grants(self):
        with tempfile.TemporaryDirectory() as d:
            doc = Path(d) / "example.md"
            doc.write_text('## First run\n[read](#first-run)\n[bad](#missing)\n{"read_records":true}')
            self.assertEqual(len(cc.check_links([doc])), 1)
            self.assertTrue(cc.check_permission_examples([doc]))

    def test_detects_dangling_decision(self):
        self.assertTrue(cc.check_decision_refs(["see D999"], "### D1 — x"))

    def test_detects_an_archived_decision_without_a_current_record(self):
        self.assertTrue(cc.check_archive("### D2 — old", "### D1 — x"))
        self.assertEqual(cc.check_archive("### D1 — old", "### D1 — x"), [])

    def test_image_builds_from_a_fresh_clone(self):
        """Every COPY source is in Git, or a pattern that may match nothing."""
        tracked = [f.relative_to(cc.ROOT).as_posix() for f in cc.tracked_files()]
        for line in (cc.ROOT / "Dockerfile").read_text().replace("\\\n", " ").splitlines():
            if not line.startswith("COPY ") or "--from=" in line:
                continue
            for source in [w for w in line.split()[1:-1] if not w.startswith("--")]:
                source = source.removeprefix("./").rstrip("/")
                if "[" in source or "*" in source:
                    continue
                self.assertTrue(any(f == source or f.startswith(source + "/") for f in tracked), f"{source}: {line}")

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
