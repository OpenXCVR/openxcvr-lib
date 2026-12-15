"""Public generator tests; optionally exercise the coordinator inputs via --dir's default."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[1]
GENERATOR = ROOT / "tools" / "gen-parity-header.py"
DEFAULT_INPUTS = ROOT.parent / "openxcvr" / "lib" / "tests" / "fixtures" / "parity"
SOURCE = "f" * 40
METADATA = ("_shape.yaml", "differences.yaml", "donor_inventory.yaml")
# One self-contained executable case per adapter, spanning all nine kinds. These
# are codegen inputs, not a replacement for the coordinator's coverage ledger.
EXAMPLES = {
    "module_state": ("cmis_module_walk_to_ready", {"revision_byte": 83, "byte3": 6},
                     {"type": "decode", "module_state": "ModuleReady"}, {"probe_ret": 0}, {}),
    "readiness": ("cmis_module_walk_to_ready", {"revision_byte": 83},
                  {"type": "outcome", "outcome": "Manageable", "writes": []}, {"ret": "-EIO"},
                  {"differences": ["test-difference"], "supplied_results": [
                      {"seq": 1, "at_ms": 0, "result": "ok", "byte3": 8, "state": "ModulePwrDn"}]}),
    "classifier": ("xcvr_page_class_of", {"address": 80, "bank": 0, "page": 0, "offset": 3, "length": 1},
                   {"type": "classification", "constituent_effects": ["None"], "aggregate": "None",
                    "change_source": "Dynamic"}, {"coarse_class": "volatile"},
                   {"physical_footprint": [{"offset": 3, "bits": [
                       {"bit": bit, "effect": "None"} for bit in range(8)]}]}),
    "thermal": ("cmis_thermal_decide", {"high_alarm_flag": {"supplied": True, "value": True},
                                         "latched": False},
                {"type": "verdict", "verdict": "Alarm", "decided_by": "Flag", "kmod_action": "protect",
                 "pre_alarm": False, "library_writes": []}, {"action": "protect"}, {}),
    "selector": ("xcvr_cache_decisions", {"target": {"address": 80, "bank": 0, "page": 17}},
                 {"type": "plan", "selector_writes": [], "readbacks": [
                     {"purpose": "verification", "offset": 126, "length": 2}]}, {"same_page": True},
                 {"generation": {"module": 7, "epoch": 9}, "prior_state": {"known": False}}),
    "dynamic_data": ("cmis_snapshot_latches", {"start_epoch": 8, "end_epoch": 9},
                     {"type": "refusal", "refusal": "crossed_boundary"}, {"ret": "-EIO", "published": False},
                     {"generation": {"module": 7, "epoch": 9}}),
    "lifecycle": ("xcvr_probe_lifecycle", {"sample": {"status": "valid", "present": True}},
                  {"type": "transition", "state": "present", "actions": []}, {"ret": 0, "present": True},
                  {"prior_state": {"state": "present"}, "generation": {"module": 7, "epoch": 9},
                   "time_anchors": {"now_ms": 100}}),
    "scheduling": ("xcvr_sched_decisions", {"event": "end", "live_token": 7},
                   {"type": "refusal", "refusal": "token_mismatch"}, {"ret": "-EINVAL", "token_mismatch": True},
                   {"generation": {"token": 8}, "prior_state": {"exclusive": {"token": 8, "holder": "op-a"}}}),
    "operations": ("xcvr_operation_plans", {"operation": "power", "current_byte": 160},
                   {"type": "plan", "preserved_mask": 167}, {"written": 176, "ret": 0},
                   {"generation": {"module": 7}, "planned_effects": []}),
}
THERMAL_RUNTIME = ("cmis_thermal_runtime", {"high_alarm_flag": {"supplied": False}, "latched": False,
                                           "temperature": -10, "threshold_bytes": [85, 0, 251, 0, 75, 0, 0, 0]},
                   {"type": "verdict", "verdict": "Normal", "library_writes": []},
                   {"thresholds_present": True, "high_alarm_c": 85}, {})


def example(case_id, example):
    adapter, inputs, expected, donor_result, facets = example
    return dict(id=case_id, family="cmis", revision="5.3", category="test", routine="test",
                kmod_function=adapter, inputs=inputs, expected=expected,
                donor={"disposition": "executable", "result": donor_result}, **facets)


class GeneratorTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=ROOT, prefix=".parity-test-")
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.fixtures = self.work / "fixtures"
        self.fixtures.mkdir()
        self.header = self.work / "lib_parity_fixtures.h"
        self.manifest = self.header.with_suffix(".manifest.json")
        for kind, record in EXAMPLES.items():
            cases = [example(kind + ".example", record)]
            if kind == "thermal":
                cases += [example("thermal.runtime", THERMAL_RUNTIME)]
                for disposition in ("source_only", "none"):
                    cases.append(dict(id=f"thermal.{disposition}", kmod_function="none",
                                      donor={"disposition": disposition, "reason": f"test {disposition}"}))
            self.write_yaml(kind, dict(schema="openxcvr.parity.fixtures.v1", kind=kind, synthetic=True, cases=cases))
        self.write_yaml("_shape", {"schema": "openxcvr.parity.shape.v1"})
        self.write_yaml("donor_inventory", [])
        self.write_yaml("differences", {"differences": [{"id": "test-difference", "cases": ["readiness.example"]}]})

    def write_yaml(self, stem, value):
        (self.fixtures / (stem + ".yaml")).write_text(yaml.safe_dump(value), encoding="utf-8")

    def mutate_case(self, kind, mutation):
        value = yaml.safe_load((self.fixtures / (kind + ".yaml")).read_bytes())
        mutation(value["cases"][0])
        self.write_yaml(kind, value)

    def run_cli(self, *extra, directory=None, success=True):
        result = subprocess.run([sys.executable, str(GENERATOR), "--dir", str(directory or self.fixtures),
                                 *map(str, extra)], cwd=self.work, capture_output=True, text=True)
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertNotIn("Traceback", result.stderr)
        return result

    def generate(self, directory=None, *, success=True):
        return self.run_cli("--out", self.header, "--manifest-out", self.manifest, "--source-commit", SOURCE,
                            directory=directory, success=success)

    def verify(self, *extra, success=True):
        return self.run_cli("--verify-vendored", self.header, "--source-commit", SOURCE, *extra, success=success)

    def check_accounting(self, directory):
        manifest = json.loads(self.manifest.read_bytes())
        self.assertEqual(manifest["source_commit"], SOURCE)
        self.assertEqual(manifest["sha256"], {
            name: hashlib.sha256((directory / name).read_bytes()).hexdigest()
            for name in (*METADATA, *(kind + ".yaml" for kind in EXAMPLES))})
        expected_non_executable = []
        expected_by_adapter = {}
        header = self.header.read_text(encoding="ascii")
        self.assertTrue(header.startswith("/* SPDX-License-Identifier: MIT OR GPL-2.0-only */\n"))
        self.assertIn(f'#define LIB_PARITY_SOURCE_COMMIT "{SOURCE}"\n', header)
        for name, digest in manifest["sha256"].items():
            macro = "LIB_PARITY_SHA256_" + Path(name).stem.lstrip("_").upper()
            self.assertIn(f'#define {macro} "{digest}"\n', header)
        for kind in sorted(EXAMPLES):
            by_disposition = {"executable": [], "source_only": [], "none": []}
            for case in yaml.safe_load((directory / (kind + ".yaml")).read_bytes())["cases"]:
                donor = case["donor"]
                disposition = donor["disposition"]
                by_disposition[disposition].append(case["id"])
                if disposition == "executable":
                    expected_by_adapter.setdefault(case["kmod_function"], []).append(case["id"])
                else:
                    expected_non_executable.append(dict(id=case["id"], kind=kind, disposition=disposition,
                                                        reason=donor["reason"]))
                    self.assertNotIn(f'.id = "{case["id"]}"', header)
            self.assertEqual(manifest["per_kind"][kind], {
                disposition: {"count": len(ids), "ids": sorted(ids)} for disposition, ids in by_disposition.items()})
        self.assertEqual(manifest["non_executable_cases"], sorted(expected_non_executable, key=lambda c: c["id"]))
        for adapter, ids in expected_by_adapter.items():
            self.assertEqual(manifest["per_adapter"][adapter], {"count": len(ids), "ids": sorted(ids)})
            macro = "LIB_PARITY_" + adapter.upper()
            self.assertIn(f"#define {macro}_COUNT {len(ids)}\n", header)
            unfolded = header.replace("\\\n\t", "")
            id_list = ", ".join(json.dumps(case_id) for case_id in sorted(ids))
            self.assertIn(f"#define {macro}_IDS {id_list}\n", unfolded)
            for case_id in ids:
                self.assertIn(f'.id = "{case_id}"', header)
        return sum(map(len, expected_by_adapter.values()))

    def test_deterministic_all_kinds_and_manifest_accounting(self):
        self.generate()
        generated = self.header.read_bytes(), self.manifest.read_bytes()
        self.generate()
        self.assertEqual(generated, (self.header.read_bytes(), self.manifest.read_bytes()))
        self.assertEqual(self.check_accounting(self.fixtures), 10)

    def test_coordinator_fixtures_when_available(self):
        directory = Path(os.environ.get("OPENXCVR_PARITY_FIXTURES") or DEFAULT_INPUTS).resolve()
        if not directory.is_dir():
            self.skipTest("coordinator inputs not available; set OPENXCVR_PARITY_FIXTURES to exercise them")
        self.generate(directory)
        generated = self.header.read_bytes(), self.manifest.read_bytes()
        self.generate(directory)
        self.assertEqual(generated, (self.header.read_bytes(), self.manifest.read_bytes()))
        self.assertGreaterEqual(self.check_accounting(directory), 53)

    @unittest.skipUnless(shutil.which("gcc"), "gcc is not available")
    def test_c_syntax_and_typed_consumer(self):
        self.generate()
        subprocess.run(["gcc", "-fsyntax-only", "-Wall", "-Wextra", "-x", "c", str(self.header)], check=True)
        consumer = self.work / "consumer.c"
        consumer.write_text('''
#include "lib_parity_fixtures.h"
#include <string.h>

int main(void)
{
    const struct lib_parity_cmis_module_walk_to_ready *walk = &lib_parity_cmis_module_walk_to_ready_cases[1];
    const struct lib_parity_cmis_thermal_runtime *thermal = &lib_parity_cmis_thermal_runtime_cases[0];
    const struct lib_parity_xcvr_cache_decisions *selector = &lib_parity_xcvr_cache_decisions_cases[0];
    return !(strcmp(walk->expected.outcome, "Manageable") == 0 && walk->donor_result.ret == -EIO &&
             walk->supplied_results_count == 1 && walk->supplied_results[0].byte3 == 8 &&
             strcmp(walk->differences[0], "test-difference") == 0 &&
             thermal->inputs.temperature == -10 && !thermal->inputs.high_alarm_flag.has_value &&
             thermal->inputs.threshold_bytes_count == 8 && thermal->inputs.threshold_bytes[2] == 251 &&
             selector->prior_state.has_known && !selector->prior_state.known &&
             selector->expected.has_selector_writes && selector->expected.selector_writes_count == 0 &&
             selector->expected.readbacks[0].offset == 126 && selector->donor_result.same_page);
}
''', encoding="ascii")
        binary = self.work / "consumer"
        subprocess.run(["gcc", "-std=c99", "-pedantic-errors", "-Wall", "-Wextra", "-Werror",
                        str(consumer), "-o", str(binary)], check=True)
        subprocess.run([str(binary)], check=True)

    def test_verify_and_header_manifest_drift(self):
        self.generate()
        self.verify()
        other_manifest = self.work / "other.json"
        other_manifest.write_bytes(self.manifest.read_bytes())
        self.verify("--manifest", other_manifest)
        for output in (self.header, self.manifest):
            with self.subTest(output=output.name):
                data = output.read_bytes()
                output.write_bytes(data + b"\n")
                self.assertIn("drift", self.verify(success=False).stderr)
                self.assertEqual(output.read_bytes(), data + b"\n")
                output.write_bytes(data)

    def test_verify_checks_raw_digest_of_every_input(self):
        self.generate()
        for path in sorted(self.fixtures.iterdir()):
            with self.subTest(path=path.name):
                data = path.read_bytes()
                path.write_bytes(data + b"# byte-only change\n")
                self.assertIn("drift", self.verify(success=False).stderr)
                path.write_bytes(data)

    def test_unknown_adapter_fails(self):
        self.mutate_case("thermal", lambda c: c.update(kmod_function="unknown"))
        self.assertIn("unknown kmod_function", self.generate(success=False).stderr)
        self.assertFalse(self.header.exists())
        self.assertFalse(self.manifest.exists())

    def test_duplicate_case_id_across_kinds_fails(self):
        self.mutate_case("lifecycle", lambda c: c.update(id="thermal.example"))
        self.assertIn("duplicate case id", self.generate(success=False).stderr)

    def test_unlisted_difference_fails(self):
        self.mutate_case("readiness", lambda c: c["differences"].append("not-listed"))
        self.assertIn("unlisted difference", self.generate(success=False).stderr)

    def test_missing_required_input_fails(self):
        (self.fixtures / "selector.yaml").unlink()
        self.assertIn("selector.yaml", self.generate(success=False).stderr)

    def test_unrepresentable_field_fails(self):
        self.mutate_case("module_state", lambda c: c["inputs"].update(byte3=256))
        self.assertIn("byte3", self.generate(success=False).stderr)
        self.mutate_case("module_state", lambda c: c["inputs"].update(byte3=6, new_input=True))
        self.assertIn("new_input", self.generate(success=False).stderr)

    def test_directory_env_and_source_commit_defaults(self):
        command = [sys.executable, str(GENERATOR), "--out", str(self.header), "--manifest-out", str(self.manifest)]
        env = dict(os.environ, OPENXCVR_PARITY_FIXTURES=str(self.fixtures))
        subprocess.run(command, env=env, cwd=self.work, check=True)
        expected = subprocess.check_output(["git", "-C", str(self.fixtures), "rev-parse", "HEAD"], text=True).strip()
        self.assertEqual(json.loads(self.manifest.read_bytes())["source_commit"], expected)
        subprocess.run(command, env=dict(env, GIT_CEILING_DIRECTORIES=str(self.work)), cwd=self.work, check=True)
        self.assertEqual(json.loads(self.manifest.read_bytes())["source_commit"], "unknown")


if __name__ == "__main__":
    unittest.main()
