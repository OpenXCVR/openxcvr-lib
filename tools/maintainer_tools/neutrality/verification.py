"""Run task and finish replay against admitted source and evidence."""

from __future__ import annotations

from functools import wraps
import os
from pathlib import Path, PurePosixPath
import signal
import stat
import subprocess
import tempfile

from .common import (
    _command_records, _encoded, _git, _git_entries, _json_bytes, _same_identity, _schema,
    absolute_path, canonical_digest, checked_path, create_only, fields, hex_digest,
    NeutralityError, relative_path, require, sha256,
)
from .scope import derive_scope, filesystem_manifest
from .workspace import (
    _build_exclusions, _cargo_environment, _code_delta, _git_executable, _in_domain,
    _mode_drift, _refuse_launch_overrides, _working_files, NINE_PATHS,
)
from .recovery import _RECOVERY, _recovery_identity, _require_evidence_disjoint, PrivateRecovery
from .qualification import _validate_states, _validate_task_receipt, helper_source_digest


def _leased(function):
    @wraps(function)
    def wrapped(admitted, *args, **kwargs):
        # C5: refuse caller overrides before any private state, removal or launch.
        _refuse_launch_overrides()
        evidence = admitted['evidence']
        if '_private_recovery' in admitted:
            _require_evidence_disjoint(admitted['_private_recovery'].namespace.path, evidence.root)
            return function(admitted, *args, **kwargs)
        # C8: the evidence root is disjoint from the private namespace for every
        # run, not only one with originals to save, and before private state,
        # generation, logs, receipts or nine removal.
        common = Path(_recovery_identity(evidence.repo)['common_dir'])
        _require_evidence_disjoint(common / _RECOVERY, evidence.root)
        with PrivateRecovery(evidence.repo) as recovery:
            _require_evidence_disjoint(recovery.namespace.path, evidence.root)
            recovery.no_pending()
            return function(dict(admitted, _private_recovery=recovery), *args, **kwargs)
    return wrapped


def _require_admitted_identity(admitted: dict, label: str) -> None:
    """Revalidate captured HEAD, helper/test bytes and current rule sources.

    Admission captures HEAD itself, independently of the historical dispatch
    base, so a boundary move is observable. Historical base semantics stay in
    `identity`/`envelope`; this only refuses to emit success on drift.
    """
    repo, reference = admitted['evidence'].repo, admitted['qualification']
    require(_git(repo, 'rev-parse', 'HEAD').decode().strip() == admitted['head'],
            f'{label}: verified HEAD moved')
    require(derive_scope(repo) == admitted['current_scope'],
            f'{label}: current rule sources changed')
    _require_qualified_source(reference, label)


def _require_qualified_source(reference: dict, label: str) -> None:
    for role in ('helper', 'test'):
        path = absolute_path(reference[role + '_path'])
        digest = helper_source_digest(path) if role == 'helper' else sha256(path.read_bytes())
        require(digest == hex_digest(reference[role + '_sha256']), f'{label}: current {role} changed')


def _nine_selection(admitted: dict) -> tuple[list[str], dict | None]:
    """Only explicit, pinned parent amendments can rename finish identities.

    Optional context nine_amendment:{path,sha256} pins schema-v1 evidence with
    run_id/repo/task_id/finish_head/reason and renames:[{from,to}]. No inference.
    """
    paths, amendment = list(NINE_PATHS), None
    context, evidence = admitted['context'], admitted['evidence']
    if 'nine_amendment' in context:
        require(context['mode'] == 'finish', 'nine amendment is finish-only')
        ref = fields(context['nine_amendment'], 'path sha256', 'nine amendment reference')
        amendment = evidence.json(ref['path'], ref['sha256'])
        _schema(amendment, 'nine amendment')
        _same_identity(amendment, dict(run_id=context['run_id'], repo=str(evidence.repo),
            task_id='10', finish_head=context['finish_head']), 'nine amendment')
        fields(amendment, 'reason renames', 'nine amendment')
        require(isinstance(amendment['reason'], str) and bool(amendment['reason'].strip()),
                'nine amendment requires recorded reason')
        renames = amendment['renames']
        require(isinstance(renames, list) and bool(renames), 'empty nine amendment')
        seen = set()
        for rename in renames:
            fields(rename, 'from to', 'nine rename')
            old, new = relative_path(rename['from']), relative_path(rename['to'])
            require(old in NINE_PATHS and old not in seen and old != new, 'invalid nine rename')
            seen.add(old)
            paths[NINE_PATHS.index(old)] = new
        require(len(set(paths)) == 9, 'duplicate amended nine paths')
    require(all(_in_domain(p, admitted['rules']) for p in paths),
            'nine path outside declared generated domains')
    for p in paths:
        require(checked_path(evidence.repo, p).is_file(),
                f'missing nine file (rename requires explicit recorded amendment): {p}')
    return paths, amendment


class _DeferredInterrupt(NeutralityError):
    """A checkpoint failure; only outermost guard exit may replay SIGINT."""


class _DeferringSIGINT:
    """Depth-counted, process-local deferral; never raise from the handler."""

    def __init__(self):
        self.depth = 0
        self.pending = False
        self.prior = None

    def _record(self, signum, frame):
        self.pending = True

    def __enter__(self):
        if self.depth == 0:
            prior = signal.getsignal(signal.SIGINT)
            require(callable(prior) or prior in (signal.SIG_DFL, signal.SIG_IGN),
                    'cannot defer SIGINT with an unknown prior disposition')
            self.prior = prior
            self.pending = False
            try:
                signal.signal(signal.SIGINT, self._record)
            except ValueError as error:
                raise NeutralityError('cannot defer SIGINT outside the main thread') from error
        self.depth += 1
        return self

    def checkpoint(self):
        if self.pending:
            raise _DeferredInterrupt('SIGINT pending; regeneration interrupted')

    def __exit__(self, kind, error, traceback):
        self.depth -= 1
        if self.depth:
            return False
        signal.signal(signal.SIGINT, self.prior)
        if self.pending:
            if error is None or isinstance(error, _DeferredInterrupt):
                # Restore first. SIG_IGN leaves the checkpoint failure intact;
                # callable/default/SIG_DFL dispositions retain their semantics.
                signal.raise_signal(signal.SIGINT)
                # C12: SIG_IGN, or a prior handler that returns, does not end
                # the run. With no primary failure (an ordinary verification
                # has no checkpoint after generation) the interrupt still
                # fails it, so no receipt can follow.
                if error is None:
                    raise _DeferredInterrupt('SIGINT pending; regeneration interrupted')
            else:
                error.add_note('SIGINT pending; not replayed beside the primary failure')
        return False


_sigint_guard = _DeferringSIGINT()


def _interrupt_guarded(function):
    @wraps(function)
    def wrapped(*args, **kwargs):
        with _sigint_guard:
            return function(*args, **kwargs)
    return wrapped


@_leased
@_interrupt_guarded
def _regenerate(admitted: dict, directory: Path, label: str, exclusions: list[Path]) -> tuple[dict, dict]:
    """Record each immediate repository state, even when generation fails."""
    evidence, repo = admitted['evidence'], admitted['evidence'].repo
    # The qualified identity must still hold immediately before this actual
    # regeneration, not only when the request was admitted.
    _require_admitted_identity(admitted, f'{label} before generation')
    for excluded in exclusions:
        require(not any((repo / r['root']).is_relative_to(excluded) or
                        excluded.is_relative_to(repo / r['root']) for r in admitted['rules']),
                'Cargo target exclusion overlaps generated domain')
    before = _working_files(repo, exclusions)
    # One immutable base for dirty classification and clean-file recovery.
    revision = _git(repo, 'rev-parse', 'HEAD').decode().strip()
    dirty = _code_delta(repo, revision, before)
    # Fallible global setup belongs before the generator can mutate anything.
    tree = _git_entries(repo, revision)
    # Preserve pre-existing source dirt if a broken generator writes into it.
    # Generated dirt has already been refused; intentional nine removals are not source dirt.
    saved = {}
    for change in dirty:
        p = change['path']
        if _in_domain(p, admitted['rules']):
            continue
        path = repo / p
        if p not in before:
            saved[p] = None  # A dirty deletion must remain deleted.
        elif before[p]['kind'] == 'symlink':
            saved[p] = ('symlink', os.readlink(path), before[p]['mode'])
        else:
            saved[p] = ('file', path.read_bytes(), before[p]['mode'])
    evidence.unchanged()
    recovery = admitted['_private_recovery']
    # L': no private snapshot is published once an interrupt is already pending,
    # so a checkpoint failure here cannot leave one unresolved for later runs.
    _sigint_guard.checkpoint()
    acquisition = recovery.acquire(saved, before, admitted, label, revision)
    evidence.unchanged()
    result = subprocess.run(['bash', 'tools/regen-all.sh'], cwd=repo, capture_output=True,
                            env=_cargo_environment(), pass_fds=(recovery.fd,),
                            start_new_session=True, stdin=subprocess.DEVNULL)
    snapshot_errors = {}
    after = _working_files(repo, exclusions, snapshot_errors)
    # A regeneration must not change the generated executable mode: bytes equal
    # is not reproducibility. Collected as a diagnostic so recovery still runs.
    mode_drift = _mode_drift(before, after, admitted['rules'])
    stdout, stderr = directory / (label + '.stdout'), directory / (label + '.stderr')
    command = dict(argv=['bash', 'tools/regen-all.sh'], cwd=str(repo), exit=result.returncode,
        stdout_path=str(stdout), stdout_sha256=sha256(result.stdout),
        stderr_path=str(stderr), stderr_sha256=sha256(result.stderr))
    changes = sorted({p for p in set(before) | set(after) if before.get(p) != after.get(p)}
                     | set(snapshot_errors))
    outside = [p for p in changes if not _in_domain(p, admitted['rules'])]
    state = dict(before=before, after=after, before_sha256=canonical_digest(before),
                 after_sha256=canonical_digest(after), out_of_domain=outside)
    evidence_error = None
    try:
        create_only(stdout, result.stdout)
        create_only(stderr, result.stderr)
        create_only(directory / (label + '.state.json'), _encoded(dict(command=command, **state)))
    except BaseException as error:
        # Evidence conflicts also fail closed, but must not prevent recovery.
        # Captured, not propagated: recovery runs either way and the original
        # failure is re-raised below with the recovery failures beside it.
        evidence_error = error
    # Clean tracked bytes come from the revision HEAD named before generation
    # started, not from whatever HEAD names now; use before-state modes, which
    # Git cannot represent exactly. Never replace the saved pre-existing dirt.
    # One path at a time: an unrecoverable path must not abort the safe restores
    # behind it, and each failure is reported beside the domain violation rather
    # than in place of it.
    failures = []
    for p in outside:
        try:
            require(not any(unknown == '.' or p == unknown or p.startswith(unknown + '/')
                            for unknown in snapshot_errors),
                    f'undecidable post-generation path; left untouched: {p}')
            if p not in saved:
                if p not in before:
                    saved[p] = None
                else:
                    require(p in tree, f'missing clean-file recovery object: {p}')
                    data = _git(repo, 'cat-file', 'blob', tree[p][2])
                    require(sha256(data) == before[p]['sha256'], f'stale recovery object: {p}')
                    kind = before[p]['kind']
                    saved[p] = (kind, os.fsdecode(data) if kind == 'symlink' else data,
                                before[p]['mode'])
            if p in saved:
                if '/' in p:
                    checked_path(repo, str(PurePosixPath(p).parent))
                path = repo / p
                try:
                    mode = path.lstat().st_mode
                except FileNotFoundError:
                    mode = None
                require(mode is None or stat.S_ISREG(mode) or stat.S_ISLNK(mode),
                        f'unsafe dirty-file recovery: {p}')
                path.unlink(missing_ok=True)
                if saved[p] is not None:
                    kind, data, mode = saved[p]
                    path.parent.mkdir(parents=True, exist_ok=True)
                    if kind == 'symlink':
                        path.symlink_to(data)
                    else:
                        with path.open('xb') as output:
                            output.write(data)
                        path.chmod(mode)
        except (NeutralityError, OSError, UnicodeError) as error:
            failures.append(f'{p}: {error}')
    diagnostics = []
    if acquisition is not None:
        try:
            recovery.finalize(acquisition)
        except (NeutralityError, OSError, UnicodeError, ValueError) as error:
            diagnostics.append(f'private originals remain unresolved ({acquisition}) at {recovery.directory.path}: {error}')
    if outside:
        diagnostics.append('regeneration wrote outside generated domains: ' + ', '.join(outside))
    if snapshot_errors:
        diagnostics.append('post-generation snapshot failed: ' + '; '.join(
            f'{p}: {error}' for p, error in sorted(snapshot_errors.items())))
    if evidence_error is not None:
        diagnostics.append(f'evidence capture failed: {evidence_error}')
    if failures:
        diagnostics.append('recovery failed for: ' + '; '.join(failures))
    if mode_drift:
        diagnostics.extend(mode_drift)
    # Post-execution qualification follows the recovery above, never preempts it.
    try:
        _require_admitted_identity(admitted, f'{label} after generation')
    except (NeutralityError, OSError, UnicodeError) as error:
        diagnostics.append(str(error))
    if diagnostics:
        raise NeutralityError('; '.join(diagnostics)) from evidence_error
    require(result.returncode == 0, f'regeneration failed (exit {result.returncode}); logs: {directory}')
    evidence.unchanged()
    return command, state


@_leased
@_interrupt_guarded
def _exercise_nine(admitted: dict, directory: Path, exclusions: list[Path],
                   paths: list[str], amendment: dict | None) -> dict:
    repo, rules = admitted['evidence'].repo, admitted['rules']
    baseline = filesystem_manifest(repo, rules)
    require(baseline == admitted['baseline'], 'dirty generated manifest before nine removal')
    saved, modes = {}, {}
    for p in paths:
        path = checked_path(repo, p)
        require(path.is_file(), f'missing nine file (rename requires explicit recorded amendment): {p}')
        saved[p] = path.read_bytes()
        modes[p] = stat.S_IMODE(path.stat().st_mode)
    proof = dict(paths=paths, amendment=amendment, before=baseline,
                 pre_removal_hashes={p: sha256(data) for p, data in saved.items()})
    # Scratch is outside the repository; never an arbitrary source exemption.
    scratch = tempfile.TemporaryDirectory(prefix='neutrality-nine-')
    copies, removed = {}, []
    try:
        for index, (p, data) in enumerate(saved.items()):
            copy = Path(scratch.name) / str(index)
            copy.write_bytes(data)
            copies[p] = copy
        _sigint_guard.checkpoint()  # 0: nothing has been removed.
        for p, data in saved.items():
            path = checked_path(repo, p)
            require(path.read_bytes() == data, f'nine file changed before removal: {p}')
            removed.append(p)
            path.unlink()
        proof['deleted'] = filesystem_manifest(repo, rules)
        command, state = _regenerate(admitted, directory, 'nine-regen', exclusions)
        _sigint_guard.checkpoint()  # 1: the pipe EOF barrier has completed.
        proof.update(command=command, working_state=state,
                     after=filesystem_manifest(repo, rules))
        proof['restored_hashes'] = {}
        for p in paths:
            path = checked_path(repo, p)
            require(path.is_file(), f'nine file not restored: {p}')
            proof['restored_hashes'][p] = sha256(path.read_bytes())
        require(proof['restored_hashes'] == proof['pre_removal_hashes'],
                'nine files not restored byte-identically')
        # R5: the nine regeneration is an actual generation boundary, and the
        # general regeneration snapshot cannot cover the paths it deleted, so
        # the recreated files are compared here against the modes captured
        # before removal. Drift enters the recovery below instead of
        # preventing it, and no receipt may be issued for a mode-drifted tree.
        for p in paths:
            require(_git_executable(stat.S_IMODE(checked_path(repo, p).stat().st_mode))
                    == _git_executable(modes[p]),
                    f'nine regeneration changed the generated executable mode: {p}')
        require(proof['after'] == baseline, 'nine exercise changed complete generated manifest')
        _sigint_guard.checkpoint()  # 2: success validation is complete.
        scratch.cleanup()
        _sigint_guard.checkpoint()  # 3: disposal is still restoration-capable.
    except BaseException as error:
        notes = []
        # No fallible evidence write may precede independently safe restoration.
        for p in sorted(removed):
            try:
                path = checked_path(repo, p)
                require(not path.exists() or path.is_file(), f'unsafe nine recovery: {p}')
                if not path.exists() or path.read_bytes() != saved[p]:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(copies[p].read_bytes())
                path.chmod(modes[p])
            except BaseException as recovery_error:
                notes.append(f'nine recovery failed for {p}: {recovery_error}')
        try:
            proof['error'] = str(error)
            create_only(directory / 'nine-failure.json', _encoded(proof))
        except BaseException as record_error:
            notes.append(f'failure evidence not recorded: {record_error}')
        try:
            scratch.cleanup()
        except BaseException as disposal_error:
            notes.append(f'nine scratch disposal failed: {disposal_error}')
        if isinstance(error, (NeutralityError, OSError, UnicodeError)):
            # The aggregate is only for a primary failure accompanied by secondary
            # notes; a lone one stays its own object, so an OSError, UnicodeError
            # or checkpoint _DeferredInterrupt is not rewritten as a plain error.
            if notes:
                raise NeutralityError('; '.join([str(error), *notes])) from error
            raise
        for note in notes:
            error.add_note(note)
        raise
    return proof


@_leased
def verify_task(admitted: dict, exercise_nine: bool = False) -> dict:
    evidence = admitted['evidence']
    repo = evidence.repo
    rules = admitted['rules']
    exclusions = _build_exclusions(repo)
    working = _working_files(repo, exclusions)
    delta = _code_delta(repo, admitted['identity']['base_sha'], working)
    admitted = dict(admitted, exercise_nine=exercise_nine)
    selection = _nine_selection(admitted) if exercise_nine else None
    request = dict(identity=admitted['identity'], envelope_sha256=admitted['envelope_sha256'],
                   qualification=admitted['qualification'], code_delta=delta, exercise_nine=exercise_nine)
    directory = evidence.root / ('task-' + admitted['identity']['task_id']) / canonical_digest(request)
    require(not directory.is_relative_to(repo), 'receipt destination inside code worktree')
    checked_path(evidence.root, directory.relative_to(evidence.root).as_posix())
    receipt_path = directory / 'receipt.json'
    if directory.exists():
        require(receipt_path.is_file(), 'incomplete existing receipt/overwrite attempt')
        raw = evidence.read(str(receipt_path))
        sidecar = evidence.read(str(directory / 'receipt.sha256')).decode().strip()
        require(hex_digest(sidecar) == sha256(raw), 'task receipt sidecar mismatch')
        receipt = _json_bytes(raw, str(receipt_path))
        _validate_task_receipt(receipt, admitted, evidence)
        require(receipt['code_delta'] == delta, 'stale task receipt code delta')
        _require_admitted_identity(admitted, 'task receipt readback')
        evidence.unchanged()
        return receipt
    directory.mkdir(parents=True, exist_ok=False)
    commands, states = [], []
    for index in range(2):
        require(filesystem_manifest(repo, rules) == admitted['baseline'], 'generated manifest changed before regen')
        command, state = _regenerate(admitted, directory, f'regen-{index}', exclusions)
        commands.append(command)
        states.append(state)
        require(filesystem_manifest(repo, rules) == admitted['baseline'], 'generated output is not base-neutral/reproducible')
    receipt = dict(schema_version=1, **admitted['identity'],
                   envelope_sha256=admitted['envelope_sha256'],
                   scope_sources=admitted['current_scope']['scope_sources'], output_rules=rules,
                   helper_sha256=admitted['qualification']['helper_sha256'],
                   test_sha256=admitted['qualification']['test_sha256'],
                   qualification_reference=admitted['qualification'],
                   qualification_commands=admitted['qualified']['commands'],
                   before_manifest=admitted['baseline']['manifest'],
                   before_manifest_sha256=admitted['baseline']['manifest_sha256'],
                   after_manifest=admitted['baseline']['manifest'],
                   after_manifest_sha256=admitted['baseline']['manifest_sha256'],
                   commands=commands, code_delta=delta, code_delta_sha256=canonical_digest(delta),
                   working_state=states)
    if selection is not None:
        receipt['nine_exercise'] = _exercise_nine(admitted, directory, exclusions, *selection)
    _validate_task_receipt(receipt, admitted, evidence)
    _require_qualified_source(admitted['qualification'], 'task receipt')
    evidence.unchanged()
    raw = _encoded(receipt)
    create_only(receipt_path, raw)
    create_only(directory / 'receipt.sha256', (sha256(raw) + '\n').encode())
    return receipt


@_leased
def verify_finish(admitted: dict, exercise_nine: bool = False) -> dict:
    """Always regenerate current schemas; historical receipts are read-only pins."""
    evidence, context = admitted['evidence'], admitted['context']
    repo, baseline, rules = evidence.repo, admitted['baseline'], admitted['rules']
    exclusions = _build_exclusions(repo)
    selection = _nine_selection(admitted) if exercise_nine else None
    request = dict(finish_head=context['finish_head'], task_id=(admitted['task'] if context['mode'] == 'finish' else admitted['identity']['task_id']),
                   context_sha256=canonical_digest(context), qualification=admitted['qualification'],
                   exercise_nine=exercise_nine)
    directory = evidence.root / 'finish' / canonical_digest(request)
    checked_path(evidence.root, directory.relative_to(evidence.root).as_posix())
    directory.mkdir(parents=True, exist_ok=True)
    commands, manifests, states = [], [baseline], []
    for index in range(2):
        require(_git(repo, 'rev-parse', 'HEAD').decode().strip() == context['finish_head'], 'finish HEAD moved')
        require(derive_scope(repo) == admitted['current_scope'], 'current rule sources changed')
        require(filesystem_manifest(repo, rules) == baseline, 'current generated manifest changed before regen')
        command, state = _regenerate(admitted, directory, f'regen-{index}', exclusions)
        commands.append(command)
        states.append(state)
        actual = filesystem_manifest(repo, rules)
        require(actual == baseline, 'current generated tree is not reproducible')
        require(derive_scope(repo) == admitted['current_scope'], 'current rule sources changed during regen')
        _require_qualified_source(admitted['qualification'], 'finish regeneration')
        manifests.append(actual)
        evidence.unchanged()
    require(_git(repo, 'rev-parse', 'HEAD').decode().strip() == context['finish_head'], 'finish HEAD moved')
    receipt = dict(schema_version=1, mode='finish', run_id=context['run_id'], repo=str(repo),
        **request, scope_sources=admitted['current_scope']['scope_sources'], output_rules=rules,
        before_manifest=baseline['manifest'], before_manifest_sha256=baseline['manifest_sha256'],
        after_manifest=baseline['manifest'], after_manifest_sha256=baseline['manifest_sha256'],
        manifests=manifests, commands=commands, working_state=states)
    if selection is not None:
        receipt['nine_exercise'] = _exercise_nine(admitted, directory, exclusions, *selection)
    _validate_states(states, rules)
    _command_records(commands, evidence)
    _require_qualified_source(admitted['qualification'], 'finish receipt')
    evidence.unchanged()
    raw = _encoded(receipt)
    create_only(directory / 'receipt.json', raw)
    create_only(directory / 'receipt.sha256', (sha256(raw) + '\n').encode())
    return receipt
