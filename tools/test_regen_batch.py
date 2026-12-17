"""Exercise the regeneration scripts with real codegen and isolated outputs."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


REPO = Path(__file__).resolve().parents[1]
SCRIPTS = ("all", "c", "csharp", "go", "java", "markdown", "openapi", "php", "python", "rust", "typescript")


class RegenBatchTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cargo = shutil.which("cargo")
        version = subprocess.check_output(["rustc", "-vV"], text=True)
        host = next(line.split()[1] for line in version.splitlines() if line.startswith("host:"))
        cls.runner_var = f"CARGO_TARGET_{host.upper().replace('-', '_')}_RUNNER"

    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="openxcvr-regen-batch-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.log = self.root / "commands.log"
        (self.root / "tools").mkdir()
        for name in SCRIPTS:
            shutil.copy2(REPO / f"tools/regen-{name}.sh", self.root / f"tools/regen-{name}.sh")

        # Use Cargo's real run/runner chain from the temporary working directory.
        # Only formatting and npm are stubbed, since the fixture has no crate
        # sources or npm package. The equality gate separately runs those tools.
        tools = self.root / "bin"
        self.executable(
            tools / "cargo",
            'case "$1" in\n'
            '  run) shift; exec "$REGEN_CARGO" run --manifest-path "$REGEN_MANIFEST" "$@" ;;\n'
            '  fmt) printf "fmt %s\\n" "$*" >> "$REGEN_LOG" ;;\n'
            '  *) exit 2 ;;\n'
            'esac\n',
        )
        self.executable(
            tools / "runner",
            'printf "codegen %s\\n" "$*" >> "$REGEN_LOG"\nexec "$@"\n',
        )
        for name in ("rustfmt", "gofmt", "npm"):
            # The Go emitter itself sends snippets to gofmt on stdin. Only
            # record the script's separate postprocessing call with arguments.
            body = 'if [[ $# -eq 0 ]]; then exec cat; fi\n' if name == "gofmt" else ""
            self.executable(tools / name, body + f'printf "{name} %s\\n" "$*" >> "$REGEN_LOG"\n')
        self.executable(
            self.root / "bindings/typescript/node_modules/.bin/openapi-typescript", "exit 0\n"
        )
        self.env = {
            **os.environ,
            "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
            "REGEN_CARGO": self.cargo,
            "REGEN_MANIFEST": str(REPO / "Cargo.toml"),
            "REGEN_LOG": str(self.log),
            self.runner_var: str(tools / "runner"),
        }
        self.env.pop("OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY", None)
        self.env.pop("OPENXCVR_TS_INSTALL_DEPS", None)
        self.schemas()

    @staticmethod
    def executable(path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/usr/bin/env bash\nset -euo pipefail\n" + body, encoding="utf-8")
        path.chmod(0o755)

    def schemas(self):
        for spec, id_, address, offset, field in (
            ("cmis", "CmisLowerMemory", "lower", 1, "cmis_revision"),
            ("sff-8636", "Sff8636Sample", "01h", 128, "value"),
            ("sff-8472", "Sff8472Sample", "01h", 128, "value"),
            ("cmis-lt-1.0", "LinkTrainingSample", "01h", 128, "value"),
        ):
            root = self.root / "schemas" / spec
            root.mkdir(parents=True)
            (root / "_index.yaml").write_text(
                "kind: memory_map\nincludes: [page.yaml, enum.yaml]\n", encoding="utf-8"
            )
            (root / "page.yaml").write_text(
                f"schema: openxcvr.page.v2\nkind: page\nid: {id_}\ntitle: Sample\n"
                f"page_address: '{address}'\nsize_bytes: 128\nfields:\n"
                f"  - {{ name: {field}, offset: {offset}, type: u8 }}\n",
                encoding="utf-8",
            )
            (root / "enum.yaml").write_text(
                f"schema: openxcvr.enum.v2\nkind: enum\nid: {id_}State\ntitle: State\n"
                "entries:\n  - { value: 1, name: ready, description: Ready }\n",
                encoding="utf-8",
            )
        unified = self.root / "schemas/unified"
        unified.mkdir()
        (unified / "vocabulary.yaml").write_text(
            "schema: openxcvr.unified_vocabulary.v1\nkind: unified_vocabulary\n"
            "id: unified\ntitle: Test\nunits: []\noperations: []\nenumerations: []\n"
            "areas:\n  - { name: identity, code: 1, call: identity, description: Identity. }\n",
            encoding="utf-8",
        )

    def run_script_raw(self, name, *args, env_overrides=None):
        self.log.unlink(missing_ok=True)
        env = dict(self.env)
        if env_overrides:
            env.update(env_overrides)
        result = subprocess.run(
            [str(self.root / f"tools/regen-{name}.sh"), *args],
            # Calling from outside the checkout must still target the fixture.
            cwd=self.root.parent,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        events = self.log.read_text(encoding="utf-8").splitlines() if self.log.exists() else []
        return result, events

    def run_script(self, name, *specs):
        result, events = self.run_script_raw(name, *specs)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return events

    def assert_one_codegen(self, events, flags):
        calls = [line for line in events if line.startswith("codegen ")]
        self.assertEqual(len(calls), 1, events)
        self.assertEqual(events[0], calls[0])
        self.assertTrue(calls[0].endswith(f"/openxcvr-codegen generate {flags}"), calls)

    def test_default_runs_one_generator_then_formatters_and_openapi_types(self):
        events = self.run_script("all")
        self.assert_one_codegen(events, "--all")
        for crate in ("cmis", "sff8636", "sff8472"):
            self.assertIn(f"fmt fmt -p openxcvr-{crate}", events)
        self.assertIn("rustfmt --edition 2021 bindings/c/unified-ffi/src/generated.rs", events)
        self.assertIn("gofmt -w bindings/go/generated", events)
        self.assertEqual(events.count("npm run gen:types"), 1)
        self.assertTrue((self.root / "docs/reference/cmis-lt-1.0/index.md").is_file())
        self.assertTrue((self.root / "docs/reference/unified/support-matrix.md").is_file())

    def test_selected_runs_one_generator_and_postprocesses_only_selected_surfaces(self):
        events = self.run_script("all", "cmis-lt-1.0", "sff-8472")
        self.assert_one_codegen(events, "--spec-set cmis-lt-1.0,sff-8472")
        self.assertEqual(events[1:], [
            "fmt fmt -p openxcvr-sff8472",
            "gofmt -w bindings/go/generated",
            "npm run gen:types",
        ])
        self.assertFalse((self.root / "docs/reference/cmis/index.md").exists())
        self.assertFalse((self.root / "docs/reference/unified/support-matrix.md").exists())

    def test_unified_only_runs_one_generator_and_formats_only_unified_rust(self):
        events = self.run_script("all", "unified")
        self.assert_one_codegen(events, "--spec-set unified")
        self.assertEqual(events[1:], [
            "rustfmt --edition 2021 crates/openxcvr/src/generated/unified/mod.rs",
            "rustfmt --edition 2021 bindings/c/unified-ffi/src/generated.rs",
        ])
        self.assertTrue((self.root / "docs/reference/unified/support-matrix.md").is_file())
        self.assertFalse((self.root / "bindings/c/generated").exists())

    def test_standalone_wrappers_run_one_codegen_and_keep_family_and_unified_destinations(self):
        for lang, family, unified in (
            ("c", "bindings/c/generated/pages/sff8472_sample.h", "bindings/c/unified-ffi/src/generated.rs"),
            ("go", "bindings/go/generated/sff8472_sample.go", "bindings/go/unified"),
            ("php", "bindings/php/src/Generated/Sff8472Sample.php", "bindings/php/src/Unified/Generated"),
            ("python", "bindings/python/openxcvr/_generated/sff8472_sample.py", "bindings/python/openxcvr/_generated/unified_types.py"),
            ("rust", "crates/openxcvr-sff8472/src/generated/mod.rs", "crates/openxcvr/src/generated/unified/tables.rs"),
        ):
            with self.subTest(lang=lang):
                events = self.run_script(lang, "sff-8472", "unified")
                self.assert_one_codegen(events, f"--spec-set sff-8472,unified --lang {lang}")
                self.assertTrue((self.root / family).is_file())
                self.assertTrue((self.root / unified).exists())
                self.assertFalse(any(line.startswith("npm ") for line in events))

    def test_no_arg_language_wrappers_delegate_to_generate_all_lang(self):
        for lang, expected_path in (
            ("c", "bindings/c/generated/pages/cmis_lower_memory.h"),
            ("csharp", "bindings/csharp/generated/CmisLowerMemory.cs"),
            ("go", "bindings/go/generated/cmis_lower_memory.go"),
            ("java", "bindings/java/src/main/java/com/openxcvr/generated/CmisLowerMemory.java"),
            ("openapi", "bindings/openapi/generated/pages/cmis_lower_memory.schema.json"),
            ("php", "bindings/php/src/Generated/CmisLowerMemory.php"),
            ("python", "bindings/python/openxcvr/_generated/unified_types.py"),
            ("rust", "crates/openxcvr/src/generated/unified/mod.rs"),
            ("typescript", "bindings/typescript/generated/cmis_lower_memory.ts"),
        ):
            with self.subTest(lang=lang):
                events = self.run_script(lang)
                self.assert_one_codegen(events, f"--all --lang {lang}")
                self.assertTrue((self.root / expected_path).is_file())
        events = self.run_script("markdown")
        calls = [line for line in events if line.startswith("codegen ")]
        self.assertEqual(len(calls), 1, events)
        self.assertIn("--all --lang markdown", calls[0])
        self.assertTrue((self.root / "docs/reference/cmis-lt-1.0/index.md").is_file())
        self.assertTrue((self.root / "docs/reference/unified/support-matrix.md").is_file())

    def test_regen_typescript_fails_closed_without_implicit_npm_install(self):
        ts_bin = self.root / "bindings/typescript/node_modules/.bin/openapi-typescript"
        ts_bin.unlink()
        for label, args, extra_env in (
            ("openapi-only", (), {"OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY": "1"}),
            ("full", ("sff-8472",), {}),
        ):
            with self.subTest(mode=label):
                result, events = self.run_script_raw("typescript", *args, env_overrides=extra_env)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("Implicit npm install is disabled", result.stderr)
                self.assertIn("--install-deps", result.stderr)
                self.assertFalse(any(line.startswith("npm ") for line in events), events)

    def test_regen_typescript_skips_install_when_openapi_typescript_present(self):
        result, events = self.run_script_raw(
            "typescript",
            "--install-deps",
            env_overrides={"OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY": "1"},
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(events, ["npm run gen:types"])

    def test_regen_typescript_explicit_install_respects_lockfile_presence(self):
        ts_dir = self.root / "bindings/typescript"
        ts_bin = ts_dir / "node_modules/.bin/openapi-typescript"
        ts_bin.unlink()

        result, events = self.run_script_raw(
            "typescript",
            "--install-deps",
            env_overrides={"OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY": "1"},
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(
            events,
            ["npm install --no-audit --no-fund --no-package-lock", "npm run gen:types"],
        )

        (ts_dir / "package-lock.json").write_text("{}\n", encoding="utf-8")
        result, events = self.run_script_raw(
            "typescript",
            env_overrides={
                "OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY": "1",
                "OPENXCVR_TS_INSTALL_DEPS": "1",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(
            events,
            ["npm ci --no-audit --no-fund", "npm run gen:types"],
        )


if __name__ == "__main__":
    unittest.main()
