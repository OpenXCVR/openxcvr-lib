#!/usr/bin/env python3
"""Execute the documented, no-hardware quickstarts from the checkout root.

In docs/guides/quickstart*.md, fence every runnable shell example with
```` ```bash quickstart ```` (three or more backticks). Each marked fence must
be self-contained: it runs verbatim in its own Bash process. Use shell
comments for notes inside a block; put live-device instructions in prose.
Run the extraction tests with ``python3 -m unittest tools.test_quickstarts``.
"""

import os
from pathlib import Path
import re
import subprocess
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
REQUIRED = {"quickstart.md", *(f"quickstart-{lang}.md" for lang in ("python", "go", "php", "c"))}
FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")


def extract(text: str) -> list[tuple[int, str]]:
    """Return each marked opening line number and the unmodified body."""
    blocks = []
    fence = ""
    start = 0
    marked = False
    body: list[str] = []
    for number, line in enumerate(text.splitlines(keepends=True), 1):
        match = FENCE.fullmatch(line.rstrip("\r\n"))
        if not fence:
            if not match:
                continue
            fence, info = match.groups()
            words = info.split()
            marked = fence.startswith("`") and words == ["bash", "quickstart"]
            if not marked and words and words[0] in {"bash", "sh", "shell", "console"}:
                raise ValueError(f"line {number}: mark shell commands with ```bash quickstart")
            start = number
            body = []
        elif (match and match[1][0] == fence[0] and len(match[1]) >= len(fence)
              and not match[2].strip()):
            if marked:
                commands = "".join(body)
                if not commands.strip():
                    raise ValueError(f"line {start}: empty quickstart block")
                blocks.append((start, commands))
            fence = ""
        elif marked:
            body.append(line)
    if fence:
        raise ValueError(f"line {start}: unclosed code fence")
    return blocks


def release_library(env: dict[str, str]) -> Path:
    chosen = env.get("OPENXCVR_UNIFIED_LIBRARY")
    if chosen:
        library = Path(chosen)
        if not library.is_absolute():
            library = ROOT / library
    else:
        target = ROOT / "target"
        library = target / "release/libopenxcvr_unified.so"
        if not library.is_file():
            subprocess.run(["cargo", "build", "-p", "openxcvr-unified", "--release"],
                           cwd=ROOT, env={**env, "CARGO_TARGET_DIR": str(target)}, check=True)
    if not library.is_file():
        raise ValueError(f"unified release library not found: {library}")
    return library


def main() -> int:
    if sys.platform != "linux":
        print("The documented quickstart commands require Linux.", file=sys.stderr)
        return 1
    pages = sorted((ROOT / "docs/guides").glob("quickstart*.md"))
    missing = REQUIRED - {page.name for page in pages}
    if missing:
        print(f"Missing quickstarts: {', '.join(sorted(missing))}", file=sys.stderr)
        return 1

    blocks = []
    for page in pages:
        name = page.relative_to(ROOT)
        try:
            with page.open(encoding="utf-8", newline="") as doc:
                commands = extract(doc.read())
            if not commands:
                raise ValueError("no marked quickstart blocks")
        except (OSError, ValueError) as error:
            print(f"{name}: {error}", file=sys.stderr)
            return 1
        blocks.extend((f"{name}:{line}", body) for line, body in commands)

    env = os.environ.copy()
    try:
        env["OPENXCVR_UNIFIED_LIBRARY"] = str(release_library(env))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Quickstart library setup failed: {error}", file=sys.stderr)
        return 1

    failed = 0
    for location, body in blocks:
        print(f"Running {location}", flush=True)
        try:
            result = subprocess.run(["bash", "-e", "-o", "pipefail"], input=body,
                                    text=True, cwd=ROOT, env=env)
        except OSError as error:
            print(f"FAIL: {location}: {error}", file=sys.stderr)
            return 1
        if result.returncode:
            print(f"FAIL: {location} (exit {result.returncode})", file=sys.stderr)
            failed += 1
        else:
            print(f"PASS: {location}")
    print(f"Quickstart command blocks: {len(blocks) - failed} passed, {failed} failed.")
    return int(failed != 0)


class ExtractionTests(unittest.TestCase):
    def test_multiple_blocks_keep_body_and_line(self):
        text = ("# Quickstart\n```bash quickstart\ncat <<'END'\n  sample\nEND\n```\n"
                "\n```bash quickstart\r\nprintf ok\r\n```\r\n")
        self.assertEqual(extract(text), [(2, "cat <<'END'\n  sample\nEND\n"), (8, "printf ok\r\n")])

    def test_fences_inside_examples_are_not_commands(self):
        self.assertEqual(extract("````text\n```bash quickstart\nnot a command\n```\n````\n"), [])

    def test_rejects_unmarked_empty_and_unclosed_blocks(self):
        for text in ("```sh\ntrue\n```\n", "```bash quickstart\n```\n", "```bash quickstart\ntrue\n"):
            with self.subTest(text=text), self.assertRaises(ValueError):
                extract(text)


class RunnerTests(unittest.TestCase):
    def test_scratch_is_only_set_by_the_caller(self):
        for caller_env in ({}, {"QUICKSTART_SCRATCH": "caller-scratch"}):
            with (self.subTest(caller_env=caller_env),
                  patch.dict(os.environ, caller_env, clear=True),
                  patch.object(Path, "is_dir", return_value=True),
                  patch.object(os, "access", return_value=True),
                  patch.object(sys, "platform", "linux"),
                  patch(f"{__name__}.release_library", return_value=Path("library.so")),
                  patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0))
                  as run, patch("builtins.print")):
                self.assertEqual(main(), 0)
                self.assertTrue(run.called)
                for call in run.call_args_list:
                    self.assertEqual(call.kwargs["env"].get("QUICKSTART_SCRATCH"),
                                     caller_env.get("QUICKSTART_SCRATCH"))


if __name__ == "__main__":
    sys.exit(main())
