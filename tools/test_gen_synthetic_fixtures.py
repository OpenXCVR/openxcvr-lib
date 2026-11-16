"""Byte reproduction and output-ownership contract for the SFF fixture builder.

The builder must reproduce every file it owns byte for byte and write only the
requested outputs. This test checks the final state that rule implies: after
the exercised invocations, each out-root holds exactly the owned files with the
committed bytes, the isolated copy's own root holds exactly the enumerated
paths and content hashes it started with, the working directory is empty, and
nothing appears beside the out-roots. These are final-state checks, not a
filesystem write audit: metadata-only changes and transient writes that restore
the observed state are not detected, and writes to unrelated absolute paths are
outside this test's coverage.

Run: python3 -m unittest tools.test_gen_synthetic_fixtures -v
"""
import hashlib
import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

REPO = pathlib.Path(__file__).resolve().parent.parent
GENERATOR = REPO / "tools" / "gen-synthetic-fixtures.py"
LEGACY = {
    "sff-8472": (
        "synthetic-extcal-sfp10g-sr",
        "synthetic-dac-sfp10g-passive-cu",
        "synthetic-sfp28-25g-sr",
    ),
    "sff-8636": (
        "synthetic-qsfp-dac-40g-passive-cu",
        "synthetic-qsfp28-bidi-100g-cwdm4",
        "synthetic-qsfp28-aoc-100g-sr4",
    ),
}


def tree(path):
    """Every entry under path: a directory as None, a file as its SHA-256."""
    return {str(p.relative_to(path)): None if p.is_dir() else hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(path.rglob("*"))}


def repository_snapshot():
    # Include dirty/untracked source files too, not only the builder's declared
    # outputs. Metadata catches even a byte-identical rewrite in the source tree.
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        cwd=REPO,
    ).split(b"\0")
    snapshot = {}
    for raw in paths:
        if not raw:
            continue
        path = REPO / raw.decode()
        if path.is_file():
            stat = path.stat()
            snapshot[raw] = (stat.st_mtime_ns, hashlib.sha256(path.read_bytes()).digest())
    return snapshot


class SyntheticFixtureTests(unittest.TestCase):
    def run_generator(self, generator, *args, cwd):
        result = subprocess.run(
            [sys.executable, str(generator), *map(str, args)],
            cwd=cwd, capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout

    def test_reproduces_exactly_owned_files_without_touching_repository(self):
        # Derive ownership independently from the six original stems and the
        # revision witnesses on disk, not by importing the builder's manifest.
        expected = set()
        legacy = set()
        for family, stems in LEGACY.items():
            directory = REPO / "tests" / "fixtures" / family
            for stem in stems:
                legacy.update(str(p.relative_to(REPO)) for p in directory.glob(f"{stem}.*"))
                legacy.add(f"tests/golden/{family}/{stem}.json")
        self.assertEqual(len(legacy), 33)
        expected.update(legacy)
        records = sorted((REPO / "tests" / "fixtures").glob("sff-*/*.construction.json"))
        self.assertEqual(len(records), 15)
        for record in records:
            stem = record.name.removesuffix(".construction.json")
            expected.update(str(p.relative_to(REPO)) for p in record.parent.glob(f"{stem}.*"))
        self.assertEqual(len(expected), 114)

        before = repository_snapshot()
        try:
            with tempfile.TemporaryDirectory(prefix="openxcvr-sff-fixtures-") as tmp:
                root = pathlib.Path(tmp)
                # Run a byte-identical copy whose own repository root is an
                # empty directory: a write relative to the builder's root
                # lands there, where it is seen even at paths the real
                # repository ignores (target/, vendor/), which the git-based
                # snapshot below cannot see.
                isolated = root / "isolated-repo"
                generator = isolated / "tools" / GENERATOR.name
                generator.parent.mkdir(parents=True)
                generator.write_bytes(GENERATOR.read_bytes())
                work = root / "cwd"
                work.mkdir()
                listed = json.loads(self.run_generator(generator, "--list-owned", cwd=work))
                self.assertEqual(listed, sorted(expected))  # duplicates/order too
                for output in (root / "first", root / "second"):
                    self.run_generator(generator, "--out-root", output, cwd=work)
                    actual = {str(p.relative_to(output)) for p in output.rglob("*") if p.is_file()}
                    self.assertEqual(actual, expected, "unlisted or missing output")
                    for relative in sorted(expected):
                        with self.subTest(output=output.name, path=relative):
                            self.assertEqual(
                                (output / relative).read_bytes(),
                                (REPO / relative).read_bytes(),
                                f"{relative} drifted from the authored construction",
                            )
                dry = root / "dry"
                self.run_generator(generator, "--out-root", dry, "--dry-run", cwd=work)
                self.assertFalse(dry.exists(), "dry run wrote output")
                self.assertEqual(tree(isolated), {"tools": None, f"tools/{GENERATOR.name}": hashlib.sha256(GENERATOR.read_bytes()).hexdigest()},
                                 "wrote under its own root, or changed its own source")
                self.assertEqual(tree(work), {}, "wrote into the working directory")
                self.assertEqual(sorted(p.name for p in root.iterdir()),
                                 ["cwd", "first", "isolated-repo", "second"], "wrote beside its outputs")
        finally:
            self.assertEqual(repository_snapshot(), before, "generator touched the repository tree")


if __name__ == "__main__":
    unittest.main()
