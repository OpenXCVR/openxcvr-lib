#!/usr/bin/env python3
# tools/digest-standards.py — digest + parse the CMIS/SFF specification PDFs.
#
# Pipeline: docling (PDF -> structured markdown, table-aware) + chonkie
# (RecursiveChunker over prose, markdown tables kept atomic).
#
# Reads PDFs from <stds-root> (default: the openxcvr pointer repo's
# docs/stds cache). Writes to <out> (default <stds-root>/.parsed):
#   markdown/<slug>.md      docling markdown export (human-readable)
#   chunks/<slug>.jsonl     one JSON object per chunk, with provenance
#   manifest.json          per-PDF record: provenance, sizes, counts, errors
#   corpus/<family>/<doc>/ AI-parsable corpus per document (see
#                           corpus/README.md in the output tree)
#   corpus/catalog.json     every document + per-family ordered revisions
#   corpus/.cache/<sha256>.json
#                           docling structured-document cache, keyed by the
#                           source PDF hash so reruns skip conversion
#
# For digitally-generated spec PDFs we disable OCR (the native text layer is
# authoritative) and keep table-structure extraction on (these are dense
# register maps — the whole reason to reach for docling over pdftotext).
#
# Usage:
#   tools/digest-standards.py --smoke            # one small PDF, verify pipeline
#   tools/digest-standards.py                    # all PDFs
#   tools/digest-standards.py --force            # re-parse even if outputs exist
#   tools/digest-standards.py --limit 3          # first N (after sorting)
#   tools/digest-standards.py --stds-root <dir> --out <dir>
#
# Requires the docling+chonkie venv. See README "Parsing the specs" section.
# `python3 -m unittest tools.test_digest_standards` exercises the corpus
# derivation on synthetic docling documents, without docling or a PDF.
#
# Implementation: PEP 420 namespace maintainer_tools.standards (discovery,
# conversion, corpus). There is no tools/maintainer_tools/__init__.py — sibling
# maintainer tools share that namespace. Import it from the tools directory
# beside THIS file so a copied wrapper loads the package copied with it.

from __future__ import annotations

import argparse
import importlib
import json
import sys
import time
from pathlib import Path

# --- defaults ---------------------------------------------------------------
# PDFs live in the sibling `openxcvr` pointer repo's docs/stds/ (this tool
# lives in openxcvr-lib/tools/). Resolve the sibling checkout the same way the
# shell tools (extract-pdf-range.sh, watch-oif-ias.sh) do: honor OPENXCVR_ROOT,
# else look for an `openxcvr` checkout beside the main checkout of this
# repository, else fall back to a cwd-relative guess. The sibling is found from
# THIS FILE, not the process cwd and not from a module under
# maintainer_tools/standards/ (whose __file__ is three directories deeper).
# The tool behaves identically whether run as `tools/digest-standards.py` from
# the repo root or via an absolute path from elsewhere.
_THIS = Path(__file__).resolve()
_TOOLS_DIR = _THIS.parent
_LIB_ROOT = _TOOLS_DIR.parent  # openxcvr-lib/ (main checkout or linked worktree)


def _standards_module_from(mod, tools_dir: Path) -> bool:
    """True when a cached maintainer_tools module was loaded from tools_dir."""
    origin = getattr(mod, "__file__", None)
    if isinstance(origin, str):
        try:
            return Path(origin).resolve().is_relative_to(tools_dir)
        except OSError:
            return False
    search = getattr(mod, "__path__", None)
    if search is None:
        return False
    paths = []
    for entry in search:
        try:
            paths.append(Path(entry).resolve())
        except OSError:
            return False
    return bool(paths) and all(path.is_relative_to(tools_dir) for path in paths)


def _prepare_standards_import(tools_dir: Path) -> None:
    """Import maintainer_tools.standards from the tools directory beside this wrapper.

    A synthetic checkout copies this file and the package together. Prepend
    this wrapper's tools directory to sys.path so its standards submodules win
    without removing other checkouts' tools directories (which may hold
    uncached sibling packages under maintainer_tools). Drop only stale
    maintainer_tools.standards modules from sys.modules.
    """
    tools_dir = tools_dir.resolve()
    tools_s = str(tools_dir)

    def resolves_to(entry: str, target: Path) -> bool:
        if not entry:
            return False
        try:
            return Path(entry).resolve() == target
        except OSError:
            return False

    sys.path[:] = [tools_s, *[
        entry for entry in sys.path
        if not resolves_to(entry, tools_dir)
    ]]
    importlib.invalidate_caches()

    doomed = []
    for name, mod in list(sys.modules.items()):
        if name != "maintainer_tools.standards" and not name.startswith("maintainer_tools.standards."):
            continue
        if _standards_module_from(mod, tools_dir):
            continue
        doomed.append(name)
    for name in doomed:
        del sys.modules[name]


_prepare_standards_import(_TOOLS_DIR)

from maintainer_tools.standards.conversion import (
    CHUNK_SIZE_CHARS,
    MIN_CHARS_PER_CHUNK,
    HEADING_RE,
    TABLE_ROW_RE,
    TABLE_SEP_RE,
    Block,
    build_converter,
    split_into_blocks,
    split_oversized_table,
    chunk_blocks,
    markdown_from_docling_dict,
    process_one,
)
from maintainer_tools.standards.corpus import (
    ANNEX_RE,
    BITS_VALUE_RE,
    BYTE_VALUE_RE,
    CORPUS_DOC_FILES,
    CORPUS_FORMAT_VERSION,
    CORPUS_README,
    DATE_RE,
    FlatItem,
    PageAddr_RE,
    REV_TITLE_RE,
    REVHIST_RE,
    SECTION_NUM_RE,
    TABLE_CAPTION_RE,
    TOC_TITLE_RE,
    build_corpus,
    build_registers,
    build_revision_history,
    build_sections,
    build_tables,
    c_path,
    corpus_fresh,
    corpus_paths,
    extract_docmeta,
    flatten_docling_dict,
    markdown_table_md,
    page_count_of,
    parse_section_title,
    render_document_md,
    write_catalog_and_readme,
)
from maintainer_tools.standards.discovery import (
    discover_pdfs,
    resolve_stds_root,
    sha256_of,
    slug_for,
    workspace_root,
)


def _workspace_root() -> Path:
    """The directory holding the OpenXCVR checkouts.

    A linked worktree lives under its repository's `.worktrees/`, so the
    workspace is the parent of the main checkout that git's common directory
    names, not the parent of this checkout. Outside git, this checkout's parent.
    """
    return workspace_root(_LIB_ROOT)


def _resolve_stds_root() -> Path:
    return resolve_stds_root(_LIB_ROOT)


DEFAULT_STDS_ROOT = _resolve_stds_root()
DEFAULT_OUT = DEFAULT_STDS_ROOT / ".parsed"


def print_record(i: int, total: int, rec: dict) -> None:
    slug = rec.get("slug", "?")
    st = rec.get("status", "?")
    if st == "ok":
        print(
            f"[{i}/{total}] {slug}  OK  md={rec.get('md_chars',0)}c "
            f"blocks={rec.get('block_count',0)} (tbl={rec.get('table_block_count',0)}) "
            f"chunks={rec.get('chunk_count',0)} {rec.get('duration_s',0)}s"
        )
    elif st == "cached":
        print(f"[{i}/{total}] {slug}  CACHED ({rec.get('chunk_count',0)} chunks)")
    else:
        print(f"[{i}/{total}] {slug}  ERROR: {rec.get('error','')}", file=sys.stderr)



def main():
    ap = argparse.ArgumentParser(description="Digest CMIS/SFF spec PDFs with docling + chonkie.")
    ap.add_argument("--stds-root", type=Path, default=DEFAULT_STDS_ROOT)
    ap.add_argument("--out", type=Path, default=DEFAULT_OUT)
    ap.add_argument("--force", action="store_true", help="re-parse even if outputs exist")
    ap.add_argument("--limit", type=int, default=0, help="process first N PDFs (0 = all)")
    ap.add_argument(
        "--smoke",
        action="store_true",
        help="smoke test: parse the smallest PDF only and exit",
    )
    ap.add_argument(
        "--jobs", "-j", type=int, default=1,
        help="parallel worker processes (1 = serial). Recommended ~16 on a many-core host.",
    )
    args = ap.parse_args()

    stds_root: Path = args.stds_root
    out: Path = args.out
    if not stds_root.is_dir():
        sys.exit(f"--stds-root not found: {stds_root}")
    pdfs = discover_pdfs(stds_root)
    if not pdfs:
        sys.exit(f"--stds-root: no PDFs found under {stds_root}")

    if args.smoke:
        # smallest PDF by size = fastest model warmup verification
        pdfs = [min(pdfs, key=lambda p: p.stat().st_size)]
        print(f"[smoke] selected {pdfs[0].name} ({pdfs[0].stat().st_size} bytes)")
    if args.limit:
        pdfs = pdfs[: args.limit]

    (out / "markdown").mkdir(parents=True, exist_ok=True)
    (out / "chunks").mkdir(parents=True, exist_ok=True)
    (out / "corpus" / ".cache").mkdir(parents=True, exist_ok=True)

    versions = {}
    for mod in ("docling", "chonkie"):
        try:
            import importlib.metadata as md

            versions[mod] = md.version(mod)
        except Exception:
            versions[mod] = "unknown"

    jobs = max(1, args.jobs)
    print(f"Digesting {len(pdfs)} PDF(s) from {stds_root} -> {out}  (jobs={jobs})")
    print(f"  docling={versions.get('docling')} chonkie={versions.get('chonkie')}")

    work = [
        (str(pdf), str(stds_root), str(out), args.force, CHUNK_SIZE_CHARS,
         MIN_CHARS_PER_CHUNK, versions)
        for pdf in pdfs
    ]

    manifest = []
    if jobs == 1:
        for i, w in enumerate(work, 1):
            rec = process_one(w)
            manifest.append(rec)
            print_record(i, len(work), rec)
    else:
        from concurrent.futures import ProcessPoolExecutor, as_completed
        with ProcessPoolExecutor(max_workers=jobs) as ex:
            futs = {ex.submit(process_one, w): w for w in work}
            done = 0
            for fut in as_completed(futs):
                done += 1
                try:
                    rec = fut.result()
                except Exception as e:
                    # worker-level crash: record against the work slug
                    w = futs[fut]
                    rec = {"slug": slug_for(Path(w[0]), Path(w[1])),
                           "status": "error", "error": f"worker crashed: {e}"}
                manifest.append(rec)
                print_record(done, len(work), rec)

    summary = {
        "stds_root": str(stds_root),
        "out": str(out),
        "tool_versions": versions,
        "chunk_size_chars": CHUNK_SIZE_CHARS,
        "min_chars_per_chunk": MIN_CHARS_PER_CHUNK,
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "pdf_count": len(pdfs),
        "ok": sum(1 for r in manifest if r["status"] == "ok"),
        "cached": sum(1 for r in manifest if r["status"] == "cached"),
        "errors": sum(1 for r in manifest if r["status"] == "error"),
        "files": sorted(manifest, key=lambda r: r.get("slug", "")),
    }
    (out / "manifest.json").write_text(json.dumps(summary, indent=2, ensure_ascii=False))

    corpus_errors = write_catalog_and_readme(out, manifest, versions)
    print(
        f"\nDONE: {summary['ok']} ok, {summary['cached']} cached, "
        f"{summary['errors']} errors of {len(pdfs)} PDFs; "
        f"corpus catalog lists {corpus_errors[1]} documents"
    )
    if corpus_errors[0]:
        print(f"WARNING: corpus records with errors: {corpus_errors[0]}", file=sys.stderr)
    print(f"manifest: {out / 'manifest.json'}")
    return 0 if summary["errors"] == 0 else 1



if __name__ == "__main__":
    sys.exit(main())
