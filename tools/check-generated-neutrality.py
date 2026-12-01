#!/usr/bin/env python3
"""Generated-neutrality scope, context admission and replay (stages 1–3b).

This is deliberately not a shell/Rust interpreter. Only the audited regeneration
recipe grammar and output-relative emitter path grammar are understood. A new
construct must be qualified here before it can supply ownership evidence.
Task mode consumes explicit parent evidence and creates separate immutable receipts.
Finish validates historical bindings then independently regenerates current schemas.
The exact nine-file exercise retains removal/restoration evidence in both modes.
Manifest digests hash UTF-8 canonical JSON (sorted keys, compact separators),
without a trailing newline. File digests hash the actual bytes, not git blob IDs.

Full replay needs caller-supplied qualification context (--context).
Synthetic qualification tests run independently of that context.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import stat
import subprocess
import sys


# Helper qualification digest: openxcvr-neutrality-helper-source-v1.
# A path-based import need not have the wrapper directory on sys.path.
_WRAPPER = Path(__file__).resolve()
_tools = str(_WRAPPER.parent)


def _require_clean_source_tree(tools_dir: Path) -> None:
    """Refuse symlinks, bytecode caches, or non-.py files before importing."""
    ns_dir = tools_dir / 'maintainer_tools'
    pkg_dir = ns_dir / 'neutrality'
    for directory in (ns_dir, pkg_dir):
        try:
            mode = directory.lstat().st_mode
        except OSError as exc:
            raise ImportError(f'missing neutrality source directory: {directory}') from exc
        if not stat.S_ISDIR(mode):
            raise ImportError(f'non-directory/symlink neutrality source directory: {directory}')
    stack = [pkg_dir]
    while stack:
        current = stack.pop()
        for entry in current.iterdir():
            mode = entry.lstat().st_mode
            if stat.S_ISDIR(mode):
                if entry.name == '__pycache__':
                    raise ImportError(f'unbound bytecode cache in neutrality package: {entry}')
                stack.append(entry)
            elif stat.S_ISREG(mode):
                if not entry.name.endswith('.py'):
                    raise ImportError(f'non-python file in neutrality package: {entry}')
            else:
                raise ImportError(f'non-file/symlink in neutrality package: {entry}')


_require_clean_source_tree(_WRAPPER.parent)
sys.path.insert(0, _tools)

# Re-export the original import-facing names; implementation lives in the package.
_previous_bytecode_setting = sys.dont_write_bytecode
sys.dont_write_bytecode = True  # Imports must not dirty a checkout being verified.
try:
    from maintainer_tools.neutrality.common import (
        _command_records, _commit, _dispatch, _encoded, _git, _GIT, _git_entries, _json_bytes,
        _same_identity, _schema, absolute_path, canonical_digest, checked_path, create_only,
        Evidence, fields, hex_digest, NeutralityError, relative_path, require, sha256,
    )
    from maintainer_tools.neutrality.scope import (
        _audit_emitter, _balanced, _emitter_language_guard, _inert_echo, _inert_echo_text,
        _manifest, _rust_argument, _rust_path, _SHELL_BOILERPLATE, _shell_recipe, derive_scope,
        filesystem_manifest, git_manifest, Sources, union_rules, validate_rules,
    )
    from maintainer_tools.neutrality.workspace import (
        _build_exclusions, _cargo_environment, _code_delta, _git_executable, _git_executable_modes,
        _git_file_state, _gitfile_target, _in_domain, _LAUNCH_ENVIRONMENT, _launch_overrides,
        _LAUNCH_OVERRIDES, _LAUNCH_TARGET_OVERRIDE, _metadata_entries, _mode_drift,
        _refuse_launch_overrides, _require_executable_modes, _working_files,
        _worktree_executable_modes, NINE_PATHS,
    )
    from maintainer_tools.neutrality.recovery import (
        _directory, _exact, _integer, _lexical_absolute, _local_filesystem, _overlap, _PENDING,
        _private_file, _private_json, _PrivateDirectory, _RECOVERY, _recovery_identity,
        _rename_private, _require_evidence_disjoint, _stable_stat, _SUFFIX, PrivateRecovery,
    )
    from maintainer_tools.neutrality.qualification import (
        _coerced_id, _completion_stamp, _recorded_task_success, _retained_result_success,
        _task_id_list, _validate_nine, _validate_states, _validate_task_receipt, admit_context,
        admit_finish, helper_source_digest, qualification, qualification_link, validate_binding,
    )
    from maintainer_tools.neutrality.verification import (
        _DeferredInterrupt, _DeferringSIGINT, _exercise_nine, _interrupt_guarded, _leased,
        _nine_selection, _regenerate, _require_admitted_identity, _sigint_guard, verify_finish,
        verify_task,
    )
finally:
    sys.dont_write_bytecode = _previous_bytecode_setting
    sys.path.remove(_tools)

# A cached module or a competing namespace must not make us qualify one
# checkout's sources while running another's implementation.
for _name, _module in tuple(sys.modules.items()):
    if _name.startswith('maintainer_tools.neutrality.'):
        _source = _WRAPPER.parent.joinpath(*_name.split('.')).with_suffix('.py')
        if getattr(_module, '__file__', None) != str(_source):
            raise ImportError(f'neutrality module not loaded from {_source}')


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest='command', required=True)
    verify = subcommands.add_parser('verify', help='verify explicit parent-qualified task neutrality')
    verify.add_argument('--task', choices=('10', '19'), required=True)
    verify.add_argument('--context', required=True)
    verify.add_argument('--exercise-nine', action='store_true')
    export = subcommands.add_parser('recovery-export', help='export validated originals without source writes')
    export.add_argument('--repo', required=True)
    export.add_argument('--origin', required=True)
    export.add_argument('--snapshot', required=True)
    export.add_argument('--destination', required=True)
    finalize = subcommands.add_parser('recovery-finalize', help='account for originals without restoring source')
    finalize.add_argument('--repo', required=True)
    finalize.add_argument('--snapshot', required=True)
    args = parser.parse_args(argv)
    try:
        if args.command != 'verify':
            with PrivateRecovery(Path(args.repo), getattr(args, 'origin', None)) as recovery:
                location = (recovery.export(args.snapshot, args.destination) if args.command == 'recovery-export'
                            else recovery.finalize(args.snapshot))
                print(f'OK: private {args.command}; origin {recovery.origin}; acquisition {args.snapshot}; {location}')
            return 0
        require(not args.exercise_nine or args.task == '10', 'nine exercise is task10-only')
        helper = _WRAPPER
        admitted = admit_context(args.context, args.task, Path.cwd(), helper,
                                 helper.with_name('test_check_generated_neutrality.py'))
        receipt = (verify_finish(admitted, args.exercise_nine) if admitted['context']['mode'] == 'finish'
                   else verify_task(admitted, args.exercise_nine))
        print('OK: ' + admitted['context']['mode'] + ' neutrality verified; generated manifest '
              + receipt['after_manifest_sha256'])
        return 0
    except (NeutralityError, OSError, UnicodeError, ValueError, KeyError, TypeError) as error:
        print(f'ERROR: --context or recovery input: {error}', file=sys.stderr)
        return 2


if __name__ == '__main__':
    raise SystemExit(main())
