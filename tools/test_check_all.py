"""Exercise the developer runner without building the workspace or installing SDKs."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


RUNNER = Path(__file__).with_name("check-all.sh")


class CheckAllTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="check all ")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name) / "checkout"
        self.tools = self.root / "tools"
        self.tools.mkdir(parents=True)
        self.script = self.tools / RUNNER.name
        shutil.copy2(RUNNER, self.script)
        self.bin = Path(scratch.name) / "bin"
        self.bin.mkdir()
        for name in ("bash", "cat", "dirname", "git", "mkdir", "mktemp", "rm", "tar", "uname"):
            (self.bin / name).symlink_to(shutil.which(name))
        self.log = Path(scratch.name) / "commands.log"
        self.env = dict(os.environ, PATH=str(self.bin), STUB_LOG=str(self.log))
        self.env.pop("OPENXCVR_LIB_INPUTS", None)

    def stub(self, name, body='printf "%s\\n" "$*" >> "$STUB_LOG"\n'):
        path = self.bin / name
        if path.is_symlink():
            path.unlink()
        path.write_text("#!/bin/bash\nset -eu\n" + body, encoding="utf-8")
        path.chmod(0o755)

    def invoke(self, *args):
        return subprocess.run(
            [str(self.script), *args], cwd=self.root.parent, env=self.env,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )

    def test_help_and_list_do_not_require_sdks(self):
        help_result = self.invoke("--help")
        self.assertEqual(help_result.returncode, 0, help_result.stdout)
        self.assertIn("Usage: tools/check-all.sh --local", help_result.stdout)
        listed = self.invoke("--list")
        self.assertEqual(listed.returncode, 0, listed.stdout)
        self.assertEqual(listed.stdout.splitlines(), [
            "rust", "c", "schemas", "docs", "python", "go", "typescript", "java", "csharp", "php", "regen",
        ])

    def test_only_selected_suites_run(self):
        self.stub("cargo")
        self.stub("python3", 'printf "%s\\n" "$*" >> "$STUB_LOG"\n')
        result = self.invoke("--local", "--only", "rust", "--only", "schemas")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("Result: 2 passed, 0 failed, 0 not run.", result.stdout)
        self.assertNotIn("=== docs ===", result.stdout)
        self.assertEqual(self.log.read_text().splitlines(), [
            "fmt --check", "test --workspace", "clippy --workspace --all-targets -- -D warnings",
            "run -q -p openxcvr-codegen -- validate --schemas schemas", "tools/test_validate_schemas.py",
        ])

    def test_optional_runners_are_not_parity_passes(self):
        # Even with interpreters installed, absent suite runners must not
        # fall back to a source check or legacy smoke test.
        for tool in ("java", "javac", "php"):
            self.stub(tool, "exit 19\n")
        result = self.invoke("--local", "--only", "java", "--only", "php", "--only", "csharp")
        self.assertEqual(result.returncode, 0, result.stdout)
        for diagnostic in (
            "java: NOT RUN (missing gradle mvn; CI job parity / java)",
            "php: NOT RUN (missing composer (needed to install PHPUnit); CI job parity / php)",
            "csharp: NOT RUN (missing dotnet; CI job parity / csharp)",
        ):
            self.assertIn(diagnostic, result.stdout)
        self.assertIn("Result: 0 passed, 0 failed, 3 not run.", result.stdout)
        self.assertFalse(self.log.exists())

    def test_failure_stops_suite_but_other_suites_still_report(self):
        self.stub("cargo", 'printf "%s\\n" "$*" >> "$STUB_LOG"\nexit 37\n')
        result = self.invoke("--local", "--only", "rust", "--only", "csharp")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("rust: FAIL (exit 37)", result.stdout)
        self.assertIn("csharp: NOT RUN", result.stdout)
        self.assertIn("Result: 0 passed, 1 failed, 1 not run.", result.stdout)
        self.assertEqual(self.log.read_text().splitlines(), ["fmt --check"])

    def test_missing_required_tool_and_input_fail(self):
        result = self.invoke("--local", "--only", "rust")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("required tool not found: cargo", result.stdout)
        self.stub("python3")
        result = self.invoke("--local", "--only", "docs")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("required documentation manifest is not readable", result.stdout)
        self.assertFalse(self.log.exists())

    def test_docs_uses_default_then_explicit_input(self):
        self.stub("python3", 'printf "%s\\n" "$*" >> "$STUB_LOG"\n')
        docs = self.root / "docs"
        docs.mkdir()
        (docs / "fixture-manifest.toml").touch()
        result = self.invoke("--local", "--only", "docs")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("--manifest docs/fixture-manifest.toml --workspace", self.log.read_text())
        inputs = self.root.parent / "inputs with spaces"
        (inputs / "docs").mkdir(parents=True)
        (inputs / "docs" / "fixture-manifest.toml").touch()
        self.env["OPENXCVR_LIB_INPUTS"] = str(inputs)
        result = self.invoke("--local", "--only", "docs")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn(f"--manifest {inputs}/docs/fixture-manifest.toml --project", self.log.read_text())
        # Ambiguous manifests (including dot-prefixed, matching pathlib.Path.glob) must fail closed.
        (inputs / "docs" / ".hidden-manifest.toml").touch()
        ambiguous_hidden = self.invoke("--local", "--only", "docs")
        self.assertNotEqual(ambiguous_hidden.returncode, 0, ambiguous_hidden.stdout)
        self.assertIn("required documentation manifest is not readable", ambiguous_hidden.stdout)
        (inputs / "docs" / ".hidden-manifest.toml").unlink()
        (inputs / "docs" / "second-manifest.toml").touch()
        ambiguous = self.invoke("--local", "--only", "docs")
        self.assertNotEqual(ambiguous.returncode, 0, ambiguous.stdout)
        self.assertIn("required documentation manifest is not readable", ambiguous.stdout)

    def test_c_uses_and_removes_a_temporary_build_directory(self):
        self.stub("cargo")
        self.stub("uname", 'printf "Linux\\n"\n')
        self.stub("cmake", 'printf "%s\\n" "$*" >> "$STUB_LOG"\n'
                  'if [[ $1 == -S ]]; then mkdir "$4"; fi\n')
        self.stub("ctest")
        self.env.pop("CARGO_BUILD_JOBS", None)
        result = self.invoke("--local", "--only", "c")
        self.assertEqual(result.returncode, 0, result.stdout)
        lines = self.log.read_text().splitlines()
        build = Path(lines[0].split(" -B ")[1].split(" -DCMAKE_BUILD_TYPE")[0])
        self.assertNotIn(self.root, build.parents)
        self.assertFalse(build.exists())
        self.assertIn("-DOPENXCVR_C_RICH=ON", lines[0])
        self.assertIn("--parallel 6", lines[1])
        self.assertIn(f"--test-dir {build} --output-on-failure", lines[-1])

    def test_c_non_linux_skips_rich_and_respects_cargo_build_jobs(self):
        self.stub("uname", 'printf "Darwin\\n"\n')
        self.stub("cmake", 'printf "%s\\n" "$*" >> "$STUB_LOG"\n'
                  'if [[ $1 == -S ]]; then mkdir "$4"; fi\n')
        self.stub("ctest")
        self.env["CARGO_BUILD_JOBS"] = "11"
        result = self.invoke("--local", "--only", "c")
        self.assertEqual(result.returncode, 0, result.stdout)
        lines = self.log.read_text().splitlines()
        self.assertNotIn("-DOPENXCVR_C_RICH=ON", lines[0])
        self.assertIn("--parallel 11", lines[1])

    def test_unified_lib_name_resolves_per_os(self):
        for os_name, expected in (
            ("Linux", "libopenxcvr_unified.so"),
            ("Darwin", "libopenxcvr_unified.dylib"),
            ("MINGW64_NT-10.0", "openxcvr_unified.dll"),
        ):
            with self.subTest(os_name=os_name):
                self.stub("uname", f'printf "{os_name}\\n"\n')
                result = self.invoke("--unified-lib-name")
                self.assertEqual(result.returncode, 0, result.stdout)
                self.assertEqual(result.stdout.strip(), expected)

    def test_regen_runs_on_dirty_snapshot_and_leaves_checkout_untouched(self):
        subprocess.run(["git", "init", "-q", str(self.root)], check=True)
        artifact = self.root / "generated.txt"
        artifact.write_text("tracked\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(self.root), "add", "generated.txt"], check=True)
        artifact.write_text("dirty\n", encoding="utf-8")
        for tool in ("cargo", "python3", "rustfmt", "node", "npm"):
            self.stub(tool)
        equality = self.tools / "check-regen-equality.sh"
        equality.write_text(
            '#!/bin/bash\nset -eu\n[[ $* == --allow-dirty ]]\n'
            '[[ $(<generated.txt) == dirty ]]\n'
            'printf "%s\\n" "$PWD" >> "$STUB_LOG"\n'
            'printf "changed\\n" > generated.txt\nexit 29\n', encoding="utf-8",
        )
        equality.chmod(0o755)
        result = self.invoke("--local", "--only", "regen")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("regen: FAIL (exit 29)", result.stdout)
        self.assertEqual(artifact.read_text(), "dirty\n")
        staged = Path(self.log.read_text().strip())
        self.assertNotEqual(staged, self.root)
        self.assertFalse(staged.exists())

    def test_invalid_suite_and_missing_argument(self):
        for extra in (("--only", "unknown"), ("--only", "rust c"), ("--only",)):
            with self.subTest(extra=extra):
                result = self.invoke("--local", *extra)
                self.assertEqual(result.returncode, 2, result.stdout)
                self.assertNotIn("===", result.stdout)


if __name__ == "__main__":
    unittest.main()
