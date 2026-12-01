"""PDF to markdown, chunks, and the per-source docling cache.

Docling and chonkie are imported inside the functions that call them, so
importing this module (and replaying a cached document) does not require the
parsing venv. ``process_one`` looks up ``build_converter`` in this module's
globals; cached runs must not replace that name with a local binding.
"""

from __future__ import annotations

import json
import re
import sys
import time
import traceback
from dataclasses import dataclass
from pathlib import Path

from .corpus import build_corpus, corpus_fresh, corpus_paths
from .discovery import sha256_of, slug_for

CHUNK_SIZE_CHARS = 1200
MIN_CHARS_PER_CHUNK = 24

# --- docling conversion -----------------------------------------------------
def build_converter():
    from docling.document_converter import DocumentConverter, PdfFormatOption
    from docling.datamodel.pipeline_options import (
        PdfPipelineOptions,
    )
    from docling.datamodel.base_models import InputFormat

    # Digital spec PDFs: skip OCR (native text layer is authoritative), keep
    # table-structure extraction (dense register maps). Leave all remote/VLM
    # enrichment off — no network model calls, deterministic output.
    pipe = PdfPipelineOptions(do_ocr=False, do_table_structure=True)
    fmt = PdfFormatOption(pipeline_options=pipe)
    return DocumentConverter(
        format_options={InputFormat.PDF: fmt}
    )


# --- markdown -> structured chunks ------------------------------------------
HEADING_RE = re.compile(r"^(#{1,6})\s+(.*)$")
# A markdown table row starts and ends with | (allowing leading/trailing space).
TABLE_ROW_RE = re.compile(r"^\s*\|.*\|\s*$")
# A table separator row like |---|:---|
TABLE_SEP_RE = re.compile(r"^\s*\|?\s*:?-{2,}.*\|\s*$")


@dataclass
class Block:
    kind: str  # "prose" | "table"
    heading_path: list[str]
    text: str


def split_into_blocks(md: str) -> list[Block]:
    """Split docling markdown into heading-scoped prose/table blocks.

    Tables (consecutive |-delimited rows) become one atomic block each so
    chonkie never splits a register table mid-row. Heading lines are tracked
    as context, not emitted as standalone chunks.
    """
    blocks: list[Block] = []
    heading_path: list[str] = []
    prose_buf: list[str] = []
    table_buf: list[str] = []

    def flush_prose():
        if prose_buf:
            txt = "\n".join(prose_buf).strip()
            if txt:
                blocks.append(Block("prose", list(heading_path), txt))
            prose_buf.clear()

    def flush_table():
        if table_buf:
            txt = "\n".join(table_buf).rstrip("\n")
            if txt:
                blocks.append(Block("table", list(heading_path), txt))
            table_buf.clear()

    for line in md.splitlines():
        m = HEADING_RE.match(line)
        if m:
            flush_prose()
            flush_table()
            level = len(m.group(1))
            title = m.group(2).strip()
            heading_path = heading_path[: level - 1]
            # pad in case of skipped levels
            while len(heading_path) < level - 1:
                heading_path.append("")
            heading_path.append(title)
            continue
        if TABLE_ROW_RE.match(line) or TABLE_SEP_RE.match(line):
            flush_prose()
            table_buf.append(line)
            continue
        # non-table, non-heading line: close any open table, accumulate prose
        if table_buf:
            flush_table()
        prose_buf.append(line)
    flush_prose()
    flush_table()
    return blocks


def split_oversized_table(table_md: str, max_chars: int) -> list[str]:
    """Split a table block that exceeds max_chars along row boundaries,
    repeating the header + separator on each continuation so each piece is a
    standalone markdown table."""
    lines = table_md.splitlines()
    # find separator row to identify header
    sep_idx = None
    for i, ln in enumerate(lines[:3]):
        if TABLE_SEP_RE.match(ln):
            sep_idx = i
            break
    if sep_idx is None or sep_idx < 1:
        # no clean header: fall back to a naive char-split
        return [table_md[i : i + max_chars] for i in range(0, len(table_md), max_chars)]
    header = lines[: sep_idx + 1]
    body = lines[sep_idx + 1 :]
    pieces: list[str] = []
    cur = list(header)
    cur_len = sum(len(l) + 1 for l in cur)
    for row in body:
        if cur_len + len(row) + 1 > max_chars and len(cur) > len(header):
            pieces.append("\n".join(cur).rstrip("\n"))
            cur = list(header)
            cur_len = sum(len(l) + 1 for l in cur)
        cur.append(row)
        cur_len += len(row) + 1
    if any(r.strip() for r in cur[len(header) :]):
        pieces.append("\n".join(cur).rstrip("\n"))
    return pieces or ["\n".join(header).rstrip("\n")]


def chunk_blocks(blocks: list[Block], slug: str, max_chars: int):
    """Yield chunk dicts. Prose blocks go through chonkie RecursiveChunker;
    table blocks are kept atomic (split by row only if oversized)."""
    try:
        from chonkie import RecursiveChunker
    except Exception as e:  # pragma: no cover
        raise SystemExit(f"chonkie not importable: {e}")
    chunker = RecursiveChunker(
        chunk_size=max_chars, min_characters_per_chunk=MIN_CHARS_PER_CHUNK
    )
    idx = 0
    for blk in blocks:
        hp = " / ".join(blk.heading_path) if blk.heading_path else ""
        if blk.kind == "table":
            pieces = (
                [blk.text] if len(blk.text) <= max_chars else split_oversized_table(blk.text, max_chars)
            )
            for pi, piece in enumerate(pieces):
                yield {
                    "slug": slug,
                    "chunk_index": idx,
                    "block_type": "table",
                    "heading_path": hp,
                    "table_part": f"{pi+1}/{len(pieces)}" if len(pieces) > 1 else None,
                    "char_count": len(piece),
                    "text": piece,
                }
                idx += 1
        else:
            for ch in chunker.chunk(blk.text):
                txt = ch.text if hasattr(ch, "text") else str(ch)
                if not txt.strip():
                    continue
                yield {
                    "slug": slug,
                    "chunk_index": idx,
                    "block_type": "prose",
                    "heading_path": hp,
                    "table_part": None,
                    "char_count": len(txt),
                    "text": txt,
                }
                idx += 1


def markdown_from_docling_dict(d: dict) -> str:
    """docling markdown for a cached structured-document dict. Round-trips
    through DoclingDocument so the bytes match a direct export (verified by
    tools/test_digest_standards regression cases on real runs)."""
    from docling_core.types.doc import DoclingDocument

    return DoclingDocument.model_validate(d).export_to_markdown()


def process_one(args_tuple):
    """Convert + chunk + build the corpus for a single PDF. Module-level so it
    is picklable by ProcessPoolExecutor. Returns the manifest record dict."""
    pdf_str, stds_root_str, out_str, force, chunk_size, min_chars, versions = args_tuple
    pdf = Path(pdf_str)
    stds_root = Path(stds_root_str)
    out = Path(out_str)
    slug = slug_for(pdf, stds_root)
    rel = pdf.relative_to(stds_root)
    family = rel.parts[0]
    dslug = rel.with_suffix("").parts[-1]
    cdir = corpus_paths(out, family, dslug)
    md_path = out / "markdown" / f"{slug}.md"
    chunk_path = out / "chunks" / f"{slug}.jsonl"
    sha_path = out / "chunks" / f"{slug}.sha256"  # provenance: source sha these outputs were parsed from
    src_sha = sha256_of(pdf)
    dict_cache = out / "corpus" / ".cache" / f"{src_sha}.json"
    record = {
        "slug": slug,
        "source_path": str(pdf.relative_to(stds_root)),
        "abs_path": str(pdf),
        "sha256": src_sha,
        "bytes": pdf.stat().st_size,
    }
    # cached: reuse existing parse ONLY if the outputs exist AND they were
    # parsed from the same source sha256. A PDF refreshed in place under the
    # same filename (e.g. OIF silently revises OIF-CMIS-05.3.pdf) would
    # otherwise leave stale chunks while manifest.json records the new hash.
    stale = False
    if md_path.exists() and chunk_path.exists() and not force:
        prev_sha = sha_path.read_text(encoding="utf-8").strip() if sha_path.exists() else None
        if prev_sha != src_sha:
            stale = True  # source changed since last parse -> regenerate
    else:
        prev_sha = None
    chunks_fresh = not stale and md_path.exists() and chunk_path.exists() and not force
    corpus_fresh_ = not force and corpus_fresh(cdir, src_sha)
    if chunks_fresh and corpus_fresh_:
        n = tables = 0
        with chunk_path.open() as f:
            for line in f:
                n += 1
                try:
                    if json.loads(line).get("block_type") == "table":
                        tables += 1
                except Exception as e:
                    print(
                        f"WARNING: {chunk_path}:{n}: cannot count cached table chunk: {e}",
                        file=sys.stderr,
                    )
        corpus_rec = {
            "status": "cached",
            "path": str(cdir.relative_to(out)),
            "document": json.loads((cdir / "document.json").read_text(encoding="utf-8")),
        }
        record.update(
            {"status": "cached",
             "md_path": str(md_path.relative_to(out)),
             "chunks_path": str(chunk_path.relative_to(out)),
             "chunk_count": n, "table_chunk_count": tables,
             "corpus": corpus_rec}
        )
        return record
    # something is missing or stale: need the structured document
    t0 = time.time()
    try:
        d = None
        md = None
        if dict_cache.exists() and not force:
            d = json.loads(dict_cache.read_text(encoding="utf-8"))
        if d is None:
            converter = build_converter()
            res = converter.convert(pdf)
            d = res.document.export_to_dict()
            dict_cache.parent.mkdir(parents=True, exist_ok=True)
            dict_cache.write_text(json.dumps(d, ensure_ascii=False), encoding="utf-8")
            md = res.document.export_to_markdown()
        if not chunks_fresh:
            if md is None:
                md = markdown_from_docling_dict(d)
            md_path.write_text(md, encoding="utf-8")
            blocks = split_into_blocks(md)
            chunks = list(chunk_blocks(blocks, slug, chunk_size))
            with chunk_path.open("w", encoding="utf-8") as f:
                for c in chunks:
                    f.write(json.dumps(c, ensure_ascii=False) + "\n")
            sha_path.write_text(src_sha, encoding="utf-8")
        else:
            # chunks served from cache: only the corpus is being rebuilt
            blocks = []
            with chunk_path.open() as f:
                chunks = [json.loads(line) for line in f if line.strip()]
        corpus_rec = record.get("corpus")
        if not corpus_fresh_:
            corpus_rec = build_corpus(d, pdf, stds_root, out, versions, src_sha)
        dur = time.time() - t0
        update = {
            "status": "ok",
            "md_path": str(md_path.relative_to(out)),
            "chunks_path": str(chunk_path.relative_to(out)),
            "chunk_count": len(chunks),
            "table_chunk_count": sum(1 for c in chunks if c["block_type"] == "table"),
            "duration_s": round(dur, 1),
            "corpus": corpus_rec,
        }
        if blocks:  # only when the markdown/chunk pass actually ran
            update.update({
                "md_chars": len(md),
                "block_count": len(blocks),
                "table_block_count": sum(1 for b in blocks if b.kind == "table"),
            })
        record.update(update)
    except Exception as e:
        record.update({"status": "error", "error": str(e),
                       "traceback": traceback.format_exc(limit=8)})
    return record
