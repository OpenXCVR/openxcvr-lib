"""Keep and account for private originals without trusting caller evidence."""

from __future__ import annotations

from contextlib import contextmanager
import ctypes
import errno
import fcntl
import os
from pathlib import Path, PurePosixPath
import re
import secrets
import stat
import subprocess
import sys

from .common import (
    _encoded, _GIT, _git, _json_bytes, canonical_digest, checked_path, fields, hex_digest,
    NeutralityError, relative_path, require, sha256,
)


# Private recovery is deliberately separate from Evidence and receipt decoding.
# Files are opened relative to validated non-following directory descriptors.
_RECOVERY = 'openxcvr-neutrality-recovery'
_PENDING = 'pending.neutrality-recovery'
_SUFFIX = '.neutrality-recovery'


def _lexical_absolute(value: str) -> Path:
    require(isinstance(value, str) and value.startswith('/') and not value.startswith('//')
            and '\x00' not in value, 'invalid private absolute pathname')
    value.encode('utf-8', errors='strict')
    require(value == '/' or (not value.endswith('/') and
            all(p and p not in ('.', '..') for p in value[1:].split('/'))),
            'noncanonical private absolute pathname')
    return Path(value)


def _overlap(a: Path, b: Path) -> bool:
    return a == b or a.is_relative_to(b) or b.is_relative_to(a)


def _exact(value, names: str, label: str) -> dict:
    fields(value, names, label)
    require(set(value) == set(names.split()), f'{label}: unknown fields')
    return value


def _integer(value, minimum=0, maximum=None) -> int:
    require(type(value) is int and value >= minimum and
            (maximum is None or value <= maximum), 'invalid private integer')
    return value


def _private_json(raw: bytes, names: str, label: str) -> dict:
    value = _json_bytes(raw, label)
    _exact(value, names, label)
    require(_encoded(value) == raw, f'{label}: noncanonical private JSON')
    return value


@contextmanager
def _directory(path: Path, *, private=False):
    """Walk from / with O_NOFOLLOW; never repair existing ancestry."""
    _lexical_absolute(str(path))
    fd = os.open('/', os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        parts = path.parts[1:]
        # / is established too.
        for index in range(len(parts) + 1):
            info = os.fstat(fd)
            mode = stat.S_IMODE(info.st_mode)
            strict = private and (index == len(parts) or _RECOVERY in parts[:index])
            require(stat.S_ISDIR(info.st_mode), f'not a directory: {path}')
            if strict:
                require(info.st_uid == os.getuid() and mode == 0o700,
                        f'unsafe private directory: {path}')
            else:
                require(info.st_uid in (0, os.getuid()) and
                        (not mode & 0o002 or mode & stat.S_ISVTX),
                        f'unsafe established ancestry: {path}')
            if index == len(parts):
                break
            child = os.open(parts[index], os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW,
                            dir_fd=fd)
            os.close(fd)
            fd = child
        yield fd
    finally:
        os.close(fd)


def _stable_stat(info):
    # Reading may update atime; identity, kind, modes, length and write times
    # must remain stable, not access time.
    return (info.st_dev, info.st_ino, info.st_mode, info.st_uid, info.st_gid,
            info.st_nlink, info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def _private_file(info, path):
    require(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
            and stat.S_IMODE(info.st_mode) == 0o600 and info.st_nlink == 1,
            f'unsafe private file: {path}')


class _PrivateDirectory:
    """Bound directory and file access with identity/readback checks."""

    def __init__(self, path: Path):
        self.path = path

    def mkdir(self, name):
        with _directory(self.path, private=True) as fd:
            try:
                os.mkdir(name, 0o700, dir_fd=fd)
                child = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
                try:
                    os.fchmod(child, 0o700)
                    os.fsync(child)
                finally:
                    os.close(child)
                os.fsync(fd)
            except FileExistsError:
                pass
        result = _PrivateDirectory(self.path / name)
        with _directory(result.path, private=True):
            pass
        return result

    def names(self):
        with _directory(self.path, private=True) as fd:
            return set(os.listdir(fd))

    def read(self, name):
        with _directory(self.path, private=True) as fd:
            info = os.stat(name, dir_fd=fd, follow_symlinks=False)
            _private_file(info, self.path / name)
            require(info.st_dev == os.fstat(fd).st_dev, f'private mount crossing: {self.path}')
            file = os.open(name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=fd)
            try:
                opened = os.fstat(file)
                _private_file(opened, self.path / name)
                require((info.st_dev, info.st_ino) == (opened.st_dev, opened.st_ino),
                        f'private identity changed: {self.path / name}')
                with os.fdopen(os.dup(file), 'rb') as stream:
                    raw = stream.read()
                require(_stable_stat(os.stat(name, dir_fd=fd, follow_symlinks=False)) == _stable_stat(os.fstat(file)),
                        f'private file changed: {self.path / name}')
                return raw
            finally:
                os.close(file)

    def publish(self, name, raw, *, replace=False):
        with _directory(self.path, private=True) as fd:
            temp = '.staging-' + secrets.token_hex(16)
            file = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                           0o600, dir_fd=fd)
            try:
                os.fchmod(file, 0o600)
                with os.fdopen(os.dup(file), 'wb') as stream:
                    stream.write(raw)
                    stream.flush()
                os.fsync(file)
            finally:
                os.close(file)
            # Interruption leaves staging preserved. Only our successfully
            # published staging is unlinked; no scanning/cleanup of old entries.
            if replace:
                self.read(name)  # replacement is only the validated sequence
                os.replace(temp, name, src_dir_fd=fd, dst_dir_fd=fd)
            else:
                os.link(temp, name, src_dir_fd=fd, dst_dir_fd=fd, follow_symlinks=False)
                os.unlink(temp, dir_fd=fd)
            os.fsync(fd)
        require(self.read(name) == raw, f'private publication readback failed: {self.path / name}')

    def sync(self):
        with _directory(self.path, private=True) as fd:
            os.fsync(fd)


def _rename_private(source: _PrivateDirectory, name: str, target: _PrivateDirectory, new: str):
    """Linux no-replace directory publication; never a copy/delete fallback."""
    with _directory(source.path, private=True) as oldfd, _directory(target.path, private=True) as newfd:
        require(os.fstat(oldfd).st_dev == os.fstat(newfd).st_dev, 'cross-device completion')
        libc = ctypes.CDLL(None, use_errno=True)
        rename = getattr(libc, 'renameat2', None)
        require(rename is not None, 'Linux renameat2 unavailable')
        if rename(oldfd, os.fsencode(name), newfd, os.fsencode(new), 1):
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error), str(target.path / new))
        try:
            os.fsync(oldfd)
            os.fsync(newfd)
        except OSError as error:
            raise NeutralityError(f'uncertain completion at {target.path / new}: {error}') from error


def _local_filesystem(path):
    require(sys.platform == 'linux', 'private lifecycle requires Linux/local filesystem')
    # Linux statfs magic: explicitly supported local filesystems, never NFS/CIFS.
    with _directory(path) as fd:
        buffer = ctypes.create_string_buffer(256)
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.fstatfs(fd, buffer):
            raise OSError(ctypes.get_errno(), 'cannot determine private filesystem')
        magic = ctypes.c_long.from_buffer(buffer).value & 0xffffffff
        require(magic in (0xef53, 0x58465342, 0x9123683e, 0x01021994, 0x794c7630),
                'unsupported private filesystem')
        os.fsync(fd)


def _recovery_identity(repo):
    version = _git(repo, '--version').decode().strip()
    match = re.search(r'(\d+)\.(\d+)', version)
    require(match and tuple(map(int, match.groups())) >= (2, 31), 'private recovery requires Git >=2.31')
    root = Path(_git(repo, 'rev-parse', '--show-toplevel').decode().strip()).resolve(strict=True)
    common = Path(_git(repo, 'rev-parse', '--path-format=absolute', '--git-common-dir')
                  .decode().strip()).resolve(strict=True)
    _local_filesystem(common)
    with _directory(common) as fd:
        c = os.fstat(fd)
        require(c.st_uid == os.getuid(), 'common directory not invoking-uid-owned')
    with _directory(root) as fd:
        r = os.fstat(fd)
    return dict(origin_id=sha256(str(root).encode('utf-8')), source_root=str(root),
                source_dev=r.st_dev, source_ino=r.st_ino, common_dir=str(common),
                common_dev=c.st_dev, common_ino=c.st_ino)


class PrivateRecovery:
    """One origin slot, immutable originals, source-read-only accounting."""

    def __init__(self, repo, origin=None):
        self.repo = Path(repo)
        self.identity = _recovery_identity(self.repo)
        self.origin = hex_digest(origin) if origin is not None else self.identity['origin_id']
        self.common = Path(self.identity['common_dir'])
        with _directory(self.common) as fd:
            try:
                os.mkdir(_RECOVERY, 0o700, dir_fd=fd)
                child = os.open(_RECOVERY, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
                try:
                    os.fchmod(child, 0o700)
                    os.fsync(child)
                finally:
                    os.close(child)
                os.fsync(fd)
            except FileExistsError:
                pass
        self.namespace = _PrivateDirectory(self.common / _RECOVERY)
        self.directory = self.namespace.mkdir(self.origin)
        self.fd = None

    def __enter__(self):
        with _directory(self.directory.path, private=True) as fd:
            try:
                lease = os.open('lease', os.O_RDWR | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                                0o600, dir_fd=fd)
                os.fchmod(lease, 0o600)
                os.fsync(lease)
                os.fsync(fd)
            except FileExistsError:
                lease = os.open('lease', os.O_RDWR | os.O_NOFOLLOW, dir_fd=fd)
            try:
                info = os.fstat(lease)
                _private_file(info, self.directory.path / 'lease')
                require(_stable_stat(info) == _stable_stat(os.stat('lease', dir_fd=fd, follow_symlinks=False)), 'lease identity changed')
                try:
                    fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError as error:
                    raise NeutralityError(f'busy private lease: {self.directory.path}') from error
                require(_stable_stat(info) == _stable_stat(os.fstat(lease)) and
                        _stable_stat(info) == _stable_stat(os.stat('lease', dir_fd=fd, follow_symlinks=False)), 'lease identity changed')
                self.fd = lease
            except BaseException:
                os.close(lease)
                raise
        return self

    def __exit__(self, *args):
        # Never LOCK_UN: descendants retain this same open file description.
        os.close(self.fd)
        self.fd = None

    def inventory(self):
        names = self.directory.names()
        require(names <= {'lease', 'sequence.json', _PENDING, 'completed'},
                f'unknown private state: {self.directory.path}')
        return names

    def no_pending(self):
        require(_PENDING not in self.inventory(), f'unresolved pending originals: {self.directory.path / _PENDING}')

    def keep(self):
        result = subprocess.run([*_GIT, 'config', '--file', str(self.common / 'config'),
            '--no-includes', '--get-all', 'openxcvr.neutralityRecoveryKeepCompleted'], capture_output=True)
        if result.returncode == 1 and not result.stdout and not result.stderr:
            return 3
        if result.returncode:
            raise NeutralityError('private retention config lookup failed')
        values = result.stdout.decode('utf-8').splitlines()
        require(len(values) == 1 and re.fullmatch('[0-9]+', values[0]) is not None
                and int(values[0]) > 0, 'invalid private retention config')
        return int(values[0])

    def capabilities(self):
        # Probe the exact no-replace/sync primitive before saving or generation.
        name = '.probe-' + secrets.token_hex(16)
        other = name + '-renamed'
        probe = self.directory.mkdir(name)
        try:
            _rename_private(self.directory, name, self.directory, other)
            try:
                _rename_private(self.directory, other, self.directory, other)
            except OSError as error:
                require(error.errno == errno.EEXIST, 'no-replace rename not supported')
            else:
                raise NeutralityError('no-replace rename not supported')
        finally:
            with _directory(self.directory.path, private=True) as fd:
                for entry in (name, other):
                    try:
                        os.rmdir(entry, dir_fd=fd)
                    except FileNotFoundError:
                        pass
                os.fsync(fd)

    def validate_manifest(self, raw):
        m = _private_json(raw, 'format version acquisition_id origin provenance entries', 'manifest')
        require(m['format'] == _RECOVERY and type(m['version']) is int and m['version'] == 1,
                'unknown private manifest format/version')
        hex_digest(m['acquisition_id'], 32)
        origin = _exact(m['origin'], 'origin_id source_root source_dev source_ino common_dir common_dev common_ino', 'origin')
        require(hex_digest(origin['origin_id']) == self.origin and
                sha256(str(_lexical_absolute(origin['source_root'])).encode('utf-8')) == self.origin,
                'private origin mismatch')
        for key in ('source_dev', 'source_ino', 'common_dev', 'common_ino'):
            _integer(origin[key])
        require(str(_lexical_absolute(origin['common_dir'])) == str(self.common) and
                all(origin[k] == self.identity[k] for k in ('common_dev', 'common_ino')),
                'private common identity mismatch')
        p = _exact(m['provenance'], 'mode run_id task_id context_sha256 evidence_root label head before_state_sha256', 'provenance')
        require(p['mode'] in ('task', 'finish') and p['task_id'] in ('10', '19') and
                all(isinstance(p[k], str) and p[k] for k in ('run_id', 'label')), 'invalid private provenance')
        _lexical_absolute(p['evidence_root'])  # lexical only: old evidence may be gone
        for key in ('context_sha256', 'before_state_sha256'):
            hex_digest(p[key])
        require(isinstance(p['head'], str) and re.fullmatch('[0-9a-f]{40}|[0-9a-f]{64}', p['head']), 'invalid private head')
        require(isinstance(m['entries'], list) and 0 < len(m['entries']) <= 100000000, 'invalid private entries')
        paths = []
        for ordinal, entry in enumerate(m['entries']):
            _exact(entry, 'ordinal path kind mode payload size sha256', 'entry')
            require(_integer(entry['ordinal']) == ordinal, 'private ordinal mismatch')
            path = relative_path(entry['path'])
            path.encode('utf-8', errors='strict')
            paths.append(path)
            require(entry['kind'] in ('file', 'symlink', 'absent'), 'invalid original kind')
            if entry['kind'] == 'absent':
                require(all(entry[k] is None for k in ('mode', 'payload', 'size', 'sha256')), 'invalid absent original')
            else:
                _integer(entry['mode'], 0, 4095)
                _integer(entry['size'])
                hex_digest(entry['sha256'])
                require(entry['payload'] == f'payloads/{ordinal:08d}.bin', 'private payload name mismatch')
        require(paths == sorted(set(paths)), 'unsorted/duplicate private paths')
        return m

    def marker(self, snapshot, name, m, digest):
        completion = name == 'completion.json'
        value = _private_json(snapshot.read(name), 'format version acquisition_id manifest_sha256' +
                              (' sequence' if completion else ''), name)
        require(value['format'] == 'openxcvr-neutrality-recovery-' + ('completion' if completion else 'ready')
                and type(value['version']) is int and value['version'] == 1 and
                value['acquisition_id'] == m['acquisition_id'] and value['manifest_sha256'] == digest,
                f'invalid private {name}')
        if completion:
            _integer(value['sequence'], 1)
        return value

    def snapshot(self, directory, *, partial=False):
        with _directory(directory.path, private=True) as fd:
            require(os.fstat(fd).st_dev == self.identity['common_dev'], 'private snapshot mount crossing')
        names = directory.names()
        require({'manifest.json', 'payloads'} <= names and
                names <= {'manifest.json', 'payloads', 'ready.json', 'completion.json'},
                f'unknown/incomplete snapshot: {directory.path}')
        raw = directory.read('manifest.json')
        m = self.validate_manifest(raw)
        payloads = _PrivateDirectory(directory.path / 'payloads')
        with _directory(payloads.path, private=True) as fd:
            require(os.fstat(fd).st_dev == self.identity['common_dev'], 'private payload mount crossing')
        expected = {Path(e['payload']).name for e in m['entries'] if e['payload'] is not None}
        found = payloads.names()
        require(found <= expected, f'unknown private payload: {payloads.path}')
        missing = expected - found
        require(partial or not missing, f'missing private payload: {payloads.path}')
        for e in m['entries']:
            if e['payload'] is None or Path(e['payload']).name in missing:
                continue
            data = payloads.read(Path(e['payload']).name)
            require(len(data) == e['size'] and sha256(data) == e['sha256'],
                    f'conflicting private payload ordinal {e["ordinal"]}: {payloads.path}')
            if e['kind'] == 'symlink':
                require('\x00' not in data.decode('utf-8', errors='strict'), 'invalid symlink original')
        if 'ready.json' in names:
            require(not missing, 'ready snapshot has missing payloads')
            self.marker(directory, 'ready.json', m, sha256(raw))
        elif not partial:
            raise NeutralityError(f'snapshot not ready: {directory.path}')
        if 'completion.json' in names:
            require('ready.json' in names, 'completion without ready')
            self.marker(directory, 'completion.json', m, sha256(raw))
        return m, raw, missing

    def originals(self, m):
        require(m['origin'] == self.identity, 'original source identity/association changed')
        root = Path(m['origin']['source_root'])
        with _directory(root) as fd:
            info = os.fstat(fd)
            require((info.st_dev, info.st_ino) == (m['origin']['source_dev'], m['origin']['source_ino']),
                    'original source root replaced')
        values = {}
        for e in m['entries']:
            path = root / e['path']
            parent = checked_path(root, str(PurePosixPath(e['path']).parent)) if '/' in e['path'] else root
            # checked_path rejects symlink ancestors, including dangling ones.
            try:
                with _directory(parent) as fd:
                    try:
                        info = os.stat(path.name, dir_fd=fd, follow_symlinks=False)
                    except FileNotFoundError:
                        info = None
                    if e['kind'] == 'absent':
                        require(info is None, f'original absence unmatched: {e["path"]}')
                        continue
                    require(info is not None and stat.S_IMODE(info.st_mode) == e['mode'],
                            f'original mode/absence unmatched: {e["path"]}')
                    if e['kind'] == 'symlink':
                        require(stat.S_ISLNK(info.st_mode), f'original kind unmatched: {e["path"]}')
                        data = os.readlink(path.name, dir_fd=fd).encode('utf-8', errors='strict')
                    else:
                        require(stat.S_ISREG(info.st_mode), f'original kind unmatched: {e["path"]}')
                        file = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=fd)
                        try:
                            require(_stable_stat(os.fstat(file)) == _stable_stat(info), f'original changed: {e["path"]}')
                            with os.fdopen(os.dup(file), 'rb') as stream:
                                data = stream.read()
                            require(_stable_stat(os.fstat(file)) == _stable_stat(info), f'original changed: {e["path"]}')
                        finally:
                            os.close(file)
                    require(_stable_stat(os.stat(path.name, dir_fd=fd, follow_symlinks=False)) == _stable_stat(info),
                            f'original changed: {e["path"]}')
                    require(len(data) == e['size'] and sha256(data) == e['sha256'],
                            f'original content unmatched: {e["path"]}')
                    values[e['payload']] = data
            except FileNotFoundError:
                require(e['kind'] == 'absent', f'original ancestor missing: {e["path"]}')
        return values

    def acquire(self, saved, before, admitted, label, head):
        self.no_pending()
        _require_evidence_disjoint(self.namespace.path, admitted['evidence'].root)
        if not saved:
            return None
        self.keep()
        self.capabilities()
        entries, payloads = [], {}
        for ordinal, (path, original) in enumerate(sorted(saved.items())):
            entry = dict(ordinal=ordinal, path=path, kind='absent', mode=None, payload=None, size=None, sha256=None)
            if original is None:
                require(path not in before, 'captured deletion disagrees with before')
            else:
                kind, data, mode = original
                data = data.encode('utf-8', errors='strict') if kind == 'symlink' else data
                require(kind != 'symlink' or b'\x00' not in data, 'invalid original target')
                require(before[path] == dict(kind=kind, mode=mode, sha256=sha256(data)), 'capture disagrees with before')
                entry.update(kind=kind, mode=mode, payload=f'payloads/{ordinal:08d}.bin', size=len(data), sha256=sha256(data))
                payloads[entry['payload']] = data
            entries.append(entry)
        context = admitted['context']
        manifest = dict(format=_RECOVERY, version=1, acquisition_id=secrets.token_hex(16), origin=self.identity,
            provenance=dict(mode=context['mode'], run_id=context['run_id'], task_id=(admitted['task'] if context['mode'] == 'finish' else admitted['identity']['task_id']),
                context_sha256=canonical_digest(context), evidence_root=str(admitted['evidence'].root),
                label=label, head=head, before_state_sha256=canonical_digest(before)), entries=entries)
        raw = _encoded(manifest)
        self.validate_manifest(raw)  # encoding/format refusal before effects
        snapshot = self.directory.mkdir(_PENDING)
        snapshot.publish('manifest.json', raw)
        files = snapshot.mkdir('payloads')
        for name, data in payloads.items():
            files.publish(Path(name).name, data)
        self.snapshot(snapshot, partial=True)
        self.originals(manifest)
        snapshot.publish('ready.json', _encoded(dict(format='openxcvr-neutrality-recovery-ready', version=1,
            acquisition_id=manifest['acquisition_id'], manifest_sha256=sha256(raw))))
        self.snapshot(snapshot)
        return manifest['acquisition_id']

    def sequence(self):
        if 'sequence.json' not in self.inventory():
            return None
        value = _private_json(self.directory.read('sequence.json'), 'format version last_reserved', 'sequence')
        require(value['format'] == 'openxcvr-neutrality-recovery-sequence' and
                type(value['version']) is int and value['version'] == 1, 'unknown private sequence')
        return _integer(value['last_reserved'])

    def selected(self, acquisition, *, partial=False):
        hex_digest(acquisition, 32)
        names = self.inventory()
        candidates = []
        if _PENDING in names:
            pending = _PrivateDirectory(self.directory.path / _PENDING)
            m, raw, missing = self.snapshot(pending, partial=partial)
            if m['acquisition_id'] == acquisition:
                candidates.append((pending, m, raw, missing, True))
        if 'completed' in names:
            completed = _PrivateDirectory(self.directory.path / 'completed')
            name = acquisition + _SUFFIX
            if name in completed.names():
                directory = _PrivateDirectory(completed.path / name)
                m, raw, missing = self.snapshot(directory)
                require(m['acquisition_id'] == acquisition and 'completion.json' in directory.names(),
                        'invalid completed snapshot identity')
                candidates.append((directory, m, raw, missing, False))
        require(len(candidates) == 1, f'missing or duplicate acquisition {acquisition}: {self.directory.path}')
        return candidates[0]

    def finalize(self, acquisition):
        self.keep()
        snapshot, m, raw, missing, pending = self.selected(acquisition, partial=True)
        if not pending:
            require(m['origin'] == self.identity, 'original source identity changed')
            return snapshot.path
        self.originals(m)  # all-entry equality before any private completion writes
        if missing:
            values = self.originals(m)
            files = _PrivateDirectory(snapshot.path / 'payloads')
            for name in sorted(missing):
                files.publish(name, values['payloads/' + name])
        if 'ready.json' not in snapshot.names():
            self.snapshot(snapshot, partial=True)
            snapshot.publish('ready.json', _encoded(dict(format='openxcvr-neutrality-recovery-ready', version=1,
                acquisition_id=acquisition, manifest_sha256=sha256(raw))))
        self.snapshot(snapshot)
        self.originals(m)
        counter = self.sequence()
        if 'completion.json' in snapshot.names():
            completion = self.marker(snapshot, 'completion.json', m, sha256(raw))
            require(counter is not None and counter == completion['sequence'], 'completion sequence mismatch')
        else:
            if counter is None:
                self.directory.publish('sequence.json', _encoded(dict(format='openxcvr-neutrality-recovery-sequence',
                    version=1, last_reserved=0)))
                counter = 0
            counter += 1
            self.directory.publish('sequence.json', _encoded(dict(format='openxcvr-neutrality-recovery-sequence',
                version=1, last_reserved=counter)), replace=True)
            snapshot.publish('completion.json', _encoded(dict(format='openxcvr-neutrality-recovery-completion',
                version=1, acquisition_id=acquisition, manifest_sha256=sha256(raw), sequence=counter)))
        completed = self.directory.mkdir('completed')
        name = acquisition + _SUFFIX
        require(name not in completed.names(), f'conflicting completed destination: {completed.path / name}')
        _rename_private(self.directory, _PENDING, completed, name)
        result = _PrivateDirectory(completed.path / name)
        self.snapshot(result)
        try:
            self.prune(acquisition)
        except (NeutralityError, OSError, UnicodeError, ValueError):
            print(f'WARNING: prune failed after completion at {result.path}', file=sys.stderr)
        return result.path

    def prune(self, newest):
        completed = _PrivateDirectory(self.directory.path / 'completed')
        keep = self.keep()
        validated = []
        sequences = {}
        for name in sorted(completed.names()):
            path = completed.path / name
            try:
                require(re.fullmatch('[0-9a-f]{32}' + re.escape(_SUFFIX), name), 'unknown completed entry')
                snapshot = _PrivateDirectory(path)
                m, raw, _ = self.snapshot(snapshot)
                require(name == m['acquisition_id'] + _SUFFIX, 'completed identity mismatch')
                marker = self.marker(snapshot, 'completion.json', m, sha256(raw))
                require(marker['sequence'] <= self.sequence(), 'unreserved completed sequence')
                sequences.setdefault(marker['sequence'], []).append(name)
                validated.append((marker['sequence'], name))
            except (NeutralityError, OSError, UnicodeError, ValueError) as error:
                print(f'WARNING: preserved unclassifiable completed state at {path}: {error}', file=sys.stderr)
        # Ambiguous sequences never authorize pruning either participant.
        validated = [(n, name) for n, name in validated if len(sequences[n]) == 1]
        retained = {name for _, name in sorted(validated, reverse=True)[:keep]}
        retained.add(newest + _SUFFIX)
        for _, name in sorted(validated):
            if name in retained:
                continue
            path = completed.path / name
            try:
                snapshot = _PrivateDirectory(path)
                self.snapshot(snapshot)
                files = _PrivateDirectory(path / 'payloads')
                with _directory(files.path, private=True) as fd:
                    for item in files.names():
                        files.read(item)
                        os.unlink(item, dir_fd=fd)
                    os.fsync(fd)
                with _directory(path, private=True) as fd:
                    os.rmdir('payloads', dir_fd=fd)
                    for item in snapshot.names():
                        snapshot.read(item)
                        os.unlink(item, dir_fd=fd)
                    os.fsync(fd)
                with _directory(completed.path, private=True) as fd:
                    os.rmdir(name, dir_fd=fd)
                    os.fsync(fd)
                print(f'private recovery pruned {name[:-len(_SUFFIX)]}', file=sys.stderr)
            except (NeutralityError, OSError, UnicodeError, ValueError) as error:
                print(f'WARNING: prune failed at {path}: {error}', file=sys.stderr)

    def export(self, acquisition, destination):
        snapshot, m, raw, _, _ = self.selected(acquisition)
        destination = _lexical_absolute(destination)
        # MUST precede any filesystem access to destination/old evidence.
        recorded_evidence = _lexical_absolute(m['provenance']['evidence_root'])
        require(not _overlap(destination, recorded_evidence), 'export overlaps recorded evidence root')
        roots = [self.common, _lexical_absolute(m['origin']['source_root'])]
        worktrees = _git(self.repo, 'worktree', 'list', '--porcelain', '-z').decode('utf-8').split('\x00')
        roots.extend(_lexical_absolute(line[9:]) for line in worktrees if line.startswith('worktree '))
        require(not any(_overlap(destination, root) for root in roots), 'export overlaps source/common metadata')
        with _directory(destination.parent, private=True):
            pass
        require(str(destination.parent.resolve(strict=True) / destination.name) == str(destination),
                'export destination not canonical')
        require(not _overlap(destination, recorded_evidence), 'export overlaps recorded evidence root')
        # Detect other Git source trees from existing ancestors without opening
        # the nonexistent destination or the old evidence tree.
        probe = subprocess.run([*_GIT, '-C', str(destination.parent), 'rev-parse', '--show-toplevel'], capture_output=True)
        require(probe.returncode != 0 and b'not a git repository' in probe.stderr.lower(),
                'export inside another Git tree or ambiguous Git discovery')
        _local_filesystem(destination.parent)
        with _directory(destination.parent, private=True) as fd:
            os.mkdir(destination.name, 0o700, dir_fd=fd)  # no reuse, even empty
            child = os.open(destination.name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
            try:
                os.fchmod(child, 0o700)
                os.fsync(child)
            finally:
                os.close(child)
            os.fsync(fd)
        target = _PrivateDirectory(destination)
        try:
            with _directory(target.path, private=True) as fd:
                os.fchmod(fd, 0o700)
            target.publish('manifest.json', raw)
            files = target.mkdir('payloads')
            original_files = _PrivateDirectory(snapshot.path / 'payloads')
            for name in sorted(original_files.names()):
                files.publish(name, original_files.read(name))
            for name in ('ready.json', 'completion.json'):
                if name in snapshot.names():
                    target.publish(name, snapshot.read(name))
            # Export is on another local device, so validate bytes independently
            # rather than relaxing snapshot's same-common-device admission.
            require(target.read('manifest.json') == raw, 'export manifest changed')
            require(files.names() == original_files.names(), 'export inventory mismatch')
            for e in m['entries']:
                if e['payload'] is not None:
                    data = files.read(Path(e['payload']).name)
                    require(len(data) == e['size'] and sha256(data) == e['sha256'], 'export payload mismatch')
            for name in ('ready.json', 'completion.json'):
                if name in snapshot.names():
                    require(target.read(name) == snapshot.read(name), 'export marker mismatch')
            files.sync()
            target.sync()
            with _directory(destination.parent, private=True) as fd:
                os.fsync(fd)
        except (NeutralityError, OSError, UnicodeError, ValueError) as error:
            raise NeutralityError(f'failed private export at {destination}: {error}') from error
        return destination


def _require_evidence_disjoint(namespace: Path, root: Path) -> None:
    require(not _overlap(namespace, root), 'evidence overlaps private namespace')
