"""Inspect repository state and constrain the regeneration environment."""

from __future__ import annotations

import os
from pathlib import Path
import re
import stat
import subprocess
import tomllib

from .common import (
    _git, _git_entries, _json_bytes, absolute_path, checked_path, NeutralityError,
    relative_path, require, sha256,
)
from .scope import validate_rules


def _gitfile_target(path: Path) -> Path | None:
    """The resolved gitdir a `.git` gitfile names, or None if it is not one."""
    try:
        text = path.read_text(encoding='utf-8')
    except (OSError, UnicodeError):
        return None
    if not text.startswith('gitdir:'):
        return None
    target = text[len('gitdir:'):].strip()
    return (path.parent / target).resolve() if target else None


def _metadata_entries(repo: Path) -> set[str]:
    """Relative paths of this worktree's own Git metadata entry, if inside it.

    Derived from Git's reported admin/common locations, never from the basename:
    a `.git` entry elsewhere is an unadmitted topology, not a new exemption. An
    unexpected `.git` symlink to real metadata stays unexpected (no target-based
    exemption is conferred). Nothing here is ever read as source evidence.
    """
    repo = Path(repo)
    git_dir = Path(_git(repo, 'rev-parse', '--absolute-git-dir').decode().strip())
    common = Path(_git(repo, 'rev-parse', '--path-format=absolute', '--git-common-dir')
                  .decode().strip())
    resolved = git_dir.resolve()
    admitted = set()
    for path in (git_dir, common):
        if path.is_relative_to(repo):
            admitted.add(path.relative_to(repo).as_posix())
    root = repo / '.git'
    try:
        mode = root.lstat().st_mode
    except FileNotFoundError:
        mode = None
    if mode is not None and stat.S_ISDIR(mode) and root.resolve() == resolved:
        admitted.add('.git')
    elif mode is not None and stat.S_ISREG(mode) and _gitfile_target(root) == resolved:
        admitted.add('.git')
    return admitted


def _working_files(repo: Path, excluded: list[Path], errors: dict | None = None) -> dict:
    """Whole repo state; recovery can collect undecidable paths without aborting."""
    result = {}
    metadata = _metadata_entries(repo)

    def failed(path: Path, error: Exception) -> None:
        if errors is None:
            raise error
        errors[path.relative_to(repo).as_posix()] = str(error)

    def unexpected_metadata(path: Path) -> None:
        # Never read, hash or descend into an unadmitted metadata entry: the
        # object is ambiguous, so it is left untouched and refused.
        failed(path, NeutralityError('unexpected .git entry (unadmitted metadata): '
                                     + path.relative_to(repo).as_posix()))

    def skip(name: str, path: Path) -> bool:
        """True when this walker entry must not be inspected further."""
        # Git's reported admin/common location is excluded whatever its
        # basename (e.g. `--separate-git-dir=<repo>/admin`); only a `.git`
        # entry that is not that location is unexpected.
        if path.relative_to(repo).as_posix() in metadata:
            return True
        if name != '.git':
            return any(path.is_relative_to(x) for x in excluded)
        unexpected_metadata(path)
        return True

    def walk_error(error: OSError) -> None:
        failed(Path(error.filename), error)

    for directory, dirs, files in os.walk(repo, followlinks=False, onerror=walk_error):
        parent = Path(directory)
        dirs[:] = [name for name in dirs if not skip(name, parent / name)]
        for name in list(dirs):
            path = parent / name
            try:
                if stat.S_ISLNK(path.lstat().st_mode):
                    files.append(name)
                    dirs.remove(name)
            except OSError as error:
                dirs.remove(name)
                failed(path, error)
        for name in files:
            path = parent / name
            if skip(name, path):
                continue
            relative = path.relative_to(repo).as_posix()
            try:
                info = path.lstat()
                mode = info.st_mode
                require(stat.S_ISREG(mode) or stat.S_ISLNK(mode),
                        f"nonregular repository source: {relative}")
                # C10: recovery unlinks and recreates a clobbered path, so a
                # hard-link alias would keep the generator's bytes. The strict
                # (pre-launch) snapshot refuses; the post-generation one, which
                # collects errors, must not turn a path into an unrecovered one.
                require(errors is not None or not stat.S_ISREG(mode) or info.st_nlink == 1,
                        f"multiply linked repository source: {relative}")
                result[relative] = {'kind': 'symlink' if stat.S_ISLNK(mode) else 'file',
                                    'mode': stat.S_IMODE(mode),
                                    'sha256': sha256(os.readlink(path).encode() if stat.S_ISLNK(mode)
                                                     else path.read_bytes())}
            except (NeutralityError, OSError, UnicodeError) as error:
                failed(path, error)
    return result


def _git_executable_modes(repo: Path, revision: str, rules: list[dict]) -> dict:
    """Git's executable bit for every generated file at a revision.

    Independent of the byte-only generated manifest, which keeps its schema: a
    receipt or accepted binding must not be issued when the generated bytes
    match but the executable mode does not.
    """
    modes = {}
    for path, (mode, kind, _) in _git_entries(Path(repo), revision).items():
        if not any(path == rule['root'] or path.startswith(rule['root'] + '/')
                   for rule in rules):
            continue
        require(mode in ('100644', '100755') and kind == 'blob',
                f'symlink/non-file generated git object: {path}')
        modes[path] = mode == '100755'
    return modes


def _worktree_executable_modes(repo: Path, rules: list[dict]) -> dict:
    """The same generated file set's executable bits in the current tree."""
    repo = Path(repo).resolve(strict=True)
    validate_rules(rules)
    modes = {}

    def visit(path: Path) -> None:
        mode = path.lstat().st_mode
        relative = path.relative_to(repo).as_posix()
        relative_path(relative)
        if stat.S_ISREG(mode):
            modes[relative] = _git_executable(mode)
        elif stat.S_ISDIR(mode):
            for child in sorted(path.iterdir()):
                visit(child)
        else:
            raise NeutralityError(f'symlink/non-regular generated output: {relative}')

    for rule in rules:
        path = checked_path(repo, rule['root'])
        if path.exists():
            if not path.is_dir():
                raise NeutralityError(f'generated root is not a directory: {rule["root"]}')
            visit(path)
    return modes


def _require_executable_modes(repo: Path, revision: str, rules: list[dict], label: str) -> None:
    """Refuse generated bytes that match while the executable mode does not.

    Applied wherever a generated tree is required to reproduce a committed
    revision exactly: task/prelaunch admission and finish admission. The
    historical accepted-code binding refuses the same drift through
    _git_executable_modes. Regeneration-induced drift is caught separately
    (before/after each generation), because the comparison base there is the
    state the regeneration started from rather than a back-to-back mode map.
    """
    expected = _git_executable_modes(repo, revision, rules)
    actual = _worktree_executable_modes(repo, rules)
    require(set(expected) == set(actual),
            f'{label}: generated file set differs from {revision}')
    for path in sorted(expected):
        require(expected[path] == actual[path],
                f'{label}: generated executable mode differs: {path}')


def _mode_drift(before: dict, after: dict, rules: list[dict]) -> list[str]:
    """Executable-mode changes a single regeneration introduced itself.

    Restricted to paths present in both states, because the nine-file exercise
    legitimately removes generated files and lets the generator recreate them.
    _exercise_nine is the caller that owns those paths: it compares the
    recreated modes against the pre-removal modes it captured before deletion.
    """
    drift = []
    for path in sorted(set(before) & set(after)):
        if not _in_domain(path, rules):
            continue
        old, new = before[path], after[path]
        if old['kind'] != 'file' or new['kind'] != 'file':
            continue
        if _git_executable(old['mode']) != _git_executable(new['mode']):
            drift.append(f'regeneration changed the generated executable mode: {path}')
    return drift


def _git_file_state(repo: Path, mode: str, oid: str) -> dict:
    require(mode in ('100644', '100755', '120000'), 'unsupported git file mode')
    return dict(kind='symlink' if mode == '120000' else 'file',
                mode={'100644': 0o644, '100755': 0o755, '120000': 0o777}[mode],
                sha256=sha256(_git(repo, 'cat-file', 'blob', oid)))


def _git_executable(mode: int) -> bool:
    """Git's regular-file executable test: the owner-execute bit decides.

    `ce_permissions` maps an owner-execute bit to 100755 and everything else to
    100644, so group/other execute bits are not executable modes to Git. The
    group-only and other-only forms are still permission differences the current
    byte comparison permits; they simply do not make a file executable.
    """
    return bool(mode & 0o100)


def _code_delta(repo: Path, base: str, working: dict) -> list[dict]:
    before = {}
    for path, (mode, kind, oid) in _git_entries(repo, base).items():
        require(kind == 'blob' and mode in ('100644', '100755', '120000'),
                f"unsupported code delta object: {path}")
        before[path] = _git_file_state(repo, mode, oid)
    result = []
    for path in sorted(set(before) | set(working)):
        old, new = before.get(path), working.get(path)
        if new is not None:
            # Git records executable/non-executable, not group-write bits, and
            # the owner-execute bit is decisive.
            new = dict(new, mode=0o777 if new['kind'] == 'symlink' else
                       (0o755 if _git_executable(new['mode']) else 0o644))
        if old != new:
            result.append(dict(path=path,
                before_sha256=old['sha256'] if old else None,
                after_sha256=new['sha256'] if new else None,
                before_kind=old['kind'] if old else None, after_kind=new['kind'] if new else None,
                before_mode=old['mode'] if old else None, after_mode=new['mode'] if new else None))
    return result


# C5: every child launched for generation or Cargo probing gets an environment
# built from this allowlist, never the caller's environment minus exclusions;
# a caller hook (BASH_ENV/ENV, an exported `BASH_FUNC_cargo%%`, a rustc
# wrapper) could otherwise reproduce the expected bytes while acting outside
# the snapshot. Add a name only with a measured need recorded beside it.
_LAUNCH_ENVIRONMENT = (
    'PATH',  # resolves cargo/rustc/rustfmt/linker/bash (the tests' fake cargo too)
    'HOME', 'TMPDIR',  # Cargo/rustup home default; scratch stays in the owned prefix
    'LANG', 'LC_ALL', 'LC_CTYPE',  # locale-dependent tool output stays identical to the caller's
    # Toolchain selection: a relocated or pinned toolchain resolves exactly as
    # it does for the caller; dropping these could select another default.
    'CARGO_HOME', 'RUSTUP_HOME', 'RUSTUP_TOOLCHAIN',
)
# Diagnostic only (the allowlist is the protection): documented compiler,
# wrapper, flag and linker overrides refuse instead of being silently dropped.
_LAUNCH_OVERRIDES = frozenset(('RUSTC', 'RUSTDOC', 'RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER',
                               'RUSTFLAGS', 'RUSTDOCFLAGS', 'CARGO_ENCODED_RUSTFLAGS',
                               'CARGO_ENCODED_RUSTDOCFLAGS'))
_LAUNCH_TARGET_OVERRIDE = re.compile(r'CARGO_TARGET_.+_(?:LINKER|RUNNER|RUSTFLAGS)')


def _launch_overrides(environ) -> list[str]:
    """The names in `environ` the launch guard refuses, sorted."""
    return sorted(k for k in environ
                  if k in _LAUNCH_OVERRIDES or _LAUNCH_TARGET_OVERRIDE.fullmatch(k)
                  or (k.startswith('CARGO_BUILD_') and k != 'CARGO_BUILD_TARGET_DIR'))


def _refuse_launch_overrides() -> None:
    """Refuse a caller compiler, wrapper, flag or linker override.

    Called explicitly at the start of every leased entry point, before any
    private acquisition, nine-file removal or generation, and again by the
    environment builder at each launch.
    """
    overrides = _launch_overrides(os.environ)
    require(not overrides, 'unsupported compiler/linker override in caller environment: '
            + ', '.join(overrides) + '; unset it for the helper run')


def _cargo_environment() -> dict:
    """The one launch environment for generation and Cargo probing.

    Not hermetic. Trusted, operator-controlled inputs this does not close:
    executables resolved through PATH (cargo, rustc, rustfmt, the linker,
    bash); Cargo configuration reachable from HOME/CARGO_HOME (for example
    `build.rustc-wrapper`) and the rustup toolchain they select; the
    repository's `.cargo/config.toml` and `rust-toolchain(.toml)`, which are
    build inputs owed to qualified source identity (follow-up 4235457051);
    and the environment of the helper's own `git` children (for example
    GIT_DIR, GIT_WORK_TREE, GIT_CONFIG_*), which report the Git metadata
    locations the snapshot excludes. The asymmetry is deliberate: an exported
    RUSTC_WRAPPER refuses, while `build.rustc-wrapper` under a passed
    CARGO_HOME is trusted, because preserving toolchain selection outweighs
    configuration routes this does not claim to close.
    Everything unlisted is dropped, including BASH_ENV/ENV, every BASH_FUNC_*
    entry, CARGO_TARGET_DIR and CARGO_BUILD_TARGET_DIR.
    """
    _refuse_launch_overrides()
    return {k: os.environ[k] for k in _LAUNCH_ENVIRONMENT if k in os.environ}


def _build_exclusions(repo: Path) -> list[Path]:
    # Design L258–261: untracked files inside a source-declared Cargo target
    # directory are build output by declaration, not inferred from their bytes.
    # No cargo workspace means no build-output exemption.
    if not (repo / 'Cargo.toml').exists():
        return []
    result = subprocess.run(['cargo', 'metadata', '--offline', '--no-deps', '--format-version', '1'],
                            cwd=repo, capture_output=True, env=_cargo_environment())
    require(result.returncode == 0, 'cannot derive Cargo build-output exclusion')
    metadata = _json_bytes(result.stdout, 'cargo metadata')
    target = absolute_path(metadata.get('target_directory'), exists=False)
    require(target != repo and not repo.is_relative_to(target), 'ambiguous Cargo target exclusion')
    tracked = _git_entries(repo, 'HEAD')
    declared = []
    for name in ('.cargo/config', '.cargo/config.toml'):
        path = repo / name
        if not path.exists() and not path.is_symlink():
            continue
        require(name in tracked and tracked[name][0] in ('100644', '100755'),
                'Cargo exclusion config is not tracked')
        data = checked_path(repo, name).read_bytes()
        require(data == _git(repo, 'cat-file', 'blob', tracked[name][2]),
                'Cargo exclusion config differs from tracked declaration')
        try:
            config = tomllib.loads(data.decode('utf-8'))
        except (tomllib.TOMLDecodeError, UnicodeError) as error:
            raise NeutralityError('invalid Cargo exclusion config') from error
        build = config.get('build', {})
        require(isinstance(build, dict), 'invalid Cargo build exclusion config')
        for key in ('target-dir', 'build-dir'):
            value = build.get(key)
            if value is not None:
                require(isinstance(value, str) and bool(value) and not re.search(r'[${}]', value),
                        'unresolved Cargo exclusion declaration')
                declared.append((repo / value).resolve())
    require(len(set(declared)) <= 1, 'ambiguous Cargo exclusion declarations')
    expected = declared[0] if declared else repo / 'target'
    require(target == expected, 'Cargo target exclusion is not source-declared')
    if target.is_relative_to(repo):
        checked_path(repo, target.relative_to(repo).as_posix())
    require(not any((repo / p).is_relative_to(target) for p in tracked),
            'Cargo target exclusion overlaps tracked source')
    # C6b: the snapshot skips Git's reported metadata roots by path, so a target
    # equal to, inside or containing one would let generation write into Git's
    # administration directory unseen. Compared as resolved absolute paths.
    overlap = sorted(entry for entry in _metadata_entries(repo)
                     if target.is_relative_to(root := (repo / entry).resolve())
                     or root.is_relative_to(target))
    require(not overlap, 'Cargo target exclusion overlaps Git metadata: ' + ', '.join(overlap))
    return [target]


# Design L167–175: these identities are fixed, not discovered from current output.
NINE_PATHS = (
    'crates/openxcvr-sff8472/src/generated/page_a0h_base_memory.rs',
    'bindings/c/generated/openxcvr_generated.h',
    'bindings/go/generated/page_a0h_base_memory.go',
    'bindings/php/src/Generated/page_a0h_base_memory.php',
    'bindings/python/openxcvr/_generated/page_a0h_base_memory.py',
    'bindings/typescript/generated/page_a0h_base_memory.ts',
    'bindings/java/src/main/java/com/openxcvr/generated/PageA0hBaseMemory.java',
    'bindings/csharp/generated/page_a0h_base_memory.cs',
    'bindings/openapi/generated/pages/page_a0h_base_memory.schema.json',
)


def _in_domain(path: str, rules: list[dict]) -> bool:
    return any(path.startswith(r['root'] + '/') for r in rules)
