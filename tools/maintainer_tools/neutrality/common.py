"""Shared paths, Git objects, digests and immutable evidence."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import stat
import subprocess



class NeutralityError(ValueError):
    """An input cannot establish complete, unambiguous generated ownership."""


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def canonical_digest(value) -> str:
    return sha256(json.dumps(value, sort_keys=True, separators=(",", ":"),
                             ensure_ascii=True).encode("utf-8"))


def relative_path(value: str) -> str:
    path = PurePosixPath(value)
    if (not value or path.is_absolute() or str(path) != value
            or any(part in (".", "..", ".git") for part in path.parts)
            or "\\" in value or "\x00" in value):
        raise NeutralityError(f"unsafe or noncanonical relative path: {value!r}")
    return value


def checked_path(repo: Path, relative: str) -> Path:
    """Reject symlinks in every component, including dangling root symlinks."""
    relative_path(relative)
    path = repo
    for part in PurePosixPath(relative).parts:
        path = path / part
        try:
            mode = path.lstat().st_mode
        except FileNotFoundError:
            continue
        if stat.S_ISLNK(mode):
            raise NeutralityError(f"symlink in generated scope/source: {path}")
    return path


# C13: every git child reads the recorded objects themselves. With replacement
# objects enabled, rev-parse names the requested commit while ls-tree, show,
# cat-file and ancestry queries read its refs/replace/ substitute.
_GIT = ('git', '--no-replace-objects')


def _git(repo: Path, *args: str) -> bytes:
    result = subprocess.run([*_GIT, "-C", str(repo), *args], capture_output=True)
    if result.returncode:
        raise NeutralityError(f"git {' '.join(args)} failed: "
                              + result.stderr.decode("utf-8", errors="replace").strip())
    return result.stdout


def _git_entries(repo: Path, revision: str) -> dict:
    entries = {}
    for record in _git(repo, 'ls-tree', '-r', '-z', revision).split(b'\0'):
        if not record:
            continue
        metadata, raw_path = record.split(b'\t', 1)
        path = relative_path(raw_path.decode('utf-8'))
        if path in entries:
            raise NeutralityError(f"duplicate git path: {path}")
        entries[path] = tuple(metadata.decode('ascii').split())
    return entries


def require(condition: bool, message: str) -> None:
    if not condition:
        raise NeutralityError(message)


def fields(value, names: str, label: str) -> dict:
    require(isinstance(value, dict), f"{label}: expected object")
    for name in names.split():
        require(name in value, f"{label}: missing {name}")
    return value


def hex_digest(value, length=64) -> str:
    require(isinstance(value, str) and re.fullmatch(f'[0-9a-f]{{{length}}}', value) is not None,
            f"invalid {length}-hex digest: {value!r}")
    return value


def absolute_path(value, *, exists=True) -> Path:
    require(isinstance(value, str) and Path(value).is_absolute(),
            f"required absolute path: {value!r}")
    path = Path(value)
    require(str(path.resolve(strict=exists)) == value, f"non-realpath/symlink path: {value}")
    if exists:
        require(path.exists(), f"missing path: {value}")
    return path


def _json_bytes(data: bytes, label: str) -> dict:
    def pairs(items):
        result = {}
        for key, value in items:
            require(key not in result, f"duplicate JSON key in {label}: {key}")
            result[key] = value
        return result
    value = json.loads(data, object_pairs_hook=pairs)
    return fields(value, '', label)


class Evidence:
    """Pin all consumed parent files; never rewrite a historical input."""

    def __init__(self, repo: Path, root: Path):
        self.repo, self.root, self.pins = repo, root, {}
        require(not root.is_relative_to(repo), 'evidence_root must be outside code worktree')

    def path(self, value) -> Path:
        path = absolute_path(value)
        require(path.is_relative_to(self.root) and not path.is_relative_to(self.repo),
                f"parent evidence outside evidence_root: {path}")
        require(path.is_file(), f"non-file parent evidence: {path}")
        return path

    def read(self, value, digest=None) -> bytes:
        path = self.path(value)
        data = path.read_bytes()
        actual = sha256(data)
        if digest is not None:
            require(actual == hex_digest(digest), f"digest mismatch: {path}")
        require(str(path) not in self.pins or self.pins[str(path)] == actual,
                f"historical evidence changed: {path}")
        self.pins[str(path)] = actual
        return data

    def json(self, value, digest=None) -> dict:
        return _json_bytes(self.read(value, digest), str(value))

    def unchanged(self) -> None:
        for path, digest in self.pins.items():
            require(sha256(self.path(path).read_bytes()) == digest,
                    f"historical pin changed: {path}")


def _schema(value: dict, label: str) -> None:
    require(type(value.get('schema_version')) is int and value['schema_version'] == 1,
            f"{label}: unsupported/missing schema_version")


def _commit(repo: Path, value) -> str:
    value = hex_digest(value, 40)
    actual = _git(repo, 'rev-parse', '--verify', value + '^{commit}').decode().strip()
    require(actual == value, 'not an actual commit identity')
    return value


def _dispatch(snapshot: dict, repo: Path, run_id: str, task: str) -> tuple[str, int, dict]:
    fields(snapshot, 'run_id wave review_context', 'dispatch snapshot')
    require(snapshot['run_id'] == run_id, 'wrong dispatch run_id')
    wave = snapshot['wave']
    require(type(wave) is int and wave >= 0, 'invalid dispatch wave')
    review = fields(snapshot['review_context'], 'base_sha tasks', 'review_context')
    base = _commit(repo, review['base_sha'])
    require(isinstance(review['tasks'], list), 'review_context.tasks must be a list')
    matches = [t for t in review['tasks'] if isinstance(t, dict) and str(t.get('task_id')) == task]
    require(len(matches) == 1, 'task absent/duplicate in review_context.tasks')
    require(matches[0].get('repo') == str(repo), 'wrong review_context task repo')
    return base, wave, matches[0]


def _same_identity(value: dict, expected: dict, label: str) -> None:
    fields(value, ' '.join(expected), label)
    for name, actual in expected.items():
        require(value[name] == actual, f"{label}: wrong {name}")


def _command_records(records, evidence: Evidence) -> None:
    require(isinstance(records, list) and bool(records), 'missing qualification command results')
    for command in records:
        fields(command, 'argv cwd exit stdout_path stdout_sha256 stderr_path stderr_sha256', 'command')
        require(isinstance(command['argv'], list) and bool(command['argv'])
                and all(isinstance(a, str) for a in command['argv']), 'invalid command argv')
        require(command['cwd'] == str(evidence.repo), 'wrong command cwd')
        require(type(command['exit']) is int and command['exit'] == 0, 'unqualified command exit')
        evidence.read(command['stdout_path'], command['stdout_sha256'])
        evidence.read(command['stderr_path'], command['stderr_sha256'])


def create_only(path: Path, data: bytes) -> None:
    """Never replace an existing receipt, log or sidecar; equal bytes read back."""
    if path.exists():
        require(not path.is_symlink() and path.read_bytes() == data,
                f"overwrite attempt/conflicting immutable evidence: {path}")
        return
    checked_path(path.parent, path.name)
    try:
        with path.open('xb') as output:
            output.write(data)
    except FileExistsError:
        require(not path.is_symlink() and path.read_bytes() == data,
                f"overwrite race/conflicting immutable evidence: {path}")


def _encoded(value) -> bytes:
    return (json.dumps(value, sort_keys=True, separators=(',', ':'), ensure_ascii=True) + '\n').encode()
