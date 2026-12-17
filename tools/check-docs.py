#!/usr/bin/env python3
"""Validate the OpenXCVR workspace documentation.

Single source of truth for entry points, nav budgets, canonical/superseded
names, and persona routes is the supplied manifest. Edit the manifest, not the
constants here.

Checks:
  - entrypoints   : required nav files exist for the active scope
  - links         : local Markdown/RST links resolve
  - name drift    : superseded names only inside historical fences   (C3)
  - nav size      : entry/nav docs within line budget                (C1)
  - self-location : entry docs answer what/who/where-next up front    (C2)
  - reachability  : every current doc reachable from an entry point    (C4)
  - anchors       : #section links resolve to a real heading           (C4)
  - personas      : each persona's expected next-hops are reachable    (C4)

Scopes:
  - --project      validates the unified OpenXCVR project docs in ../openxcvr
  - --workspace    validates project docs plus local sibling checkouts
  - --all          backwards-compatible alias for --workspace
  - --scope NAME   validates the named [scopes.NAME] manifest section

Runs from a linked git worktree validate THIS worktree's copy of the owning
repository while resolving sibling repos in the owning workspace (located via
git metadata), never under .worktrees. Missing or unreadable repo roots,
unreadable in-scope subtrees and documents fail closed: an input the validator
cannot read is inconclusive, never clean. Directories excluded by name (see
EXCLUDE_PARTS) are pruned deliberately and are not inputs.

Optional [mounts].links declares workspace-logical path/source pairs: documents
at or under a source are validated at their linked path, and logical targets
under that path resolve back to the source. Missing sources fail closed and are
not remapped. Each logical document is checked once, preferring its source copy;
directory symlinks are still never traversed. Without mounts, positioning and
traversal are unchanged.
"""

from __future__ import annotations

import argparse
import dataclasses
from dataclasses import dataclass, field
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib
from urllib.parse import unquote


TOOL_REPO_ROOT = Path(__file__).resolve().parents[1]

DOC_SUFFIXES = frozenset({".md", ".rst", ".3"})
# A versioned shared library (libfoo.so.3) can share a manual's suffix.
SHARED_LIBRARY_NAME = re.compile(r"lib.+\.so(\.\d+)+")
EXCLUDE_PARTS = frozenset({
    ".git",
    ".kunit-uml",
    ".mypy_cache",
    ".parsed",
    ".ruff_cache",
    ".worktrees",
    "__pycache__",
    "node_modules",
    "target",
})

_REQUIRED_KEYS = (
    ("entry_points", "required"),
    ("current_doc_prefixes", "prefixes"),
    ("canonical_names", "superseded"),
    ("nav_budgets", "default"),
)

# Markdown historical fence markers (invisible HTML comments).
HIST_BEGIN = "<!-- historical: begin -->"
HIST_END = "<!-- historical: end -->"
# RST historical fence markers.
RST_HIST_BEGIN = ".. historical::"
RST_HIST_END = ".. end-historical::"

MD_LINK_RE = re.compile(r"(?<!!)\[[^\]]+\]\(([^)]+)\)")
# Reference-style link definitions: [label]: url, indented 0-3 spaces
# (CommonMark: four or more spaces make an indented code block instead).
MD_REF_DEF_RE = re.compile(r"^ {0,3}\[([^\]]+)\]:\s*(\S+)", re.MULTILINE)
# Reference-style link usages: [text][label] or [text][] (shortcut)
MD_REF_USE_RE = re.compile(r"(?<!!)\[([^\]]+)\]\[([^\]]*)\]")
RST_DOC_RE = re.compile(r":doc:`([^`]+)`")
RST_REF_RE = re.compile(r":ref:`([^`]+)`")
HEADING_RE = re.compile(r"^#{1,6}\s+(.*)$")
RST_TITLE_RE = re.compile(r"^[=\-~^\"#*+]{3,}\s*$")

# Standalone custom targets, e.g. <a id="finding-1"></a>. Unlike headings,
# these names are literal, and never participate in heading numbering.
CUSTOM_ANCHOR = re.compile(
    r""" {0,3}<a\s+(?:id|name)\s*=\s*(["'])([^"'<>\s]+)\1\s*></a>\s*""",
    re.IGNORECASE,
)
CODE_FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")
LIST_ITEM = re.compile(r"^ {0,3}(?:[-+*]|[0-9]{1,9}[.)])(?: {1,4}(?=\S)| |$)")

# Skip examples in the same way for heading, link and reachability checks.
# Inline code still contributes its visible text to a heading slug.
MD_LITERAL = re.compile(r"(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)|<!--.*?(?:-->|$)")


def resolve_main_repo_root(checkout_root: Path) -> Path | None:
    """Owning repository root of a checkout, from authoritative git metadata.

    A linked worktree's metadata names the main repository it belongs to; a
    main checkout is its own owning repository. Returns None when git cannot
    answer (no repository, no git binary): callers must fail closed rather
    than guess a workspace layout.
    """
    try:
        proc = subprocess.run(
            ["git", "-C", str(checkout_root), "rev-parse", "--git-common-dir"],
            capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.TimeoutExpired):
        return None
    if proc.returncode != 0:
        return None
    common = Path(proc.stdout.strip())
    if not common.is_absolute():
        common = checkout_root / common
    main_root = common.resolve().parent
    if not (main_root / ".git").exists():
        # Layouts this tool does not model (e.g. a submodule's
        # .git/modules/<name> admin dir): refuse instead of deriving a
        # wrong workspace root.
        return None
    return main_root


def _resolve_workspace_layout(
    checkout_root: Path,
    all_component_repos: tuple[str, ...],
) -> tuple[str, Path, dict[str, Path]]:
    """Resolve (owning_repo, root, repo_bases) from git metadata, failing closed."""
    main_root = resolve_main_repo_root(checkout_root)
    if main_root is None:
        sys.exit(
            f"documentation checker: cannot resolve the owning repository of {checkout_root} "
            "from git metadata; refusing to guess a workspace layout")
    owning = main_root.name
    if owning not in all_component_repos:
        sys.exit(
            f"documentation checker: owning repository '{owning}' is not a workspace "
            f"component (expected one of: {', '.join(all_component_repos)})")
    return owning, main_root.parent, {owning: checkout_root}


def _validate_family_manifest(value: object, where: str) -> None:
    if not isinstance(value, str):
        sys.exit(f"--manifest: {where} must be a string")
    if not value:
        return
    rel = Path(value)
    if rel.is_absolute() or len(rel.parts) < 2 or ".." in rel.parts:
        sys.exit(f"--manifest: {where} must be empty or workspace-logical (repo/path): {value}")


def load_manifest(path: Path) -> dict:
    try:
        with path.open("rb") as fh:
            data = tomllib.load(fh)
    except (OSError, ValueError) as error:
        sys.exit(f"--manifest: {error}")
    for section, key in _REQUIRED_KEYS:
        if section not in data:
            sys.exit(f"--manifest: missing required section [{section}]")
        if key not in data[section]:
            sys.exit(f"--manifest: missing required key [{section}].{key}")
    if "family_manifest" in data["canonical_names"]:
        _validate_family_manifest(
            data["canonical_names"]["family_manifest"],
            "[canonical_names].family_manifest")
    if "scopes" in data:
        if not isinstance(data["scopes"], dict):
            sys.exit("--manifest: [scopes] must be a table")
        for scope_name, scope_cfg in data["scopes"].items():
            if isinstance(scope_cfg, dict) and "family_manifest" in scope_cfg:
                _validate_family_manifest(
                    scope_cfg["family_manifest"],
                    f"[scopes.{scope_name}].family_manifest")
    if "workspace" in data:
        ws_cfg = data["workspace"]
        if not isinstance(ws_cfg, dict):
            sys.exit("--manifest: [workspace] must be a table")
        if "root_repo" in ws_cfg:
            root_repo_val = ws_cfg["root_repo"]
            if (not isinstance(root_repo_val, str) or not root_repo_val
                    or "/" in root_repo_val or "\\" in root_repo_val
                    or ".." in root_repo_val):
                sys.exit(
                    "--manifest: [workspace].root_repo must be a non-empty repo name "
                    f"with no '/' or '..': {root_repo_val!r}")
    if "mounts" in data:
        mounts = data["mounts"]
        if not isinstance(mounts, dict) or set(mounts) != {"links"}:
            sys.exit("--manifest: [mounts] must contain only links")
        if not isinstance(mounts["links"], list):
            sys.exit("--manifest: [mounts].links must be a list of tables")
        seen = {"path": set(), "source": set()}
        for link in mounts["links"]:
            if not isinstance(link, dict) or set(link) != {"path", "source"}:
                sys.exit("--manifest: each mount must contain exactly path and source")
            for key in ("path", "source"):
                value = link[key]
                if not isinstance(value, str):
                    sys.exit(f"--manifest: mount {key} must be a string")
                rel = Path(value)
                if rel.is_absolute() or len(rel.parts) < 2 or ".." in rel.parts:
                    sys.exit(f"--manifest: mount {key} must be workspace-logical (repo/path): {value}")
                if rel in seen[key]:
                    sys.exit(f"--manifest: duplicate mount {key}: {value}")
                nested = [other for other in seen[key] if rel in other.parents or other in rel.parents]
                if nested:
                    sys.exit(f"--manifest: mount {key} {value} is nested with {nested[0]}")
                seen[key].add(rel)
    return data


def _compile_stale_patterns(tokens: tuple[str, ...] | list[str]) -> tuple[re.Pattern[str], ...]:
    patterns = []
    for tok in tokens:
        if tok == "xcvr-<class>.ko":
            patterns.append(re.compile(r"(?<![\w-])xcvr-[a-z0-9_-]+\.ko(?!\w)", re.I))
        else:
            patterns.append(re.compile(r"(?<![A-Za-z0-9])" + re.escape(tok), re.I))
    return tuple(patterns)


@dataclass(frozen=True)
class DocContext:
    """Explicit, immutable configuration and workspace layout for a validation run."""

    checkout_root: Path = TOOL_REPO_ROOT
    root: Path = TOOL_REPO_ROOT.parent
    owning_repo: str = ""
    repo_bases: dict[str, Path] = field(default_factory=dict)
    manifest_path: Path | None = None
    manifest: dict = field(default_factory=dict)
    default_repos: tuple[str, ...] = ()
    all_component_repos: tuple[str, ...] = ()
    root_repo: str = ""
    archive_parts: frozenset[str] = frozenset()
    active_scope: str = "workspace"
    active_repos: tuple[str, ...] = ()
    active_personas: dict | None = None
    active_family_manifest: str = ""
    entry_points: tuple[Path, ...] = ()
    current_doc_prefixes: tuple[Path, ...] = ()
    stale_tokens: tuple[str, ...] = ()
    stale_patterns: tuple[re.Pattern[str], ...] = ()
    _stale_patterns_tokens: tuple[str, ...] = field(default=(), repr=False, compare=False)
    nav_budget_default: int = 140
    nav_budget_overrides: dict[str, int] = field(default_factory=dict)
    reach_exempt_prefixes: tuple[Path, ...] = ()
    snapshot_prefixes: tuple[Path, ...] = ()

    def __post_init__(self) -> None:
        if not isinstance(self.entry_points, tuple):
            object.__setattr__(self, "entry_points", tuple(self.entry_points))
        if not isinstance(self.current_doc_prefixes, tuple):
            object.__setattr__(self, "current_doc_prefixes", tuple(self.current_doc_prefixes))
        if not isinstance(self.reach_exempt_prefixes, tuple):
            object.__setattr__(self, "reach_exempt_prefixes", tuple(self.reach_exempt_prefixes))
        if not isinstance(self.snapshot_prefixes, tuple):
            object.__setattr__(self, "snapshot_prefixes", tuple(self.snapshot_prefixes))
        if not isinstance(self.stale_tokens, tuple):
            object.__setattr__(self, "stale_tokens", tuple(self.stale_tokens))
        if not isinstance(self.archive_parts, frozenset):
            object.__setattr__(self, "archive_parts", frozenset(self.archive_parts))
        if self._stale_patterns_tokens != self.stale_tokens or (
            self.stale_tokens and not self.stale_patterns
        ):
            object.__setattr__(self, "stale_patterns", _compile_stale_patterns(self.stale_tokens))
            object.__setattr__(self, "_stale_patterns_tokens", self.stale_tokens)

    def replace(self, **changes) -> DocContext:
        """Return a copy of this context with the specified fields replaced."""
        return dataclasses.replace(self, **changes)

    def with_scope(self, scope: str) -> DocContext:
        """Return a new context configured for `[scopes.<scope>]` in `self.manifest`."""
        scopes = self.manifest.get("scopes", {})
        if scope not in scopes:
            sys.exit(
                f"--manifest: unknown scope '{scope}' "
                f"(defined: {', '.join(sorted(scopes)) or 'none'})")
        cfg = scopes[scope]
        return self.replace(
            active_scope=scope,
            active_repos=tuple(cfg.get("repos", self.default_repos)),
            active_personas=cfg.get("personas"),
            active_family_manifest=cfg.get(
                "family_manifest",
                self.manifest["canonical_names"].get("family_manifest", "")),
            entry_points=tuple(Path(p) for p in cfg.get(
                "entry_points", self.manifest["entry_points"]["required"])),
            current_doc_prefixes=tuple(Path(p) for p in cfg.get(
                "current_doc_prefixes", self.manifest["current_doc_prefixes"]["prefixes"])),
            reach_exempt_prefixes=tuple(Path(p) for p in cfg.get(
                "reachability_exempt_prefixes",
                self.manifest.get("reachability", {}).get("exempt_prefixes", []))),
        )

    @classmethod
    def from_manifest(
        cls,
        path: Path,
        scope: str = "workspace",
        *,
        checkout_root: Path | None = None,
    ) -> DocContext:
        """Load manifest, resolve owning git workspace layout, and select `scope`."""
        manifest = load_manifest(path)
        default_repos = tuple(manifest["scopes"]["workspace"]["repos"])
        all_component_repos = tuple(manifest.get("workspace", {}).get("repos", default_repos))
        root_repo = manifest.get("workspace", {}).get("root_repo", "")
        archive_parts = frozenset(manifest.get("workspace", {}).get("archive_parts", []))
        stale_tokens = tuple(manifest["canonical_names"]["superseded"])
        nav_budget_default = manifest["nav_budgets"]["default"]
        nav_budget_overrides = dict(manifest["nav_budgets"].get("overrides", {}))
        snapshot_prefixes = tuple(
            Path(p) for p in manifest.get("snapshots", {}).get("prefixes", [])
        )
        checkout = TOOL_REPO_ROOT if checkout_root is None else checkout_root
        owning, root, repo_bases = _resolve_workspace_layout(checkout, all_component_repos)
        base = cls(
            checkout_root=checkout,
            root=root,
            owning_repo=owning,
            repo_bases=repo_bases,
            manifest_path=path,
            manifest=manifest,
            default_repos=default_repos,
            all_component_repos=all_component_repos,
            root_repo=root_repo,
            archive_parts=archive_parts,
            stale_tokens=stale_tokens,
            nav_budget_default=nav_budget_default,
            nav_budget_overrides=nav_budget_overrides,
            snapshot_prefixes=snapshot_prefixes,
        )
        return base.with_scope(scope)


load_context = DocContext.from_manifest

# Single default context used only when callers invoke legacy module-level
# helpers without passing an explicit `DocContext` (e.g. external manifest
# tests calling `initialize()` and reading `MANIFEST`). `main()` builds and
# threads a local `DocContext` and never mutates `_DEFAULT_CONTEXT`.
_DEFAULT_CONTEXT: DocContext = DocContext()

_LEGACY_ATTR_MAP = {
    "CHECKOUT_ROOT": "checkout_root",
    "ROOT": "root",
    "OWNING_REPO": "owning_repo",
    "REPO_BASES": "repo_bases",
    "MANIFEST_PATH": "manifest_path",
    "MANIFEST": "manifest",
    "DEFAULT_REPOS": "default_repos",
    "ALL_COMPONENT_REPOS": "all_component_repos",
    "ROOT_REPO": "root_repo",
    "ARCHIVE_PARTS": "archive_parts",
    "ACTIVE_SCOPE": "active_scope",
    "ACTIVE_REPOS": "active_repos",
    "ACTIVE_PERSONAS": "active_personas",
    "ACTIVE_FAMILY_MANIFEST": "active_family_manifest",
    "ENTRY_POINTS": "entry_points",
    "CURRENT_DOC_PREFIXES": "current_doc_prefixes",
    "STALE_TOKENS": "stale_tokens",
    "STALE_PATTERNS": "stale_patterns",
    "NAV_BUDGET_DEFAULT": "nav_budget_default",
    "NAV_BUDGET_OVERRIDES": "nav_budget_overrides",
    "REACH_EXEMPT_PREFIXES": "reach_exempt_prefixes",
    "SNAPSHOT_PREFIXES": "snapshot_prefixes",
}


def __getattr__(name: str):
    field_name = _LEGACY_ATTR_MAP.get(name)
    if field_name is not None:
        value = getattr(_DEFAULT_CONTEXT, field_name)
        if name == "ENTRY_POINTS":
            return list(value)
        if name == "ARCHIVE_PARTS":
            return set(value)
        return value
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def _ctx(ctx: DocContext | None) -> DocContext:
    return _DEFAULT_CONTEXT if ctx is None else ctx


def initialize(path: Path, *, checkout_root: Path | None = None) -> DocContext:
    """Load manifest into the default context (compatibility entrypoint) and return it."""
    global _DEFAULT_CONTEXT
    ctx = DocContext.from_manifest(path, scope="workspace", checkout_root=checkout_root)
    _DEFAULT_CONTEXT = ctx
    return ctx


def configure_scope(scope: str, ctx: DocContext | None = None) -> DocContext:
    """Return a context configured for `scope`; updates default context when `ctx is None`."""
    global _DEFAULT_CONTEXT
    if ctx is not None:
        return ctx.with_scope(scope)
    _DEFAULT_CONTEXT = _DEFAULT_CONTEXT.with_scope(scope)
    return _DEFAULT_CONTEXT


@dataclass(frozen=True)
class Problem:
    path: Path
    line: int
    message: str

    def render(self, ctx: DocContext | None = None) -> str:
        return f"{_logical(self.path, ctx)}:{self.line}: {self.message}"


def repo_root(repo: str, ctx: DocContext | None = None) -> Path:
    """Physical checkout for a workspace repo name.

    The repo under validation (the owning repo) resolves to this checkout —
    the linked worktree when run from one, the main checkout otherwise; the
    configured root repo resolves to ctx.root; every other repo resolves to its
    sibling checkout under the workspace root.
    """
    c = _ctx(ctx)
    if repo in c.repo_bases:
        return c.repo_bases[repo]
    if c.root_repo and repo == c.root_repo:
        return c.root
    return c.root / repo


def _repo_bases(ctx: DocContext) -> dict[str, Path]:
    bases = {repo: repo_root(repo, ctx) for repo in ctx.all_component_repos}
    if ctx.root_repo and ctx.root_repo not in bases:
        bases[ctx.root_repo] = repo_root(ctx.root_repo, ctx)
    bases.update(ctx.repo_bases)
    return bases


def _mounts(ctx: DocContext):
    """Declared positions and physical sources (never recursively remapped)."""
    bases = _repo_bases(ctx)
    for link in ctx.manifest.get("mounts", {}).get("links", []):
        position, source = Path(link["path"]), Path(link["source"])
        base = bases.get(source.parts[0])
        physical = base.joinpath(*source.parts[1:]) if base is not None else None
        yield position, source, physical


def _available_mounts(ctx: DocContext):
    return [(position, physical) for position, _source, physical in _mounts(ctx)
            if physical is not None and physical.exists()]


def _mounted_path(rel: Path, ctx: DocContext) -> Path | None:
    """Physical source for a logical mount position, or None if unavailable."""
    for position, physical in _available_mounts(ctx):
        if rel.is_relative_to(position):
            return physical / rel.relative_to(position)
    return None


def _locate(path: Path, ctx: DocContext | None = None) -> tuple[str, Path] | None:
    """Logical position of a physical path: (repo name, repo-relative path).

    None when the path is outside every mapped checkout; callers fall back to
    root-relative or physical handling, preserving pre-worktree behaviour.
    """
    c = _ctx(ctx)
    for position, source in _available_mounts(c):
        if path.is_relative_to(source):
            logical = position / path.relative_to(source)
            return logical.parts[0], Path(*logical.parts[1:])
    for repo, base in sorted(_repo_bases(c).items(),
                             key=lambda kv: len(kv[1].parts), reverse=True):
        try:
            rel = path.relative_to(base)
        except ValueError:
            continue
        return repo, rel
    return None


def _logical(path: Path, ctx: DocContext | None = None) -> Path:
    """Workspace-logical path (repo name first) for classification/display."""
    c = _ctx(ctx)
    loc = _locate(path, c)
    if loc is not None:
        return Path(loc[0], *loc[1].parts)
    try:
        return path.relative_to(c.root)
    except ValueError:
        return path


def workspace_path(rel: Path, ctx: DocContext | None = None) -> Path:
    """Physical path for a workspace-logical path (entry points, persona starts)."""
    c = _ctx(ctx)
    mounted = _mounted_path(rel, c)
    if mounted is not None:
        return mounted
    parts = rel.parts
    if parts and (parts[0] in c.all_component_repos or (c.root_repo and parts[0] == c.root_repo)):
        return repo_root(parts[0], c).joinpath(*parts[1:])
    return c.root / rel


def _resolve_local_target(path: Path, target: str, ctx: DocContext | None = None) -> Path:
    """Resolve a local relative link target against the workspace view.

    The source document's position is logical (repo + repo-relative path), so
    a target that climbs out of its repo lands in the sibling checkout of the
    workspace — a plain sibling for other repos, the selected worktree for
    the repo under validation. Targets that escape the workspace view fall
    back to plain filesystem resolution (pre-worktree behaviour).
    """
    c = _ctx(ctx)
    loc = _locate(path, c)
    if loc is not None:
        repo, rel = loc
        logical_dir = Path(repo, *rel.parts).parent
        joined = Path(os.path.normpath(str(logical_dir / target)))
        bases = _repo_bases(c)
        if (c.root_repo and len(joined.parts) >= 2 and joined.parts[0] == c.root_repo
                and joined.parts[1] in bases and joined.parts[1] != c.root_repo):
            joined = Path(*joined.parts[1:])
        if joined.parts and joined.parts[0] in bases:
            mounted = _mounted_path(joined, c)
            if mounted is not None:
                return mounted.resolve()
            return repo_root(joined.parts[0], c).joinpath(*joined.parts[1:]).resolve()
    return (path.parent / target).resolve()


def ignored(path: Path, ctx: DocContext | None = None) -> bool:
    c = _ctx(ctx)
    rel = _logical(path, c)
    return (any(part in EXCLUDE_PARTS for part in rel.parts)
            or any(rel == pre or pre in rel.parents for pre in c.snapshot_prefixes))


def _active_bases(ctx: DocContext) -> tuple[Path, ...]:
    return tuple(repo_root(repo, ctx) for repo in ctx.active_repos)


def _unreadable(path: Path, what: str, exc: OSError) -> Problem:
    detail = getattr(exc, "strerror", None) or exc.__class__.__name__
    return Problem(
        path, 0,
        f"unreadable {what} ({detail}): validation is inconclusive")


def is_doc_file(path: Path) -> bool:
    """Exclude a library-shaped .3 file only when it is actually an ELF."""
    if path.suffix not in DOC_SUFFIXES:
        return False
    if SHARED_LIBRARY_NAME.fullmatch(path.name):
        try:
            with path.open("rb") as stream:
                return stream.read(4) != b"\x7fELF"
        except OSError:
            pass  # Keep unreadable and dangling manuals for check_unreadable.
    return True


def _scan_doc_tree(base: Path, scandir, ctx: DocContext) -> tuple[list[Path], list[Problem]]:
    """Error-aware recursive scan of one checkout for documentation files.

    Returns the documents found and a finding for every in-scope directory (or
    entry) whose contents cannot be listed. A recursive glob is deliberately not
    used: pathlib silently skips directories it cannot read, which would drop
    their documents with no finding. One unreadable directory is a finding and
    never removes the rest of the repository (or the other repositories) from
    the scan.

    Directories named in EXCLUDE_PARTS are pruned explicitly: their contents are
    out of scope, so an unreadable excluded directory is not a finding. Pruning
    is by directory name inside the scanned checkout, so the selected worktree
    is never excluded by an ancestor `.worktrees` component of its own path.
    """
    files: list[Path] = []
    problems: list[Problem] = []
    is_root_repo = bool(ctx.root_repo and base.resolve() == repo_root(ctx.root_repo, ctx).resolve())
    stack = [base]
    while stack:
        directory = stack.pop()
        try:
            entries = scandir(directory)
            try:
                children = list(entries)
            finally:
                close = getattr(entries, "close", None)
                if close is not None:
                    close()
        except OSError as exc:
            problems.append(_unreadable(directory, "subtree", exc))
            continue
        for entry in children:
            path = directory / entry.name
            try:
                # Symlinked directories are not followed (matching the previous
                # recursive glob); symlinked documents are still collected.
                if entry.is_dir(follow_symlinks=False):
                    if is_root_repo:
                        if (directory == base
                                and (entry.name in ctx.all_component_repos or entry.name in ctx.active_repos)
                                and entry.name != ctx.root_repo):
                            continue
                        if (path / ".git").exists():
                            continue
                    if entry.name not in EXCLUDE_PARTS and not ignored(path, ctx):
                        stack.append(path)
                elif (entry.is_symlink() or entry.is_file()) and is_doc_file(path) and not ignored(path, ctx):
                    files.append(path)
            except OSError as exc:
                problems.append(_unreadable(path, "entry", exc))
    problems.sort(key=lambda problem: str(problem.path))
    return files, problems


def doc_files(scandir=os.scandir, ctx: DocContext | None = None) -> tuple[list[Path], list[Problem]]:
    """Documents in scope, plus findings for unreadable in-scope subtrees.

    `scandir` is injectable so traversal failures can be exercised
    deterministically without depending on permission bits.
    """
    c = _ctx(ctx)
    files: list[Path] = []
    problems: list[Problem] = []
    for base in _active_bases(c):
        if not base.exists():
            continue  # reported as a missing repo root by check_repo_roots()
        found, failures = _scan_doc_tree(base, scandir, c)
        files.extend(found)
        problems.extend(failures)
    for position, source, physical in _mounts(c):
        if position.parts[0] not in c.active_repos and source.parts[0] not in c.active_repos:
            continue
        if physical is None or not physical.exists():
            problems.append(Problem(
                physical if physical is not None else c.root / source, 0,
                f"missing mount source: {source} (mount {position}): validation is inconclusive"))
        elif position.parts[0] in c.active_repos and source.parts[0] not in c.active_repos:
            # The material belongs to an active repository but is kept in an
            # inactive one: scan its source, which the walk above did not reach.
            if physical.is_dir():
                found, failures = _scan_doc_tree(physical, scandir, c)
                files.extend(found)
                problems.extend(failures)
            elif is_doc_file(physical):
                files.append(physical)
    sources = [source for _position, source in _available_mounts(c)]
    by_position: dict[Path, Path] = {}
    # Source paths sort first, so a library-side file symlink cannot duplicate
    # its source document or replace it as the graph's authoritative input.
    for path in sorted(files, key=lambda p: (
            not any(p.is_relative_to(source) for source in sources), str(p))):
        by_position.setdefault(_logical(path, c), path)
    return sorted(by_position.values()), problems


def is_evidence_index(path: Path, ctx: DocContext | None = None) -> bool:
    parts = _logical(path, ctx).parts
    return len(parts) == 3 and parts[1] == "evidence" and parts[2] == "INDEX.md"


def is_archive(path: Path, ctx: DocContext | None = None) -> bool:
    c = _ctx(ctx)
    if is_evidence_index(path, c):
        return False
    parts = _logical(path, c).parts
    if "evidence" in parts[1:]:
        return True
    return any(part in c.archive_parts for part in parts)


def is_current_doc(path: Path, ctx: DocContext | None = None) -> bool:
    c = _ctx(ctx)
    rel = _logical(path, c)
    if is_archive(path, c):
        return False
    return any(rel == prefix or prefix in rel.parents for prefix in c.current_doc_prefixes)


def target_is_external(target: str) -> bool:
    return bool(
        re.match(r"^[a-zA-Z][a-zA-Z0-9+.-]*:", target)
        or target.startswith("//")
    )


def resolve_external_workspace_link(
    path: Path,
    target: str,
    ctx: DocContext | None = None,
) -> Path | None:
    """Map GitHub OpenXCVR repo links to local sibling checkouts.

    Component repos often link to GitHub paths. During workspace validation,
    map known OpenXCVR repos back to local sibling checkouts when present.
    """
    c = _ctx(ctx)
    if c.active_scope != "workspace":
        return None
    raw = target.strip().strip("<>").split("#", 1)[0]
    match = re.match(
        r"https://github\.com/([^/]+)/([^/#?]+)(?:/(?:blob|tree)/([^/]+)/(.*))?/?$",
        raw,
        re.IGNORECASE,
    )
    if not match:
        return None
    org, repo, ref, rest = match.groups()
    repo = repo.removesuffix(".git")
    if org.lower() != "openxcvr":
        return None
    repo = c.manifest.get("workspace", {}).get("aliases", {}).get(repo, repo)
    if repo in c.all_component_repos or (c.root_repo and repo == c.root_repo):
        local = repo_root(repo, c)
    else:
        return None
    rel = Path(rest) if rest else Path("README.md")
    logical = Path(repo) / rel
    if any(logical == Path(link["path"]) or Path(link["path"]) in logical.parents
           for link in c.manifest.get("mounts", {}).get("links", [])):
        # Mounted material is linked into a checkout, never committed, so the
        # URL names nothing on GitHub: report it whether or not this checkout
        # holds the link. (No path under the null device exists.)
        return Path(os.devnull) / "unpublished-mount" / logical
    if ref and re.fullmatch(r"[0-9a-f]{7,40}", ref, re.IGNORECASE):
        # Commit-pinned permalinks point to historical revisions, not current checkout trees.
        return None
    return (local / rel).resolve()


def _split_target(target: str) -> tuple[str, str]:
    """Split a link destination into (unquoted path, raw fragment).

    Drops a quoted title and <> wrapping first, so a title never leaks into
    the fragment. An empty path with a fragment is a same-page link.
    """
    target = target.strip()
    if target.startswith("<") and ">" in target:
        target = target[1:].partition(">")[0]
    elif target:
        target = target.split(maxsplit=1)[0]
    path, _, frag = target.partition("#")
    return unquote(path), frag


def normalize_target(target: str) -> str:
    return _split_target(target)[0]


def resolve_markdown_link(
    path: Path,
    target: str,
    ctx: DocContext | None = None,
) -> Path | None:
    c = _ctx(ctx)
    external = resolve_external_workspace_link(path, target, c)
    if external is not None:
        return external
    target = normalize_target(target)
    if not target or target.startswith("#") or target_is_external(target):
        return None
    return _resolve_local_target(path, target, c)


def resolve_rst_doc(
    path: Path,
    target: str,
    ctx: DocContext | None = None,
) -> Path | None:
    if "<" in target and ">" in target:
        target = target.rsplit("<", 1)[1].rstrip(">")
    target = normalize_target(target)
    if not target or target.startswith("#") or target_is_external(target):
        return None
    candidate = _resolve_local_target(path, target, ctx)
    if candidate.suffix:
        return candidate
    return candidate.with_suffix(".rst")


def _ref_defs(text: str) -> dict[str, str]:
    """Return {lowercase_label: url} for all reference-style link definitions."""
    return {m.group(1).lower(): m.group(2) for m in MD_REF_DEF_RE.finditer(text)}


def _slugify(text: str) -> str:
    # Keep underscores to match GitHub's heading anchor algorithm.
    s = re.sub(r"[^a-z0-9\-_ ]", "", text.strip().lower())
    return s.replace(" ", "-")


def _markdown_lines(text: str, *, links: bool = False):
    """Yield one line per input line, preserving diagnostic line numbers."""
    def visible(match):
        nonlocal comment
        if match[1]:
            # Hide link markup, but keep distinct code-formatted reference
            # labels distinct (including [`name`][...]).
            return match[0].replace("[", " ") if links else match[0]
        comment = not match[0].endswith("-->")
        return ""

    fence = ""
    comment = paragraph = False
    columns = [0]  # Content columns of the open list items, outermost first.
    for line in text.splitlines():
        if comment:
            _, end, line = line.partition("-->")
            comment = not end
        if not line.strip():
            paragraph = False
            yield ""
            continue

        # Four spaces start code relative to the list content, not the page.
        # Blank lines end a paragraph but may leave its list item open.
        line = line.expandtabs(4)
        indent = len(line) - len(line.lstrip(" "))
        while indent < columns[-1]:
            columns.pop()
            fence = ""
        line = line[columns[-1]:]
        if not fence:
            while item := LIST_ITEM.match(line):
                columns.append(columns[-1] + item.end())
                line = line[item.end():]
                paragraph = False

        marker = CODE_FENCE.match(line)
        if fence:
            if marker and marker[1].startswith(fence) and not marker[2].strip():
                fence = ""
            yield ""
        elif marker:
            fence = marker[1]
            paragraph = False
            yield ""
        elif not paragraph and line.startswith("    "):
            yield ""
        else:
            # An indented code block cannot interrupt a paragraph.
            if "`" in line or "<!--" in line:
                line = MD_LITERAL.sub(visible, line)
            paragraph = bool(line.strip()) and not HEADING_RE.match(line.lstrip())
            yield line


def _link_text(path: Path) -> str:
    text = path.read_text(encoding="utf-8", errors="replace")
    if path.suffix == ".md":
        return "\n".join(_markdown_lines(text, links=True))
    return text


def _doc_anchors(path: Path) -> set[str]:
    """Collect heading slugs and explicit anchors, excluding code and comments."""
    out: set[str] = set()
    counts: dict[str, int] = {}
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        # Unreadable input is already a finding (check_unreadable); it must
        # not crash the run before findings are printed.
        return out
    for line in _markdown_lines(text):
        anchor = CUSTOM_ANCHOR.fullmatch(line)
        if anchor:
            out.add(anchor[2])
        m = HEADING_RE.match(line)
        if m:
            slug = _slugify(m.group(1))
            if slug in counts:
                counts[slug] += 1
                out.add(f"{slug}-{counts[slug]}")
            else:
                counts[slug] = 0
                out.add(slug)
    return out


def _outbound_local_links(path: Path, ctx: DocContext | None = None):
    """Yield (resolved_path_or_None, fragment) for local links (inline + reference-style)."""
    c = _ctx(ctx)
    try:
        text = _link_text(path)
    except OSError:
        # Unreadable input is already a finding (check_unreadable); traversal
        # must not crash before findings are printed.
        return
    defs = _ref_defs(text)
    raws = [m.group(1) for m in MD_LINK_RE.finditer(text)]
    raws += [defs.get((m.group(2) or m.group(1)).lower()) for m in MD_REF_USE_RE.finditer(text)]
    for raw in raws:
        if not raw:
            continue
        target, frag = _split_target(raw)
        resolved = resolve_markdown_link(path, raw, c)
        if resolved is None and not target and frag:
            # Same-page fragment (#heading): the source document is the target.
            resolved = path
        yield resolved, frag


def _reachable_from(starts: list[Path], ctx: DocContext | None = None) -> set[Path]:
    """DFS the local-link graph from the given start paths."""
    c = _ctx(ctx)
    seen: set[Path] = set()
    queue = [s.resolve() for s in starts if s.exists()]
    for q in queue:
        seen.add(q)
    while queue:
        node = queue.pop()
        if node.suffix not in DOC_SUFFIXES or not node.exists():
            continue
        if is_archive(node, c):
            continue
        for resolved, _frag in _outbound_local_links(node, c):
            if resolved and resolved not in seen and resolved.exists():
                seen.add(resolved)
                queue.append(resolved)
    return seen


def check_links(files: list[Path], ctx: DocContext | None = None) -> list[Problem]:
    c = _ctx(ctx)
    problems: list[Problem] = []
    for path in files:
        if is_archive(path, c):
            continue
        text = _link_text(path)
        defs = _ref_defs(text)
        for line_no, line in enumerate(text.splitlines(), 1):
            for match in MD_LINK_RE.finditer(line):
                resolved = resolve_markdown_link(path, match.group(1), c)
                if resolved and resolved.suffix.lower() == ".pdf":
                    continue
                if resolved and not resolved.exists():
                    problems.append(Problem(path, line_no, f"broken Markdown link: {match.group(1)}"))
            for match in MD_REF_USE_RE.finditer(line):
                label = (match.group(2) or match.group(1)).lower()
                raw = defs.get(label)
                if raw:
                    resolved = resolve_markdown_link(path, raw, c)
                    if resolved and resolved.suffix.lower() == ".pdf":
                        continue
                    if resolved and not resolved.exists():
                        problems.append(Problem(path, line_no, f"broken reference link [{label}]: {raw}"))
            # RST roles are executable links only in reStructuredText: the
            # documented format contract gives :doc:/:ref: meaning in RST
            # (the Sphinx build configures source_suffix = '.rst'), so
            # role-shaped text in ordinary Markdown (.md/.3) is inert prose,
            # never a link to resolve.
            if path.suffix == ".rst":
                for regex, kind in ((RST_DOC_RE, "RST doc link"), (RST_REF_RE, "RST ref")):
                    for match in regex.finditer(line):
                        resolved = resolve_rst_doc(path, match.group(1), c)
                        if resolved and not resolved.exists() and kind == "RST doc link":
                            problems.append(Problem(path, line_no, f"broken {kind}: {match.group(1)}"))
    return problems


def check_name_drift(files: list[Path], ctx: DocContext | None = None) -> list[Problem]:
    """Superseded names in current docs are flagged unless inside a historical fence.

    Markdown: <!-- historical: begin --> ... <!-- historical: end -->
    RST:      .. historical::  ... .. end-historical::

    Block-scoped, not word-on-line. Tokens on the RST directive line are still
    flagged. Unclosed Markdown fences are reported as an error.
    """
    c = _ctx(ctx)
    patterns = c.stale_patterns
    problems: list[Problem] = []
    for path in files:
        if not is_current_doc(path, c):
            continue
        in_hist = False
        fence_open_line = 0
        raw_lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        for line_no, line in enumerate(raw_lines, 1):
            stripped = line.strip()

            # Markdown fence begin: enter fence; do NOT check tokens on this line.
            if stripped == HIST_BEGIN:
                in_hist = True
                fence_open_line = line_no
                continue

            # RST fence end.
            if stripped == RST_HIST_END:
                in_hist = False
                fence_open_line = 0
                continue

            # Markdown fence end.
            if stripped == HIST_END:
                in_hist = False
                fence_open_line = 0
                continue

            # RST fence begin: enter fence; fall through to token check
            # so that stale tokens ON the directive line are still flagged.
            if stripped.startswith(RST_HIST_BEGIN):
                in_hist = True
                fence_open_line = line_no

            if in_hist and not stripped.startswith(RST_HIST_BEGIN):
                continue

            if any(pat.search(line) for pat in patterns):
                problems.append(Problem(
                    path, line_no,
                    "superseded name in current doc (wrap in <!-- historical: begin/end --> if intentional)"))

        if in_hist:
            problems.append(Problem(
                path, fence_open_line,
                "unclosed historical fence: <!-- historical: begin --> has no matching <!-- historical: end -->"))
    return problems


def check_entrypoints(ctx: DocContext | None = None) -> list[Problem]:
    c = _ctx(ctx)
    problems: list[Problem] = []
    for rel in c.entry_points:
        target = workspace_path(rel, c)
        if not target.exists():
            problems.append(Problem(target.parent, 0, f"missing entrypoint: {rel}"))
    return problems


def check_repo_roots(ctx: DocContext | None = None) -> list[Problem]:
    """Fail closed on scope repos whose checkout is missing or unreadable:
    a silently skipped repo would pass with a subset of the workspace."""
    c = _ctx(ctx)
    problems: list[Problem] = []
    for repo in c.active_repos:
        base = repo_root(repo, c)
        if not base.exists():
            problems.append(Problem(base, 0, f"missing repo root: {repo} (expected at {base})"))
            continue
        try:
            next(base.iterdir())
        except StopIteration:
            continue  # exists and is listable; merely empty
        except OSError as exc:
            problems.append(Problem(base, 0, f"unreadable repo root: {repo} ({exc})"))
    return problems


def check_unreadable(files: list[Path]) -> list[Problem]:
    """Fail closed on documents that cannot be read: an unreadable input is
    inconclusive, never clean."""
    problems: list[Problem] = []
    for path in files:
        try:
            path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as exc:
            detail = getattr(exc, "strerror", None) or exc.__class__.__name__
            problems.append(Problem(
                path, 0, f"unreadable document ({detail}): validation is inconclusive"))
    return problems


def check_nav_size(ctx: DocContext | None = None) -> list[Problem]:
    c = _ctx(ctx)
    problems: list[Problem] = []
    for rel in c.entry_points:
        path = workspace_path(rel, c)
        if not path.exists():
            continue
        budget = c.nav_budget_overrides.get(str(rel), c.nav_budget_default)
        try:
            n = len(path.read_text(encoding="utf-8", errors="replace").splitlines())
        except OSError:
            continue  # already reported by check_unreadable
        if n > budget:
            problems.append(Problem(path, 0, f"exceeds nav size budget: {n} > {budget} lines"))
    return problems


def check_self_location(ctx: DocContext | None = None) -> list[Problem]:
    """Entry docs must answer what/who/where-next in the first 20 non-blank lines:
    a title, a prose purpose line, and at least one outbound local doc link
    (inline, reference-style, or RST :doc:`)."""
    c = _ctx(ctx)
    problems: list[Problem] = []
    for rel in c.entry_points:
        path = workspace_path(rel, c)
        if not path.exists():
            continue
        try:
            full_text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue  # already reported by check_unreadable
        lines = [ln for ln in full_text.splitlines() if ln.strip()][:20]
        blob = "\n".join(lines)
        defs = _ref_defs(full_text)
        is_rst = path.suffix == ".rst"
        has_title = any(ln.startswith("# ") for ln in lines) or (
            is_rst and any(RST_TITLE_RE.match(ln) for ln in lines))
        has_prose = any(
            ln.strip() and not ln.startswith(("#", "=", "-", "|", "```", ".. ", ":"))
            for ln in lines)
        has_inline_link = bool(MD_LINK_RE.search(blob))
        has_ref_link = any(
            (m.group(2) or m.group(1)).lower() in defs
            for m in MD_REF_USE_RE.finditer(blob))
        has_link = has_inline_link or has_ref_link or (":doc:`" in blob)
        missing = [n for n, ok in (("title", has_title), ("purpose", has_prose), ("next-hop", has_link)) if not ok]
        if missing:
            problems.append(Problem(
                path, 0, f"self-location: entry doc missing {', '.join(missing)} in first 20 lines"))
    return problems


def _reach_exempt(path: Path, ctx: DocContext) -> bool:
    rel = _logical(path, ctx)
    return any(rel == pre or pre in rel.parents for pre in ctx.reach_exempt_prefixes)


def check_reachability(files: list[Path], ctx: DocContext | None = None) -> list[Problem]:
    c = _ctx(ctx)
    current = {p.resolve() for p in files if is_current_doc(p, c) and not _reach_exempt(p, c)}
    seen = _reachable_from([workspace_path(e, c) for e in c.entry_points], c)
    orphans = sorted(current - seen)
    return [Problem(p, 0, "orphan: not reachable from any entry point") for p in orphans]


def check_anchors(files: list[Path], ctx: DocContext | None = None) -> list[Problem]:
    c = _ctx(ctx)
    problems: list[Problem] = []
    anchor_cache: dict[Path, set[str]] = {}
    for path in files:
        if is_archive(path, c):
            continue
        for resolved, frag in _outbound_local_links(path, c):
            if not resolved or not frag or not resolved.exists():
                continue
            # RST anchor resolution uses a different model; skip non-.md targets.
            if resolved.suffix.lower() != ".md":
                continue
            if resolved not in anchor_cache:
                anchor_cache[resolved] = _doc_anchors(resolved)
            if unquote(frag) not in anchor_cache[resolved]:
                problems.append(Problem(path, 0, f"dangling anchor: {resolved.name}#{frag}"))
    return problems


def check_personas(ctx: DocContext | None = None) -> list[Problem]:
    """For each persona, BFS from its start doc and require every expected
    next-hop target to be reachable along that persona's own path (C4)."""
    c = _ctx(ctx)
    problems: list[Problem] = []
    routes = c.active_personas if c.active_personas is not None else c.manifest.get("personas", {})
    for name, route in routes.items():
        start = workspace_path(Path(route["start"]), c)
        if not start.exists():
            problems.append(Problem(start, 0, f"persona '{name}': start doc missing"))
            continue
        reachable = _reachable_from([start], c)
        for target in route.get("expect", []):
            tgt = workspace_path(Path(target), c).resolve()
            if tgt not in reachable:
                problems.append(Problem(
                    start, 0, f"persona '{name}': {target} not reachable from {route['start']}"))
    return problems


def check_retired_name_parity(ctx: DocContext | None = None) -> list[Problem]:
    """Fail closed if [canonical_names].superseded disagrees with family.toml [names.retired]."""
    c = _ctx(ctx)
    if not c.active_family_manifest:
        return []
    target_path = workspace_path(Path(c.active_family_manifest), c)
    try:
        with target_path.open("rb") as fh:
            data = tomllib.load(fh)
    except (OSError, ValueError) as exc:
        return [Problem(
            target_path, 0,
            f"cannot read family manifest {c.active_family_manifest}: {exc}")]
    names = data.get("names")
    if not isinstance(names, dict) or not isinstance(names.get("retired"), dict):
        return [Problem(
            target_path, 0,
            f"missing [names.retired] table in {c.active_family_manifest}")]
    family_retired = names["retired"]
    validator_set = set(c.stale_tokens)
    family_set = set(family_retired)
    if validator_set != family_set:
        validator_only = ", ".join(sorted(validator_set - family_set)) or "none"
        family_only = ", ".join(sorted(family_set - validator_set)) or "none"
        manifest = c.manifest_path if c.manifest_path is not None else target_path
        return [Problem(
            manifest, 0,
            f"retired name list differs from {c.active_family_manifest}: "
            f"validator-only={validator_only}; family-only={family_only}")]
    return []


def _scope_flag(ctx: DocContext) -> str:
    """The selector that reproduces this run, for the generated header."""
    if ctx.active_scope in ("project", "workspace"):
        return f"--{ctx.active_scope}"
    return f"--scope {ctx.active_scope}"


def _manifest_display_path(ctx: DocContext) -> str:
    manifest_path = ctx.manifest_path
    if manifest_path is None:
        return ""
    if manifest_path.is_relative_to(TOOL_REPO_ROOT):
        return f"openxcvr-lib/{manifest_path.relative_to(TOOL_REPO_ROOT)}"
    loc = _locate(manifest_path, ctx)
    if loc is not None:
        return str(Path(loc[0], *loc[1].parts))
    if manifest_path.is_relative_to(ctx.root):
        return str(manifest_path.relative_to(ctx.root))
    return manifest_path.name


def inventory(
    files,
    name_probs,
    orphan_probs,
    anchor_probs,
    link_probs,
    ctx: DocContext | None = None,
) -> str:
    c = _ctx(ctx)
    scope_flag = _scope_flag(c)
    lines = [
        "# Documentation Inventory",
        "",
        f"Generated by `openxcvr-lib/tools/{Path(__file__).name} {scope_flag} --write-inventory`.",
        "Signal only — counts, entry points (single source), and health. The full",
        "file list is intentionally omitted; run the validator to enumerate docs.",
        "",
        "## Counts",
        "",
    ]
    for repo in c.active_repos:
        base = repo_root(repo, c)
        count = sum(
            1 for path in files
            if ((loc := _locate(path, c)) is not None and loc[0] == repo)
            or (loc is None and (path == base or base in path.parents))
        )
        lines.append(f"- `{repo}`: {count} documentation files")
    lines += ["", f"## Entry points (single source: {_manifest_display_path(c)})", ""]
    lines += [f"- `{p}`" for p in (str(e) for e in c.entry_points)]
    lines += [
        "",
        "## Health summary",
        "",
        f"- superseded names in current docs: {len(name_probs)}",
        f"- broken links: {len(link_probs)}",
        f"- dangling anchors: {len(anchor_probs)}",
        f"- orphaned current docs: {len(orphan_probs)}",
        "",
    ]
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--all", action="store_true", help="alias for --workspace")
    parser.add_argument("--project", action="store_true", help="validate unified openxcvr project docs")
    parser.add_argument("--workspace", action="store_true", help="validate project docs plus local sibling checkouts")
    parser.add_argument("--scope", metavar="NAME",
                        help="validate the named [scopes.NAME] section of manifest")
    parser.add_argument("--write-inventory", action="store_true", help="refresh docs/inventory.md")
    parser.add_argument("--manifest", type=Path, help="Documentation configuration (default: the sole docs/*manifest.toml)")
    args = parser.parse_args(argv)
    manifests = sorted((TOOL_REPO_ROOT / "docs").glob("*manifest.toml"))
    if args.manifest is None and len(manifests) != 1:
        parser.error("--manifest is required when docs/ does not contain exactly one manifest")
    ctx = DocContext.from_manifest(args.manifest or manifests[0])

    selected = [args.all, args.project, args.workspace, args.scope is not None]
    if sum(bool(v) for v in selected) != 1:
        parser.error("pass exactly one of --all, --project, --workspace, or --scope")
    ctx = ctx.with_scope(args.scope if args.scope is not None
                         else ("project" if args.project else "workspace"))

    files, traversal_probs = doc_files(ctx=ctx)
    root_probs = check_repo_roots(ctx)
    read_probs = check_unreadable(files)
    if not files and not root_probs and not traversal_probs:
        root_probs = root_probs + [Problem(
            repo_root(ctx.active_repos[0], ctx), 0,
            "no documentation files found in scope: refusing to pass an empty validation")]
    inputs_complete = not bool(root_probs or traversal_probs or read_probs)
    # Unreadable inputs are already findings; do not also run content checks
    # that would crash on them.
    unreadable = {p.path for p in read_probs}
    checkable = [f for f in files if f not in unreadable]
    entry_probs = check_entrypoints(ctx)
    link_probs = check_links(checkable, ctx)
    name_probs = check_name_drift(checkable, ctx)
    size_probs = check_nav_size(ctx)
    selfloc_probs = check_self_location(ctx)
    orphan_probs = check_reachability(checkable, ctx)
    anchor_probs = check_anchors(checkable, ctx)
    persona_probs = check_personas(ctx)
    parity_probs = check_retired_name_parity(ctx) if ctx.active_family_manifest else []
    problems = (root_probs + traversal_probs + read_probs + entry_probs + link_probs
                + name_probs + size_probs + selfloc_probs + orphan_probs
                + anchor_probs + persona_probs + parity_probs)

    if args.write_inventory:
        inventory_rel = Path(
            ctx.manifest.get("inventory", {}).get("path", "openxcvr/docs/inventory.md"))
        inventory_path = workspace_path(inventory_rel, ctx)
        if inputs_complete:
            inventory_path.write_text(
                inventory(files, name_probs, orphan_probs, anchor_probs, link_probs, ctx),
                encoding="utf-8")
        else:
            print(
                f"refusing to refresh {inventory_rel}: inputs are incomplete (validation is inconclusive)",
                file=sys.stderr)

    if problems:
        for problem in problems:
            print(problem.render(ctx), file=sys.stderr)
        return 1

    print(f"OK: checked {len(files)} documentation files ({ctx.active_scope})")
    if args.write_inventory:
        print("OK: refreshed docs/inventory.md")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
