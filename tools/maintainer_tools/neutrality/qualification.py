"""Admit caller-qualified source and validate pinned historical proofs."""

from __future__ import annotations

from pathlib import Path
import re
import stat
import subprocess

from .common import (
    _command_records, _commit, _dispatch, _GIT, _git, _git_entries, _json_bytes, _same_identity,
    _schema, absolute_path, canonical_digest, checked_path, Evidence, fields, hex_digest,
    NeutralityError,
    relative_path, require, sha256,
)
from .scope import _manifest, derive_scope, filesystem_manifest, git_manifest, union_rules
from .workspace import (
    _code_delta, _git_executable_modes, _git_file_state, _in_domain, _require_executable_modes,
    NINE_PATHS,
)


# Parent evidence adapters, schema v1. Qualification receipts use the caller's
# qualification fields (excluding receipt path/hash) plus run_id/repo/task_id,
# schema_version and commands. source_identity is {base_sha, helper_sha256,
# test_sha256, scope_sources}. Task19 additionally supplies a parent binding
# path/hash in its qualification reference; it is never a native record field.
# Task receipts are emitted beneath evidence_root/task-<id>/<request digest>/.
# Existing requests are readbacks, not regeneration or replacement of old pins.
_SOURCE_PACKAGE = 'maintainer_tools/neutrality'  # relative to the wrapper
_SOURCE_DOMAIN = 'openxcvr-neutrality-helper-source-v1'


def _source_blob(repo: Path, entries: dict, path: str) -> bytes:
    entry = entries.get(path)
    require(entry is not None and entry[0] in ('100644', '100755') and entry[1] == 'blob',
            f'missing/non-file historical neutrality source: {path}')
    return _git(repo, 'cat-file', 'blob', entry[2])


def helper_source_digest(helper: Path, *, repo: Path | None = None,
                         revision: str | None = None) -> str:
    """Hash all Python sources of the split tool; only old Git trees use a file hash.

    The package manifest maps wrapper-relative paths to SHA-256 of file bytes.
    Its domain tag separates it from historical SHA-256 of the monolith bytes.
    The accepted tree, not the current worktree or the caller's chosen digest,
    decides whether a historical reference used the monolithic layout.
    """
    if revision is None:
        def python_sources(directory: Path):
            for path in directory.iterdir():
                mode = path.lstat().st_mode
                if stat.S_ISDIR(mode):
                    require(path.name != '__pycache__',
                            f'unbound bytecode cache in neutrality source package: {path}')
                    yield from python_sources(path)
                else:
                    require(stat.S_ISREG(mode), f'non-file neutrality source: {path}')
                    require(path.name.endswith('.py'),
                            f'non-python file in neutrality source package: {path}')
                    yield path

        package = checked_path(helper.parent, _SOURCE_PACKAGE)
        for directory in (package.parent, package):
            require(directory.exists() and stat.S_ISDIR(directory.lstat().st_mode),
                    f'missing or symlink neutrality source package: {directory}')
        files = {path.relative_to(helper.parent).as_posix(): sha256(path.read_bytes())
                 for path in python_sources(package)}
        wrapper = sha256(helper.read_bytes())
    else:
        require(repo is not None, 'historical neutrality source requires a repository')
        entries = _git_entries(repo, revision)
        package = (helper.parent / _SOURCE_PACKAGE).relative_to(repo).as_posix()
        wrapper_bytes = _source_blob(repo, entries, helper.relative_to(repo).as_posix())
        wrapper = sha256(wrapper_bytes)
        files = {}
        has_package = False
        for path, (mode, _, _) in entries.items():
            require(path != package and not package.startswith(path + '/'),
                    f'non-directory historical neutrality source package: {path}')
            if path.startswith(package + '/'):
                has_package = True
                require(mode in ('100644', '100755'), f'non-file historical neutrality source: {path}')
                require(path.endswith('.py') and '/__pycache__/' not in f'/{path}/',
                        f'non-python historical neutrality source: {path}')
                name = (repo / path).relative_to(helper.parent).as_posix()
                files[name] = sha256(_source_blob(repo, entries, path))
        if not has_package:
            # Absence is normal only before the split, not for a split wrapper
            # at a revision missing its implementation.
            require(_SOURCE_DOMAIN.encode('ascii') not in wrapper_bytes,
                    'missing historical neutrality source package for split wrapper')
            return wrapper

    require(bool(files), 'empty neutrality source package')
    files[helper.name] = wrapper
    return canonical_digest({_SOURCE_DOMAIN: files})


def qualification(context: dict, task: str, base: str, current: dict,
                  evidence: Evidence, helper: Path, test: Path, *, revision=None,
                  reference=None, check_link=True) -> tuple[dict, dict]:
    reference = fields(reference if reference is not None else context['qualifications'].get(task),
                       'helper_path helper_sha256 test_path test_sha256 qualification_receipt_path '
                       'qualification_receipt_sha256 source_identity', 'qualification reference')
    for role, path in (('helper', helper), ('test', test)):
        require(absolute_path(reference[role + '_path']) == path, f"wrong {role} path")
        relative = path.relative_to(evidence.repo).as_posix()
        if role == 'helper':
            digest = helper_source_digest(path, repo=evidence.repo, revision=revision)
        elif revision is None:
            digest = sha256(path.read_bytes())
        else:
            digest = sha256(_source_blob(evidence.repo, _git_entries(evidence.repo, revision), relative))
        require(digest == hex_digest(reference[role + '_sha256']), f"changed/unqualified {role} bytes")
    source = fields(reference['source_identity'],
                    'base_sha helper_sha256 test_sha256 scope_sources', 'qualified source identity')
    _commit(evidence.repo, source['base_sha'])
    require(subprocess.run([*_GIT, '-C', str(evidence.repo), 'merge-base', '--is-ancestor',
                           source['base_sha'], revision or 'HEAD'], capture_output=True).returncode == 0,
            'qualification source base ancestry mismatch')
    _same_identity(source, {'helper_sha256': reference['helper_sha256'],
                           'test_sha256': reference['test_sha256'],
                           'scope_sources': current['scope_sources']}, 'qualified source identity')
    receipt = evidence.json(reference['qualification_receipt_path'],
                            reference['qualification_receipt_sha256'])
    _schema(receipt, 'qualification receipt')
    origin_task = '10'  # Task19 consumes Task10's accepted qualification, not itself.
    expected = {k: reference[k] for k in ('helper_path', 'helper_sha256', 'test_path',
                                         'test_sha256', 'source_identity')}
    expected.update(run_id=context['run_id'], repo=str(evidence.repo), task_id=origin_task)
    _same_identity(receipt, expected, 'qualification receipt')
    _command_records(receipt.get('commands'), evidence)
    require(receipt['commands'][0]['argv'] == ['python3', 'tools/test_check_generated_neutrality.py'],
            'qualification did not run allocated suite')
    if task == '10':
        require(source['base_sha'] == base, 'stale qualification base')
    elif check_link:
        fields(reference, 'binding_path binding_sha256', 'task19 accepted qualification')
        binding = evidence.json(reference['binding_path'], reference['binding_sha256'])
        validate_binding(binding, evidence, context['run_id'], '10')
        bound = binding['qualification_reference']
        qualification_link(reference, bound, evidence, context['run_id'])
    return reference, receipt


def qualification_link(reference: dict, prior: dict, evidence: Evidence, run_id: str) -> None:
    """Follow explicit parent requalifications, never infer a link from new hashes.

    A requalification receipt retains prior_qualification_reference (the complete
    previous reference). Each edge pins that prior receipt's actual bytes.
    """
    keys = ('helper_path', 'helper_sha256', 'test_path', 'test_sha256',
            'qualification_receipt_path', 'qualification_receipt_sha256', 'source_identity')
    seen = set()
    while any(reference.get(k) != prior.get(k) for k in keys):
        digest = hex_digest(reference['qualification_receipt_sha256'])
        require(digest not in seen, 'cyclic qualification link')
        seen.add(digest)
        receipt = evidence.json(reference['qualification_receipt_path'], digest)
        _schema(receipt, 'requalification receipt')
        _same_identity(receipt, dict(run_id=run_id, repo=str(evidence.repo), task_id='10',
                       **{k: reference[k] for k in (*keys[:4], 'source_identity')}), 'requalification receipt')
        _command_records(receipt.get('commands'), evidence)
        require(receipt['commands'][0]['argv'] == ['python3', 'tools/test_check_generated_neutrality.py'],
                'requalification did not run allocated suite')
        fields(receipt, 'prior_qualification_reference', 'missing linked requalification')
        reference = fields(receipt['prior_qualification_reference'], ' '.join(keys), 'prior qualification')
        previous = evidence.json(reference['qualification_receipt_path'], reference['qualification_receipt_sha256'])
        _same_identity(previous, {k: reference[k] for k in (*keys[:4], 'source_identity')}, 'prior qualification receipt')
    evidence.read(prior['qualification_receipt_path'], prior['qualification_receipt_sha256'])


def admit_finish(context: dict, task: str, evidence: Evidence, helper: Path, test: Path) -> dict:
    repo = evidence.repo
    bindings = {}
    for historical_task in ('10', '19'):
        binding = evidence.json(context['bindings'][historical_task])
        validate_binding(binding, evidence, context['run_id'], historical_task)
        dispatch = fields(context['dispatch_evidence'][historical_task],
            'native_dispatch_path dispatch_snapshot_path dispatch_snapshot_sha256', 'finish dispatch evidence')
        absolute_path(dispatch['native_dispatch_path'], exists=False)
        require(dispatch['native_dispatch_path'] != dispatch['dispatch_snapshot_path'],
                'snapshot aliases mutable native dispatch')
        _same_identity(binding, dispatch, 'finish binding dispatch')
        require(context['dispatches'][historical_task] == binding['native_dispatch_path'],
                'wrong finish native dispatch path')
        receipt = evidence.json(binding['receipt_path'], binding['receipt_sha256'])
        envelope = evidence.json(context['prelaunch'][historical_task], receipt['envelope_sha256'])
        _same_identity(envelope, {k: binding[k] for k in ('run_id', 'repo', 'task_id', 'wave',
                       'base_sha', 'native_dispatch_path', 'dispatch_snapshot_path',
                       'dispatch_snapshot_sha256')}, 'finish prelaunch envelope')
        _schema(envelope, 'finish prelaunch envelope')
        before_scope = derive_scope(repo, binding['base_sha'])
        baseline_before = git_manifest(repo, binding['base_sha'], receipt['output_rules'])
        _same_identity(envelope, dict(scope_sources=before_scope['scope_sources'],
            output_rules=before_scope['output_rules'], before_manifest=baseline_before['manifest'],
            before_manifest_sha256=baseline_before['manifest_sha256']), 'finish prelaunch envelope')
        require(context['qualifications'][historical_task] == binding['qualification_reference'],
                'unbound historical qualification reference')
        bindings[historical_task] = binding
    historical_reference = fields(bindings['19']['qualification_reference'],
                                  'binding_path binding_sha256', 'task19 accepted qualification')
    require(historical_reference['binding_path'] == context['bindings']['10'], 'wrong task19 accepted binding link')
    require(evidence.json(historical_reference['binding_path'], historical_reference['binding_sha256'])
            == bindings['10'], 'mismatched task19 accepted binding link')
    qualification_link(historical_reference, bindings['10']['qualification_reference'], evidence, context['run_id'])
    historical_nine = evidence.json(bindings['10']['receipt_path'], bindings['10']['receipt_sha256'])
    require('nine_exercise' in historical_nine, 'missing historical task10 nine restoration evidence')
    fields(context, 'current_qualification', 'finish current qualification')
    current_scope = derive_scope(repo)
    reference, qualified = qualification(context, '19', context['finish_head'], current_scope,
        evidence, helper, test, reference=context['current_qualification'], check_link=False)
    qualification_link(reference, bindings['19']['qualification_reference'], evidence, context['run_id'])
    baseline = git_manifest(repo, context['finish_head'], current_scope['output_rules'])
    require(filesystem_manifest(repo, current_scope['output_rules']) == baseline,
            'dirty/untracked/ignored generated manifest at finish_head')
    # Finish reproduces a committed revision exactly, so a pre-existing
    # executable-mode drift from finish_head refuses before any generation.
    _require_executable_modes(repo, context['finish_head'], current_scope['output_rules'],
                              'finish admission')
    evidence.unchanged()
    return dict(context=context, evidence=evidence, task=task, baseline=baseline,
                current_scope=current_scope, rules=current_scope['output_rules'],
                qualification=reference, qualified=qualified,
                head=context['finish_head'], baseline_revision=context['finish_head'])


def admit_context(context_path: str, task: str, repo: Path,
                  helper: Path, test: Path) -> dict:
    repo = repo.resolve(strict=True)
    require(_git(repo, 'rev-parse', '--show-toplevel').decode().strip() == str(repo),
            'verification cwd must be repository root')
    path = absolute_path(context_path)
    context = _json_bytes(path.read_bytes(), str(path))
    _schema(context, 'caller context')
    fields(context, 'mode run_id repo evidence_root dispatches prelaunch dispatch_evidence qualifications',
           'caller context')
    require(context['mode'] in ('task', 'finish'), 'unknown context mode')
    require(isinstance(context['run_id'], str) and bool(context['run_id'].strip()), 'invalid run_id')
    require(absolute_path(context['repo']) == repo, 'wrong caller repo')
    root = absolute_path(context['evidence_root'])
    require(root.is_dir(), 'evidence_root is not a directory')
    evidence = Evidence(repo, root)
    evidence.read(str(path))
    tasks = (task,) if context['mode'] == 'task' else ('10', '19')
    for name in ('dispatches', 'prelaunch', 'dispatch_evidence', 'qualifications'):
        fields(context[name], ' '.join(tasks), f'context {name}')
    if context['mode'] == 'finish':
        fields(context, 'bindings finish_head', 'finish context')
        fields(context['bindings'], '10 19', 'finish bindings')
        require(_commit(repo, context['finish_head']) == _git(repo, 'rev-parse', 'HEAD').decode().strip(),
                'stale finish_head')
        return admit_finish(context, task, evidence, helper, test)
    dispatch = fields(context['dispatch_evidence'][task],
                      'native_dispatch_path dispatch_snapshot_path dispatch_snapshot_sha256', 'dispatch evidence')
    native = absolute_path(dispatch['native_dispatch_path'], exists=False)
    require(context['dispatches'][task] == str(native), 'wrong native dispatch path')
    require(dispatch['dispatch_snapshot_path'] != str(native), 'snapshot aliases mutable native dispatch')
    snapshot = evidence.json(dispatch['dispatch_snapshot_path'], dispatch['dispatch_snapshot_sha256'])
    base, wave, subject = _dispatch(snapshot, repo, context['run_id'], task)
    require(subprocess.run([*_GIT, '-C', str(repo), 'merge-base', '--is-ancestor', base, 'HEAD'],
                           capture_output=True).returncode == 0, 'dispatch base is not ancestor of HEAD')
    # Captured independently of the historical dispatch base: the qualified
    # source identity, this HEAD and the helper/test bytes are revalidated at
    # every actual regeneration boundary and before success emission.
    head = _git(repo, 'rev-parse', 'HEAD').decode().strip()
    before_scope, current_scope = derive_scope(repo, base), derive_scope(repo)
    rules = union_rules(before_scope, current_scope)
    baseline = git_manifest(repo, base, rules)
    envelope = evidence.json(context['prelaunch'][task])
    _schema(envelope, 'prelaunch envelope')
    identity = dict(run_id=context['run_id'], repo=str(repo), task_id=task, wave=wave,
                    base_sha=base, **dispatch)
    _same_identity(envelope, identity, 'prelaunch envelope')
    _same_identity(envelope, {'scope_sources': before_scope['scope_sources'],
                              'output_rules': before_scope['output_rules'],
                              'before_manifest': baseline['manifest'],
                              'before_manifest_sha256': baseline['manifest_sha256']}, 'prelaunch envelope')
    require(filesystem_manifest(repo, rules) == baseline, 'stale/dirty generated manifest before task verify')
    # Task/prelaunch admission is a named R5 comparison point: the working
    # generated tree must reproduce the dispatch base's Git executable modes,
    # not only its bytes. Byte equality does not imply executable-mode equality:
    # the byte manifest above only fixes the path set, so a byte-identical tree
    # can still refuse here on Git executable-mode drift.
    _require_executable_modes(repo, base, rules, 'task admission')
    reference, qualified = qualification(context, task, base, current_scope, evidence, helper, test)
    return dict(context=context, evidence=evidence, envelope=envelope,
                envelope_sha256=evidence.pins[context['prelaunch'][task]], identity=identity,
                baseline=baseline, rules=rules, current_scope=current_scope,
                qualification=reference, qualified=qualified, subject=subject,
                head=head, baseline_revision=base)


def _validate_nine(proof: dict, baseline: dict, rules: list[dict], evidence: Evidence) -> None:
    fields(proof, 'paths amendment before deleted after pre_removal_hashes restored_hashes command working_state',
           'nine exercise evidence')
    paths = proof['paths']
    require(isinstance(paths, list) and len(paths) == len(set(paths)) == 9,
            'incomplete nine exercise paths')
    require(proof['amendment'] is None and paths == list(NINE_PATHS), 'unamended historical nine paths required')
    hashes = {v['path']: v['sha256'] for v in baseline['manifest'] if v['path'] in paths}
    require(len(hashes) == 9 and proof['pre_removal_hashes'] == hashes
            and proof['restored_hashes'] == hashes, 'wrong nine restoration hashes')
    require(proof['before'] == baseline and proof['after'] == baseline, 'wrong complete nine manifests')
    deleted = _manifest([v for v in baseline['manifest'] if v['path'] not in paths])
    require(proof['deleted'] == deleted, 'wrong nine deleted manifest')
    _command_records([proof['command']], evidence)
    require(proof['command']['argv'] == ['bash', 'tools/regen-all.sh'], 'wrong nine regeneration command')
    _validate_states([proof['working_state']], rules)


def _validate_states(states: list[dict], rules: list[dict]) -> None:
    for state in states:
        fields(state, 'before after before_sha256 after_sha256 out_of_domain', 'working-state evidence')
        for role in ('before', 'after'):
            require(canonical_digest(state[role]) == state[role + '_sha256'], 'wrong working-state digest')
        changes = set(state['before']) | set(state['after'])
        require(state['out_of_domain'] == [] and all(_in_domain(p, rules) for p in changes
            if state['before'].get(p) != state['after'].get(p)), 'out-of-domain working-state evidence')


def _validate_task_receipt(receipt: dict, admitted: dict, evidence: Evidence) -> None:
    _schema(receipt, 'task receipt')
    _same_identity(receipt, admitted['identity'], 'task receipt')
    expected = dict(envelope_sha256=admitted['envelope_sha256'],
                    scope_sources=admitted['current_scope']['scope_sources'],
                    output_rules=admitted['rules'], qualification_reference=admitted['qualification'],
                    helper_sha256=admitted['qualification']['helper_sha256'],
                    test_sha256=admitted['qualification']['test_sha256'],
                    before_manifest=admitted['baseline']['manifest'],
                    before_manifest_sha256=admitted['baseline']['manifest_sha256'],
                    after_manifest=admitted['baseline']['manifest'],
                    after_manifest_sha256=admitted['baseline']['manifest_sha256'])
    _same_identity(receipt, expected, 'task receipt')
    _command_records(receipt.get('commands'), evidence)
    require(len(receipt['commands']) == 2 and all(
        c['argv'] == ['bash', 'tools/regen-all.sh'] for c in receipt['commands']),
        'missing repeat regeneration evidence')
    fields(receipt, 'code_delta code_delta_sha256 working_state', 'task receipt')
    require(canonical_digest(receipt['code_delta']) == receipt['code_delta_sha256'], 'wrong code delta digest')
    require(len(receipt['working_state']) == 2, 'missing regeneration preservation evidence')
    _validate_states(receipt['working_state'], admitted['rules'])
    if admitted.get('exercise_nine'):
        require('nine_exercise' in receipt, 'missing nine restoration evidence')
    if 'nine_exercise' in receipt:
        _validate_nine(receipt['nine_exercise'], admitted['baseline'], admitted['rules'], evidence)


def _coerced_id(value):
    """Pinned producer `coerceId` semantics as a comparable identity key.

    The pinned producer's `coerceId = (v) => (/^-?[0-9]+$/.test(String(v)) ? Number(v) : v)`
    turns an integral spelling into a number and keeps every other value as it
    is. Booleans, null and containers are never stringified into an identity;
    they produce a key that cannot equal a real task id instead of collapsing.
    """
    if type(value) is int:
        return ('number', value)
    if type(value) is float:
        return ('number', int(value) if value.is_integer() else value)
    if isinstance(value, str):
        if re.fullmatch(r'-?\d+', value) is not None:
            return ('number', int(value))
        return ('string', value)
    return ('invalid', None)


def _task_id_list(value, label: str) -> list:
    require(isinstance(value, list), f'{label} must be a list')
    keys = [_coerced_id(item) for item in value]
    require(all(key[0] != 'invalid' for key in keys), f'{label}: unusable task identity')
    require(len(set(keys)) == len(keys), f'{label}: duplicate/conflicting task identity')
    return keys


def _completion_stamp(collection: dict) -> bool:
    """A recorded collection carries its completion time; a stamp is not success."""
    value = collection.get('completed_at')
    return isinstance(value, str) and bool(value.strip())


def _retained_result_success(collection: dict, retained: dict, requested) -> None:
    """Validate the retained dispatched result's requested-task digest.

    A record carrying `result` keeps the result it was dispatched with, whether
    that is a marker-cleared re-drive or an ordinary recorded success. The note
    is never authority for that success; the structured digest is, and its
    identity must agree with the record it is stored in. Only the source-read
    optional inner identity is compared when present: an absent inner run, wave
    or base is not a defect, and no mandatory inner field is required here.
    """
    for name in ('run_id', 'wave'):
        if name in retained:
            require(retained[name] == collection.get(name),
                    f'retained result {name} disagrees with the collection record')
    review = retained.get('review_context')
    if isinstance(review, dict) and 'base_sha' in review:
        require(review['base_sha'] == collection['review_context']['base_sha'],
                'retained result base disagrees with the collection record')
    tasks = retained.get('tasks')
    require(isinstance(tasks, list) and bool(tasks), 'retained result has no task digests')
    digests = []
    for item in tasks:
        require(isinstance(item, dict), 'malformed retained result task entry')
        digest = item.get('digest')
        digest = item if digest is None else digest
        require(isinstance(digest, dict), 'malformed retained result task digest')
        digests.append(digest)
    matches = [digest for digest in digests
               if _coerced_id(digest.get('task_id')) == requested]
    require(len(matches) == 1,
            'ambiguous/absent requested-task digest in the retained result')
    require(matches[0].get('status') == 'done',
            'retained result does not record the requested task as done')


def _recorded_task_success(collection: dict, task: str) -> None:
    """Require actual recorded completion of the requested task.

    Identity equality alone never proves collection. Two source shapes are
    recognized: the ordinary `record_outcome` membership the pinned producer
    writes when it closes `pending`, and the marker-cleared re-drive that keeps
    its dispatched result. Pending, record-error-only, a free-form note, and a
    failed/absent/ambiguous requested-task digest all refuse. A retained
    historical `record_error` beside a successful current outcome is legitimate.
    An ordinary success checks every failed entry's identity and, when the record
    also carries a `result`, that retained result's coherence.
    """
    requested = _coerced_id(task)
    require(collection.get('status') == 'recorded',
            'native collection is not recorded: no successful requested-task record')
    require(_completion_stamp(collection), 'recorded collection has no completion timestamp')
    outcome = collection.get('record_outcome')
    if isinstance(outcome, dict) and 'recorded' in outcome:
        recorded = _task_id_list(outcome['recorded'], 'record_outcome.recorded')
        require(requested in recorded, 'requested task is not in record_outcome.recorded')
        failed = outcome.get('failed', [])
        require(isinstance(failed, list), 'record_outcome.failed must be a list')
        for entry in failed:
            require(isinstance(entry, dict), 'malformed record_outcome.failed entry')
            identity = _coerced_id(entry.get('id'))
            # The pinned producer formats every failed entry with the key `id`.
            # An unusable value is refused rather than silently evaluating as
            # another task, and no alias is invented for this shape.
            require(identity[0] != 'invalid', 'unusable record_outcome.failed task identity')
            require(identity != requested,
                    'record_outcome reports the requested task as failed')
        if 'result' in collection:
            # The pinned serializer writes the supplied record verbatim and
            # inserts no default `result`, so absence stays an ordinary success
            # while a present value is a retained result that must be coherent.
            # A present null/nonobject is malformed, not another spelling of
            # absence.
            retained = collection['result']
            require(isinstance(retained, dict), 'malformed retained result beside recorded outcome')
            _retained_result_success(collection, retained, requested)
        return
    retained = collection.get('result')
    if isinstance(outcome, dict) and set(outcome) == {'note'} and isinstance(retained, dict):
        require(isinstance(outcome['note'], str) and bool(outcome['note'].strip()),
                'recovery outcome note is missing')
        _retained_result_success(collection, retained, requested)
        return
    raise NeutralityError('native collection holds no successful requested-task evidence')


def validate_binding(binding: dict, evidence: Evidence, run_id: str, task: str) -> None:
    """Consume a parent postcollection binding, never synthesize acceptance."""
    _schema(binding, 'parent binding')
    fields(binding, 'wave native_dispatch_path dispatch_snapshot_path dispatch_snapshot_sha256 base_sha '
                    'receipt_path receipt_sha256 qualification_reference accepted_code_commit accepted_code_tree '
                    'native_collection_evidence_path native_collection_evidence_sha256 code_delta_sha256 '
                    'generated_after_manifest_sha256', 'parent binding')
    _same_identity(binding, dict(run_id=run_id, repo=str(evidence.repo), task_id=task), 'parent binding')
    absolute_path(binding['native_dispatch_path'], exists=False)
    require(binding['native_dispatch_path'] != binding['dispatch_snapshot_path'],
            'binding snapshot aliases mutable native dispatch')
    snapshot = evidence.json(binding['dispatch_snapshot_path'], binding['dispatch_snapshot_sha256'])
    base, wave, subject = _dispatch(snapshot, evidence.repo, run_id, task)
    require(binding['base_sha'] == base and binding['wave'] == wave, 'binding dispatch identity mismatch')
    accepted = _commit(evidence.repo, binding['accepted_code_commit'])
    require(_git(evidence.repo, 'rev-parse', accepted + '^{tree}').decode().strip()
            == hex_digest(binding['accepted_code_tree'], 40), 'wrong accepted code tree')
    for descendant in (accepted, _git(evidence.repo, 'rev-parse', 'HEAD').decode().strip()):
        ancestor = base if descendant == accepted else accepted
        require(subprocess.run([*_GIT, '-C', str(evidence.repo), 'merge-base', '--is-ancestor', ancestor, descendant],
                               capture_output=True).returncode == 0, 'binding ancestry mismatch')
    collection = evidence.json(binding['native_collection_evidence_path'],
                               binding['native_collection_evidence_sha256'])
    _dispatch(collection, evidence.repo, run_id, task)
    require(collection['wave'] == wave and collection['review_context']['base_sha'] == base,
            'wrong native collection identity')
    for name in ('key', 'attempt', 'wave_token'):
        if name in snapshot:
            require(collection.get(name) == snapshot[name], f'wrong collection {name}')
    _recorded_task_success(collection, task)
    receipt = evidence.json(binding['receipt_path'], binding['receipt_sha256'])
    _schema(receipt, 'bound task receipt')
    _same_identity(receipt, {k: binding[k] for k in ('run_id', 'repo', 'task_id', 'wave', 'base_sha',
                   'native_dispatch_path', 'dispatch_snapshot_path', 'dispatch_snapshot_sha256',
                   'qualification_reference', 'code_delta_sha256')}, 'bound task receipt')
    require(canonical_digest(receipt['code_delta']) == binding['code_delta_sha256'], 'bound code delta mismatch')
    before_scope, scope = derive_scope(evidence.repo, base), derive_scope(evidence.repo, accepted)
    rules = union_rules(before_scope, scope)
    require(receipt['output_rules'] == rules, 'unbound historical output rules')
    baseline = git_manifest(evidence.repo, base, rules)
    reference = binding['qualification_reference']
    qualified_reference, qualified = qualification(dict(run_id=run_id), '19', base, scope,
        evidence, evidence.repo / 'tools/check-generated-neutrality.py',
        evidence.repo / 'tools/test_check_generated_neutrality.py', revision=accepted,
        reference=reference, check_link=False)
    if task == '10':
        require(reference['source_identity']['base_sha'] == base, 'stale bound qualification base')
    _validate_task_receipt(receipt, dict(identity={k: binding[k] for k in ('run_id', 'repo', 'task_id',
        'wave', 'base_sha', 'native_dispatch_path', 'dispatch_snapshot_path', 'dispatch_snapshot_sha256')},
        envelope_sha256=receipt['envelope_sha256'], current_scope=scope, rules=rules,
        baseline=baseline, qualification=qualified_reference), evidence)
    require(receipt.get('qualification_commands') == qualified['commands'], 'unbound qualification commands')
    for revision, prefix in ((base, 'before'), (accepted, 'after')):
        actual = git_manifest(evidence.repo, revision, rules)
        require(receipt[prefix + '_manifest'] == actual['manifest'] and
                receipt[prefix + '_manifest_sha256'] == actual['manifest_sha256'], 'bound generated manifest mismatch')
    require(binding['generated_after_manifest_sha256'] == receipt['after_manifest_sha256'],
            'binding generated digest mismatch')
    # Independent of the byte-only manifest: accepted generated executable-mode
    # drift is refused outright. An accurate task code delta records the change
    # (the ownership rule below still requires that accounting) but recording is
    # not neutrality, so it cannot license the accepted binding.
    base_modes = _git_executable_modes(evidence.repo, base, rules)
    accepted_modes = _git_executable_modes(evidence.repo, accepted, rules)
    drifted = sorted(path for path in set(base_modes) & set(accepted_modes)
                     if base_modes[path] != accepted_modes[path])
    require(not drifted,
            'accepted generated executable-mode drift: ' + ', '.join(drifted))
    entries = _git_entries(evidence.repo, accepted)
    actual_delta = _code_delta(evidence.repo, base, {
        p: _git_file_state(evidence.repo, entry[0], entry[2]) for p, entry in entries.items()})
    require(isinstance(receipt['code_delta'], list), 'invalid bound code delta')
    paths = [relative_path(c['path']) for c in receipt['code_delta']]
    require(paths == sorted(set(paths)), 'duplicate/unsorted bound code delta')
    require(all(c in actual_delta for c in receipt['code_delta']), 'bound before/after code delta mismatch')
    declarations = subject.get('files')
    if declarations is None:
        payload = snapshot.get('payload', [])
        matches = [v for v in payload if isinstance(v, dict) and str(v.get('id')) == task]
        require(len(matches) == 1, 'missing task intended scope')
        declarations = matches[0].get('files')
    require(isinstance(declarations, list) and bool(declarations), 'missing task intended scope')
    declared = [relative_path(p.rstrip('/')) for p in declarations]
    mandatory = {s['path'] for s in scope['scope_sources']} | {
        'tools/check-generated-neutrality.py', 'tools/test_check_generated_neutrality.py'}
    for change in actual_delta:
        p = change['path']
        owned = p in mandatory or any(p == d or p.startswith(d + '/') for d in declared)
        owned = owned or p.startswith(('schemas/', f'tools/{_SOURCE_PACKAGE}/'))
        owned = owned or any(p.startswith(r['root'] + '/') for r in rules)
        require(not owned or change in receipt['code_delta'], f'unaccounted task change: {p}')
    for change in receipt['code_delta']:
        path = relative_path(change['path'])
        current = entries.get(path)
        actual = sha256(_git(evidence.repo, 'cat-file', 'blob', current[2])) if current else None
        require(change['after_sha256'] == actual, f'accepted code differs from tested bytes: {path}')
