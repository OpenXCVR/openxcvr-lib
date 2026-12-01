"""Derive and inventory generated output scope from the audited recipes and emitters."""

from __future__ import annotations

import os
from pathlib import Path, PurePosixPath
import re
import stat

from .common import (
    _git, _git_entries, canonical_digest, checked_path, NeutralityError, relative_path, sha256,
)


class Sources:
    """Read the same rule sources from the filesystem or a pinned git tree."""

    def __init__(self, repo: Path, revision: str | None):
        self.repo = Path(repo).resolve(strict=True)
        self.revision = revision
        self.hashes = {}
        self.tree = None
        if revision is not None:
            # Resolve once, avoiding mutable refs during subsequent reads.
            self.revision = _git(self.repo, "rev-parse", "--verify",
                                 f"{revision}^{{tree}}").decode().strip()
            self.tree = _git_entries(self.repo, self.revision)

    def paths(self, pattern: str) -> list[str]:
        if '/**/' in pattern:
            prefix, suffix = pattern.split('/**/', 1)
            if self.tree is not None:
                for path, (mode, _, _) in self.tree.items():
                    if (path == prefix or prefix.startswith(path + '/')
                            or path.startswith(prefix + '/')) and mode in ('120000', '160000'):
                        raise NeutralityError(f"non-file emitter source tree: {path}")
                return sorted(p for p in self.tree if p.startswith(prefix + '/')
                              and PurePosixPath(p).match(suffix))
            base = checked_path(self.repo, prefix)
            paths = []
            for directory, children, files in os.walk(base):
                for child in children:
                    checked_path(self.repo, (Path(directory) / child).relative_to(self.repo).as_posix())
                for name in files:
                    path = (Path(directory) / name).relative_to(self.repo).as_posix()
                    checked_path(self.repo, path)
                    if PurePosixPath(path).match(suffix):
                        paths.append(path)
            return sorted(paths)
        if self.tree is not None:
            return sorted(p for p in self.tree if PurePosixPath(p).match(pattern))
        return sorted(p.relative_to(self.repo).as_posix()
                      for p in self.repo.glob(pattern))

    def read(self, path: str) -> str:
        relative_path(path)
        if self.tree is not None:
            entry = self.tree.get(path)
            if entry is None or entry[0] not in ("100644", "100755"):
                raise NeutralityError(f"missing/non-file rule source: {path}")
            data = _git(self.repo, "cat-file", "blob", entry[2])
        else:
            source = checked_path(self.repo, path)
            if not source.is_file():
                raise NeutralityError(f"missing/non-file rule source: {path}")
            data = source.read_bytes()
        self.hashes[path] = sha256(data)
        return data.decode("utf-8")


# Every non-output logical line of the existing recipes is accounted for. In
# particular, arbitrary commands, redirects, eval/source, and assignments are
# not accepted as harmless boilerplate. Comments do not declare output domains.
_SHELL_BOILERPLATE = [
    r'set -euo pipefail',
    re.escape('REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"'),
    re.escape('SPECS=("${@}")'),
    re.escape('if [[ ${#SPECS[@]} -eq 0 ]]; then'),
    r'SPECS=\([a-z0-9 -]+\)', r'fi', r'done', r'esac', r'case "\$(?:spec|lang)" in',
    re.escape('cd "$REPO_ROOT"'), re.escape('for spec in "${SPECS[@]}"; do'),
    r'for lang in [a-z ]+; do',
    r'cmis\|sff-8636\|sff-8472\)(?: ;;)?', r'\*\)',
    r'\*\) echo "Unknown spec: \$spec" >&2; exit 1 ;;',
    r'exit 1', r';;',
    r'regen_spec\(\) \{', r'\}', re.escape('local spec="$1" crate="$2"'),
    re.escape('cargo fmt -p "$crate"'),
]


def _inert_echo_text(text: str) -> bool:
    """True only for literal echo content and simple variable references.

    The recipe grammar describes an intentionally inert progress message, not a
    shell string. Command substitution, backticks, array/parameter expansions
    beyond a plain named reference, escapes and process substitution are never
    inert output, so they fail closed instead of being trusted to an `echo`
    prefix. A recognizer that cannot establish inertness refuses.
    """
    index = 0
    while index < len(text):
        character = text[index]
        if character == '$':
            match = re.match(r'\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)',
                             text[index:])
            if match is None:
                return False
            index += match.end()
            continue
        if character in '\\`"\n' or (character in '<>' and index + 1 < len(text)
                                      and text[index + 1] == '('):
            return False
        index += 1
    return True


def _inert_echo(line: str) -> bool:
    """Recognize `echo "<inert text>"` with an optional stderr redirection."""
    prefix = 'echo "'
    if not line.startswith(prefix):
        return False
    rest = line[len(prefix):]
    close = rest.find('"')
    if close < 0:
        return False
    return rest[close + 1:] in ('', ' >&2') and _inert_echo_text(rest[:close])


def _shell_recipe(text: str, source: str) -> tuple[list[tuple[str, str]], list[str]]:
    """Return (language, dedicated root) declarations and child recipe names."""
    lines = re.sub(r"\\\n[ \t]*", " ", text).splitlines()
    declarations, children, loops, invocations = [], [], [], []
    rust_template = None
    current_lang = PurePosixPath(source).stem.removeprefix("regen-")
    blocks, loop_stack, dispatch_loops, output_loops = [], [], [], []
    first_command = True
    for raw in lines:
        line = re.sub(r'[ \t]+', ' ', raw.strip())
        if not line or line.startswith("#"):
            continue
        # C11: without fail-fast, a failing generator followed by a later
        # successful command exits 0 over unchanged generated bytes.
        if first_command and line != 'set -euo pipefail':
            raise NeutralityError(f"recipe must set -euo pipefail before its first command: {source}")
        first_command = False
        opener = None
        if line.startswith('for ') and line.endswith('; do'):
            opener = 'done'
        elif line.startswith('if ') and line.endswith('; then'):
            opener = 'fi'
        elif line.startswith('case ') and line.endswith(' in'):
            opener = 'esac'
        elif line == 'regen_spec() {':
            opener = '}'
        if opener:
            blocks.append(opener)
            match = re.fullmatch(r'for lang in ([a-z ]+); do', line)
            loop_stack.append(len(loops) if match else None)
            if match:
                languages = match[1].split()
                if len(languages) != len(set(languages)):
                    raise NeutralityError(f"ambiguous language loop: {source}")
                loops.append(languages)
        elif line in ('done', 'fi', 'esac', '}'):
            if not blocks or blocks.pop() != line:
                raise NeutralityError(f"unbalanced recipe structure: {source}: {line}")
            loop_stack.pop()
        elif re.match(r'(?:[a-z0-9|*-]+)\)', line) and (not blocks or blocks[-1] != 'esac'):
            raise NeutralityError(f"unresolved recipe case: {source}: {line}")
        match = re.fullmatch(r'(?:([a-z]+)\) )?OUT="\$REPO_ROOT/([^"\n]+)"(?: ;;)?', line)
        if match:
            declarations.append((match[1] or current_lang, match[2]))
            continue
        if line == 'local out="$REPO_ROOT/crates/$crate/src/generated"':
            if rust_template is not None:
                raise NeutralityError(f"duplicate Rust output template: {source}")
            rust_template = 'crates/{crate}/src/generated'
            continue
        match = re.fullmatch(r'([a-z0-9-]+)\)\s+regen_spec ([a-z0-9-]+) ([a-z0-9-]+) ;;', line)
        if match:
            if match[1] != match[2] or rust_template is None:
                raise NeutralityError(f"unresolved regen_spec invocation: {source}: {line}")
            declarations.append(("rust", rust_template.format(crate=match[3])))
            continue
        if line.startswith("cargo run "):
            # Account for the entire command, not just a --out substring.
            match = re.fullmatch(
                r'cargo run -q -p openxcvr-codegen -- generate '
                r'(?:--schemas "\$REPO_ROOT/schemas" )?--spec "\$spec" '
                r'(?:(?:--lang ("\$lang"|[a-z]+) --out "\$(OUT|out)")'
                r'|(?:--out "\$(OUT|out)" --lang ("\$lang"|[a-z]+)))', line)
            if not match:
                raise NeutralityError(f"unparsed generation invocation: {source}: {line}")
            invocations.append((match[1] or match[4], match[2] or match[3]))
            if source.endswith('regen-all.sh'):
                active = [i for i in loop_stack if i is not None]
                if len(active) != 1:
                    raise NeutralityError(f"unresolved output language loop: {source}")
                output_loops.append(active[0])
            continue
        if line == '"$REPO_ROOT/tools/regen-$lang.sh" "${SPECS[@]}"':
            active = [i for i in loop_stack if i is not None]
            if len(active) != 1:
                raise NeutralityError(f"unresolved child dispatch loop: {source}")
            dispatch_loops.append(active[0])
            children.append("$lang")
            continue
        if _inert_echo(line):
            continue
        if not any(re.fullmatch(pattern, line) for pattern in _SHELL_BOILERPLATE):
            raise NeutralityError(f"unparsed regeneration source: {source}: {line}")
    if blocks:
        raise NeutralityError(f"unclosed recipe structure: {source}")
    if not declarations or not invocations:
        raise NeutralityError(f"missing output declarations/invocation: {source}")
    if len(declarations) != len(set(declarations)):
        raise NeutralityError(f"duplicate output declarations: {source}")
    if source.endswith("regen-all.sh"):
        if (children != ["$lang"] or len(loops) != 2 or len(output_loops) != 1
                or dispatch_loops == output_loops):
            raise NeutralityError(f"unresolved child/language loops: {source}")
        children = [f"tools/regen-{lang}.sh" for lang in loops[dispatch_loops[0]]]
        if sorted(loops[output_loops[0]]) != sorted(lang for lang, _ in declarations):
            raise NeutralityError(f"unresolved output language cases: {source}")
        expected = [('"$lang"', 'OUT')]
    else:
        if loops or children:
            raise NeutralityError(f"unexpected child/language loop: {source}")
        expected = [(current_lang, 'out' if current_lang == 'rust' else 'OUT')]
        if any(lang != current_lang for lang, _ in declarations):
            raise NeutralityError(f"ambiguous language ownership: {source}")
    if invocations != expected:
        raise NeutralityError(f"output declarations do not bind invocation: {source}")
    return declarations, children


def _balanced(text: str, start: int) -> tuple[str, int]:
    """Read paired delimiters, respecting Rust strings; return body/end."""
    opening = text[start]
    closing = {'(': ')', '{': '}', '[': ']'}[opening]
    depth, quoted, escaped = 1, False, False
    for index in range(start + 1, len(text)):
        char = text[index]
        if quoted:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                quoted = False
        elif char == '"':
            quoted = True
        elif char == opening:
            depth += 1
        elif char == closing:
            depth -= 1
            if depth == 0:
                return text[start + 1:index], index + 1
    raise NeutralityError("unbalanced emitter declaration")


def _rust_argument(argument: str) -> None:
    argument = argument.strip()
    if argument in ("&header_rel", "sub"):
        return
    if argument.startswith('format!('):
        body, end = _balanced(argument, len('format!'))
        if end != len(argument):
            raise NeutralityError(f"unresolved emitter format: {argument}")
        match = re.fullmatch(r'"([^"\\]+)"(?:\s*,\s*(.+))?', body, re.S)
        if not match or (match[2] is None and match[1] != '{file_stem}.c') or (
                match[2] is not None and match[2].strip() not in (
                    'schema.id', 'page.id', 'rev.dirname()',
                    'camel_to_snake(&schema.id)', 'JavaNaming.type_name(&schema.id)')):
            raise NeutralityError(f"unresolved emitter format: {argument}")
        value = re.sub(r'\{[^{}]*\}', '*', match[1])
    else:
        match = re.fullmatch(r'"([^"\\]+)"', argument)
        if not match:
            raise NeutralityError(f"unresolved emitter path component: {argument}")
        value = match[1]
    relative_path(value)


def _rust_path(expression: str) -> None:
    expression = expression.strip().removeprefix('&')
    match = re.match(r'(out_dir|out|dir)\b', expression)
    if not match:
        raise NeutralityError(f"unresolved emitter destination: {expression}")
    rest = expression[match.end():].strip()
    while rest:
        match = re.match(r'\.join\s*\(', rest)
        if not match:
            raise NeutralityError(f"unresolved emitter destination: {expression}")
        argument, end = _balanced(rest, match.end() - 1)
        _rust_argument(argument)
        rest = rest[end:].strip()


def _audit_emitter(text: str, source: str) -> list[str]:
    """Validate every filesystem declaration and the variables feeding writes.

    Path expressions may only remain under the caller's output root. Unknown
    filesystem APIs or destination syntax are rejected, even if existing writes
    still parse. This includes newly introduced writers in other emitter files.
    """
    text = re.sub(r'"(?:\\.|[^"\\])*"|/\*.*?\*/|//[^\n]*',
                  lambda m: m[0] if m[0].startswith('"') else ' ', text, flags=re.S)
    # Mask literals before token checks: generated code strings are not APIs.
    tokens = re.sub(r'"(?:\\.|[^"\\])*"', lambda m: ' ' * len(m[0]), text, flags=re.S)
    if re.search(r'\b(?:Command|File|OpenOptions|TcpStream|UdpSocket|UnixStream|UnixDatagram)\b'
                 r'|\b(?:process|libc|unsafe)\b|\buse\s+std::(?:io|net|os)\b', tokens):
        raise NeutralityError(f"unresolved non-fs write channel: {source}")
    declarations = []
    calls = list(re.finditer(r'(?:std::)?fs::([A-Za-z_]+)\s*\(', text))
    if re.search(r'\b(?:File|OpenOptions)\s*::|\b(?:std::)?fs\s*::\s*\{'
                 r'|\buse\s+(?:std::)?fs\b|\buse\s+std::io\b', text):
        raise NeutralityError(f"unresolved filesystem API: {source}")
    if len(calls) != len(re.findall(r'\bfs\s*::', text)):
        raise NeutralityError(f"unresolved filesystem declaration: {source}")
    for call in calls:
        operation = call[1]
        if operation not in ('write', 'create_dir_all', 'read_dir'):
            raise NeutralityError(f"unresolved filesystem API {operation}: {source}")
        body, _ = _balanced(text, call.end() - 1)
        # First argument's separator is outside nested parentheses/strings.
        quoted, depth, separator = False, 0, len(body)
        for index, char in enumerate(body):
            if char == '"':
                quoted = not quoted
            elif not quoted:
                if char == '(':
                    depth += 1
                elif char == ')':
                    depth -= 1
                elif char == ',' and depth == 0:
                    separator = index
                    break
        destination = body[:separator].strip()
        if destination == '&out_file':
            assignments = re.findall(r'let out_file = (.*?);', text, flags=re.S)
            if not assignments:
                raise NeutralityError(f"unresolved out_file binding: {source}")
            for assignment in assignments:
                # Every branch must return a validated output-relative path.
                masked = re.sub(r'"(?:\\.|[^"\\])*"',
                                lambda m: ' ' * len(m[0]), assignment)
                branches = list(re.finditer(r'\{\s*(out\.join.*?)\s*\}', masked, re.S))
                if not branches:
                    raise NeutralityError(f"unresolved out_file branches: {source}")
                residue = assignment
                for branch in reversed(branches):
                    start, end = branch.span(1)
                    _rust_path(assignment[start:end])
                    residue = residue[:start] + 'DEST' + residue[end:]
                if not re.fullmatch(
                        r'\s*if \w+\s*\{\s*DEST\s*\}'
                        r'(?:\s*else if \w+\s*\{\s*DEST\s*\})*'
                        r'\s*else\s*\{\s*DEST\s*\}\s*', residue):
                    raise NeutralityError(f"unresolved out_file branches: {source}")
        else:
            _rust_path(destination)
        declarations.append(f'{operation}({destination})')
    # Audit aliases rather than assuming a variable called dir is inside out.
    if calls:
        # Only filesystem-owning functions use out/out_dir as paths. Other
        # emitters legitimately use a local String named out to build code.
        functions = []
        for fn in re.finditer(r'\bfn\s+\w+\s*\(', tokens):
            _, signature_end = _balanced(text, fn.end() - 1)
            body_start = tokens.find('{', signature_end)
            if body_start < 0:
                raise NeutralityError(f"unresolved emitter function: {source}")
            _, end = _balanced(text, body_start)
            functions.append((fn.start(), end, fn.end() - 1))
        regions = set()
        for call in calls:
            owners = [(start, end, params) for start, end, params in functions
                      if start < call.start() < end]
            if owners:
                start, end, params = min(owners)
                if any(start < other < end for other, _, _ in functions):
                    raise NeutralityError(f"nested filesystem-owning function: {source}")
                signature, _ = _balanced(text, params)
                names = re.findall(r'\b(out|out_dir|dir|sub|out_file|header_rel|file_stem)\b', signature)
                if names and (len(names) != 1 or names[0] not in ('out', 'out_dir') or
                              not re.search(r'\b' + names[0] + r'\s*:\s*&\s*'
                                            r'(?:std\s*::\s*path\s*::\s*)?Path\s*(?:,|$)', signature)):
                    raise NeutralityError(f"rebound emitter function parameter: {source}")
                regions.add((start, end))
            else:
                regions.add((0, len(text)))
        text = '\n'.join(text[start:end] for start, end in sorted(regions))
        protected = r'\b(?:out|out_dir|dir|sub|out_file|header_rel|file_stem)\b'
        region_tokens = re.sub(r'"(?:\\.|[^"\\])*"', lambda m: ' ' * len(m[0]), text, flags=re.S)
        if re.search(r'\bmut\s+' + protected + r'|&\s*mut\s+' + protected +
                     r'|' + protected + r'\s*\.\s*as_mut_\w*\s*\('
                     r'|\b(?:std\s*::\s*)?mem\s*::\s*(?:swap|replace|take)\s*\(', region_tokens):
            raise NeutralityError(f"mutable emitter output root: {source}")
        # Only these audited aliases and the literal sub loop may bind names.
        bindings = re.sub(r'for sub in \["enums", "pages"\]', 'SAFE_SUB_LOOP', text)
        bindings = re.sub(r'"(?:\\.|[^"\\])*"', lambda m: ' ' * len(m[0]), bindings, flags=re.S)
        bindings = re.sub(r'\blet (?:dir|out_file|header_rel|file_stem) =', 'ALIAS =', bindings)
        # The CLI destructuring is the original output root declaration.
        bindings = re.sub(r'Commands::Generate\s*\{\s*schemas,\s*spec,\s*out,\s*lang,\s*\}',
                          'CLI_OUTPUT', bindings)
        patterns = (r'\blet\s+([^=;]+)\s*=', r'\bfor\s+(.+?)\s+in\b',
                    r'\|([^|\n]*)\|', r'([^;=>]+)=>')
        for pattern in patterns:
            for binding in re.finditer(pattern, bindings, re.S):
                if re.search(protected, binding[1]):
                    raise NeutralityError(f"rebound emitter binding: {source}")
        # Inputs out/out_dir must not be rebound. No mutation/shadowing may
        # redirect a syntactically output-relative write outside its root.
        if re.search(r'\b(?:out|out_dir|sub)\s*=|\blet\s+(?:mut\s+)?(?:out|out_dir)\b'
                     r'|\b(?:out|out_dir|dir|sub|out_file)\.(?:push|push_str|pop|set_extension|set_file_name)\s*\(', text):
            raise NeutralityError(f"rebound emitter output root: {source}")
        if re.search(r'\b(?:dir|out_file|header_rel|file_stem)\s*=',
                     re.sub(r'let (?:dir|out_file|header_rel|file_stem) = .*?;', '', text, flags=re.S)):
            raise NeutralityError(f"rebound emitter destination: {source}")
        aliases = re.findall(r'let dir = (.*?);', text, flags=re.S)
        if any('dir' == re.sub(r'^&', '', d.split('(', 1)[1]).split('.', 1)[0]
               for d in declarations) and not aliases:
            raise NeutralityError(f"unresolved dir binding: {source}")
        if len(aliases) > 1:
            raise NeutralityError(f"ambiguous dir binding: {source}")
        for alias in aliases:
            if not re.match(r'out(?:_dir)?\.join', alias.strip()):
                raise NeutralityError(f"unresolved dir binding: {source}")
            _rust_path(alias)
        if '{file_stem}' in text and not re.search(
                r'let file_stem = camel_to_snake\(&schema.id\);', text):
            raise NeutralityError(f"unresolved file_stem binding: {source}")
        if 'sub' in text and 'out.join(sub)' in text:
            if 'for sub in ["enums", "pages"]' not in text:
                raise NeutralityError(f"unresolved sub-directory declaration: {source}")
        if '&header_rel' in text and not re.search(
                r'let header_rel = format!\("pages/\{file_stem\}\.h"\);', text):
            raise NeutralityError(f"unresolved header_rel binding: {source}")
    return declarations


def validate_rules(rules: list[dict]) -> None:
    roots = []
    for rule in rules:
        root = relative_path(rule['root'])
        if any(char in root for char in '$`*?{}[]'):
            raise NeutralityError(f"unresolved generated root: {root}")
        if rule['rule'] != 'recursive-files':
            raise NeutralityError(f"unknown ownership rule: {rule}")
        # These recipes explicitly select dedicated generated directories, not
        # broad bindings/crates roots. No handwritten exception is declared.
        if PurePosixPath(root).name not in ('generated', '_generated', 'Generated'):
            raise NeutralityError(f"not a dedicated generated root: {root}")
        if any(root == old or root.startswith(old + '/') or old.startswith(root + '/')
               for old in roots):
            raise NeutralityError(f"duplicate/overlapping generated ownership: {root}")
        roots.append(root)
    if not roots:
        raise NeutralityError("empty generated scope")


def _emitter_language_guard(text: str) -> set[str] | None:
    """Read the audited `!matches!(lang.as_str(), "a" | "b")` language guard.

    A deterministic bounded token scan replaces the previous repeated
    subexpression pattern, whose overlapping optional separator repetition
    backtracked superlinearly on malformed input (CodeQL alert 38). Every step
    consumes input, so a malformed or ambiguous language list is refused in
    linear time; complete language coverage is still checked by the caller.
    """
    prefix = 'if !matches!('
    start = text.find(prefix)
    if start < 0:
        return None
    position = start + len(prefix)

    def skip_space() -> None:
        nonlocal position
        while position < len(text) and text[position] in ' \t\n\r':
            position += 1

    def literal(expected: str) -> bool:
        nonlocal position
        skip_space()
        if not text.startswith(expected, position):
            return False
        position += len(expected)
        return True

    if not literal('lang.as_str()') or not literal(','):
        return None
    languages = set()
    while True:
        skip_space()
        if position >= len(text) or text[position] != '"':
            return None
        close = text.find('"', position + 1)
        if close < 0:
            return None
        token = text[position + 1:close]
        position = close + 1
        if re.fullmatch(r'[a-z]+', token) is None or token in languages:
            return None
        languages.add(token)
        if not literal('|'):
            break
    skip_space()
    if not languages or position >= len(text) or text[position] != ')':
        return None
    return languages


def derive_scope(repo: Path, revision: str | None = None) -> dict:
    """Derive complete domains and auditable source hashes without generating."""
    sources = Sources(repo, revision)
    scripts = sources.paths('tools/regen-*.sh')
    if 'tools/regen-all.sh' not in scripts:
        raise NeutralityError("missing tools/regen-all.sh; stage-1 requires current recipes")
    rules, children, languages = [], [], set()
    for source in scripts:
        declarations, child_scripts = _shell_recipe(sources.read(source), source)
        children.extend(child_scripts)
        for language, root in declarations:
            languages.add(language)
            rules.append({'root': root, 'rule': 'recursive-files', 'source': source,
                          'source_sha256': sources.hashes[source]})
    if sorted(children) != sorted(set(scripts) - {'tools/regen-all.sh'}):
        raise NeutralityError("regen-all child coverage differs from declared recipes")
    validate_rules(rules)
    main = 'crates/openxcvr-codegen/src/main.rs'
    text = sources.read(main)
    if _emitter_language_guard(text) != languages:
        raise NeutralityError("unresolved emitter language coverage")
    emitters = sources.paths('crates/openxcvr-codegen/src/emitters/**/*.rs')
    rust_pages = 'crates/openxcvr-codegen/src/emitters/rust/pages.rs'
    if rust_pages not in emitters:
        raise NeutralityError(f"missing emitter source: {rust_pages}")
    destinations = []
    for source in [main, *emitters]:
        declarations = _audit_emitter(text if source == main else sources.read(source), source)
        destinations.extend({'source': source, 'declaration': declaration}
                            for declaration in declarations)
        if source in (main, rust_pages) and not declarations:
            raise NeutralityError(f"missing emitter destinations: {source}")
    return {'scope_sources': [{'path': p, 'sha256': h}
                              for p, h in sorted(sources.hashes.items())],
            'output_rules': sorted(rules, key=lambda r: r['root']),
            'emitter_destinations': destinations}


def union_rules(*scopes: dict) -> list[dict]:
    """Union prelaunch/post-edit domains, preserving each source declaration.

    Scopes are passed oldest first. On a shared root the later (current) scope's
    rule wins, so the record names the script that actually runs (C9).
    """
    by_root = {}
    for scope in scopes:
        validate_rules(scope['output_rules'])
        for rule in scope['output_rules']:
            by_root[rule['root']] = rule
    rules = sorted(by_root.values(), key=lambda r: r['root'])
    validate_rules(rules)
    return rules


def _manifest(entries: list[dict]) -> dict:
    entries.sort(key=lambda entry: entry['path'])
    paths = [entry['path'] for entry in entries]
    if len(set(paths)) != len(paths):
        raise NeutralityError("duplicate manifest paths")
    return {'manifest': entries, 'manifest_sha256': canonical_digest(entries)}


def filesystem_manifest(repo: Path, rules: list[dict]) -> dict:
    """Enumerate actual files, regardless of git tracked/ignored status."""
    repo = Path(repo).resolve(strict=True)
    validate_rules(rules)
    entries = []

    def visit(path: Path) -> None:
        mode = path.lstat().st_mode
        relative = path.relative_to(repo).as_posix()
        relative_path(relative)
        if stat.S_ISREG(mode):
            entries.append({'path': relative, 'kind': 'file',
                            'sha256': sha256(path.read_bytes())})
        elif stat.S_ISDIR(mode):
            for child in sorted(path.iterdir()):
                visit(child)
        else:
            raise NeutralityError(f"symlink/non-regular generated output: {relative}")

    for rule in rules:
        path = checked_path(repo, rule['root'])
        if path.exists():
            if not path.is_dir():
                raise NeutralityError(f"generated root is not a directory: {rule['root']}")
            visit(path)
    return _manifest(entries)


def git_manifest(repo: Path, revision: str, rules: list[dict]) -> dict:
    """Recover the clean baseline from git objects, not working-tree dirt."""
    validate_rules(rules)
    entries = []
    for path, (mode, kind, oid) in _git_entries(Path(repo), revision).items():
        if any(path == rule['root'] or path.startswith(rule['root'] + '/')
               or rule['root'].startswith(path + '/') for rule in rules):
            if mode not in ('100644', '100755') or kind != 'blob':
                raise NeutralityError(f"symlink/non-file generated git object: {path}")
            if any(rule['root'] == path or rule['root'].startswith(path + '/') for rule in rules):
                raise NeutralityError(f"generated root/ancestor is a git file: {path}")
            entries.append({'path': path, 'kind': 'file',
                            'sha256': sha256(_git(Path(repo), 'cat-file', 'blob', oid))})
    return _manifest(entries)
