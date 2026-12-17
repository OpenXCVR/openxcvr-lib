//! CLI dispatch and fail-closed preflight contracts.
use openxcvr_codegen::emitters::{
    c::CEmitter, csharp::CSharpEmitter, go::GoEmitter, java::JavaEmitter, openapi::OpenApiEmitter,
    php::PhpEmitter, python::PythonEmitter, rust::RustEmitter, typescript::TypeScriptEmitter,
    Emitter,
};
use openxcvr_codegen::parser;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const ENUM: &str = "schema: openxcvr.enum.v2
kind: enum
id: SampleState
title: Synthetic state
entries:
  - { value: 1, name: ready, description: Ready }
";
const PAGE: &str = "schema: openxcvr.page.v2
kind: page
id: sample_page
title: Synthetic page
page_address: '01h'
size_bytes: 128
fields:
  - { name: value, offset: 128, type: u8 }
";
const MACHINE: &str = "schema: openxcvr.state_machine.v2
kind: state_machine
id: SampleMachine
title: Synthetic machine
spec: { id: cmis, revision: '5.3' }
state_enum: SampleState
scope: { kind: per_module, cardinality: 1 }
initial_state: Ready
states:
  - { name: Ready, enum_name: ready, enum_value: 1, class: stable, is_initial: true }
transitions: []
";

fn fixture(root: &Path, machine: &str) {
    let dir = root.join("synthetic");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, content) in [
        ("enum.yaml", ENUM),
        ("page.yaml", PAGE),
        ("machine.yaml", machine),
        (
            "_index.yaml",
            "schema: openxcvr.schema_index.v1\nkind: memory_map\nincludes: [enum.yaml, page.yaml]\nstate_machines: [machine.yaml]\n",
        ),
    ] {
        std::fs::write(dir.join(name), content).unwrap();
    }
}

fn run(schemas: &Path, out: &Path, lang: Option<&str>) -> std::process::Output {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"));
    cmd.args(["generate", "--spec", "synthetic", "--schemas"])
        .arg(schemas)
        .arg("--out")
        .arg(out);
    if let Some(lang) = lang {
        cmd.args(["--lang", lang]);
    }
    cmd.output().unwrap()
}

fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .map(Result::unwrap)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            (
                entry.path().strip_prefix(dir).unwrap().to_path_buf(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn unsupported_language_is_rejected_without_changing_existing_output() {
    let temp = tempfile::tempdir().unwrap();
    let schemas = temp.path().join("schemas");
    fixture(&schemas, MACHINE);
    let out = temp.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("SampleState.rs"), "existing enum").unwrap();
    let before = files(&out);

    let result = run(&schemas, &out, Some("javascript"));
    assert!(!result.status.success(), "accepted an unsupported language");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("unsupported --lang"), "{stderr}");
    assert!(stderr.contains("javascript"), "{stderr}");
    assert!(
        result.stdout.is_empty(),
        "reported success on invalid input"
    );
    assert_eq!(
        files(&out),
        before,
        "changed output for an unsupported language"
    );
}

#[test]
fn every_language_reports_all_invalid_pages_without_changing_output() {
    let temp = tempfile::tempdir().unwrap();
    let schemas = temp.path().join("schemas");
    fixture(&schemas, MACHINE);
    let spec = schemas.join("synthetic");
    for name in ["bad-a.yaml", "bad-b.yaml"] {
        std::fs::write(
            spec.join(name),
            PAGE.replace("type: u8", "type: not_a_type"),
        )
        .unwrap();
    }
    std::fs::write(
        spec.join("_index.yaml"),
        "schema: openxcvr.schema_index.v1\nkind: memory_map\nincludes: [enum.yaml, page.yaml, bad-a.yaml, bad-b.yaml]\nstate_machines: [machine.yaml]\n",
    )
    .unwrap();

    for lang in [
        "rust",
        "python",
        "go",
        "php",
        "c",
        "typescript",
        "java",
        "csharp",
        "openapi",
        "markdown",
    ] {
        let out = temp.path().join(lang);
        std::fs::create_dir_all(out.join("nested")).unwrap();
        std::fs::write(out.join("SampleState.rs"), "existing enum").unwrap();
        std::fs::write(out.join("nested/keep.txt"), "unrelated output").unwrap();
        let before = files(&out);
        let result = run(&schemas, &out, Some(lang));
        assert!(!result.status.success(), "{lang} accepted invalid pages");
        let stderr = String::from_utf8_lossy(&result.stderr);
        for expected in [
            "failed to load 2 page schema(s)",
            "bad-a.yaml",
            "bad-b.yaml",
        ] {
            assert!(
                stderr.contains(expected),
                "{lang}: missing {expected:?} in {stderr}"
            );
        }
        assert!(
            result.stdout.is_empty(),
            "{lang} reported success on invalid input"
        );
        assert_eq!(
            files(&out),
            before,
            "{lang} changed files before preflight completed"
        );
    }
}

#[test]
fn each_language_keeps_its_emitter_and_filenames() {
    let temp = tempfile::tempdir().unwrap();
    let schemas = temp.path().join("schemas");
    fixture(&schemas, MACHINE);
    let enum_schema =
        parser::enums::load_enum_schema(&schemas.join("synthetic/enum.yaml")).unwrap();
    let page = parser::pages::load_page_schema(&schemas.join("synthetic/page.yaml")).unwrap();
    let cases: &[(&str, &dyn Emitter, &str, &str)] = &[
        ("rust", &RustEmitter, "SampleState.rs", "sample_page.rs"),
        (
            "python",
            &PythonEmitter,
            "enums/sample_state.py",
            "sample_page.py",
        ),
        ("go", &GoEmitter, "enums/sample_state.go", "sample_page.go"),
        (
            "php",
            &PhpEmitter,
            "Enums/SampleState.php",
            "SamplePage.php",
        ),
        (
            "c",
            &CEmitter,
            "enums/sample_state.h",
            "pages/sample_page.h",
        ),
        (
            "typescript",
            &TypeScriptEmitter,
            "enums/sample_state.ts",
            "sample_page.ts",
        ),
        ("java", &JavaEmitter, "SampleState.java", "SamplePage.java"),
        ("csharp", &CSharpEmitter, "SampleState.cs", "sample_page.cs"),
        (
            "openapi",
            &OpenApiEmitter,
            "enums/sample_state.schema.json",
            "pages/sample_page.schema.json",
        ),
    ];
    for &(lang, emitter, enum_file, page_file) in cases {
        let out = temp.path().join(lang);
        let result = run(&schemas, &out, Some(lang));
        assert!(
            result.status.success(),
            "{lang}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(out.join(enum_file)).unwrap(),
            emitter.emit_enum(&enum_schema),
            "{lang} enum"
        );
        let expected_page = if lang == "c" {
            CEmitter.emit_page_header(&page)
        } else {
            emitter.emit_page(&page)
        };
        assert_eq!(
            std::fs::read_to_string(out.join(page_file)).unwrap(),
            expected_page,
            "{lang} page"
        );
        if lang == "c" {
            assert_eq!(
                std::fs::read_to_string(out.join("pages/sample_page.c")).unwrap(),
                CEmitter.emit_page_source(&page, page_file)
            );
        }
    }
}

#[test]
fn default_rust_writes_the_preflighted_machine_and_module_wiring() {
    let temp = tempfile::tempdir().unwrap();
    let schemas = temp.path().join("schemas");
    fixture(&schemas, MACHINE);
    let out = temp.path().join("out");
    let result = run(&schemas, &out, None);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let machine =
        parser::state_machines::load_state_machine_schema(&schemas.join("synthetic/machine.yaml"))
            .unwrap();
    let enums = [parser::enums::load_enum_schema(&schemas.join("synthetic/enum.yaml")).unwrap()];
    let expected =
        openxcvr_codegen::emitters::rust::state_machines::emit_state_machine_rust(&machine, &enums)
            .unwrap();
    assert_eq!(
        std::fs::read_to_string(out.join("fsm/sample_machine.rs")).unwrap(),
        expected
    );
    assert!(std::fs::read_to_string(out.join("fsm/mod.rs"))
        .unwrap()
        .contains("pub mod sample_machine;"));
    assert!(std::fs::read_to_string(out.join("mod.rs"))
        .unwrap()
        .contains("pub mod fsm;"));
    let explicit = temp.path().join("explicit");
    assert!(run(&schemas, &explicit, Some("rust")).status.success());
    assert_eq!(files(&out), files(&explicit));
}

#[test]
fn every_language_rejects_machine_enum_mismatch_before_writing_files() {
    let temp = tempfile::tempdir().unwrap();
    let schemas = temp.path().join("schemas");
    fixture(
        &schemas,
        &MACHINE.replace("state_enum: SampleState", "state_enum: MissingState"),
    );
    for lang in [
        "rust",
        "python",
        "go",
        "php",
        "c",
        "typescript",
        "java",
        "csharp",
        "openapi",
        "markdown",
    ] {
        let out = temp.path().join(lang);
        std::fs::create_dir_all(out.join("fsm")).unwrap();
        std::fs::write(out.join("SampleState.rs"), "existing enum").unwrap();
        std::fs::write(out.join("fsm/sample_machine.rs"), "existing machine").unwrap();
        let before = files(&out);
        let result = run(&schemas, &out, Some(lang));
        assert!(
            !result.status.success(),
            "{lang} accepted a missing state enum"
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("names state enum MissingState, which is not among"),
            "{lang}: {stderr}"
        );
        assert_eq!(
            files(&out),
            before,
            "{lang} changed files before preflight completed"
        );
    }
}

fn generate(schemas: &Path, out: &Path, spec: &str, lang: &str) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"))
        .args(["generate", "--spec", spec, "--lang", lang, "--schemas"])
        .arg(schemas)
        .arg("--out")
        .arg(out)
        .output()
        .unwrap()
}

fn write_unified_fixture(schemas: &Path, page: &str) {
    let spec = schemas.join("cmis");
    std::fs::create_dir_all(schemas.join("unified")).unwrap();
    std::fs::create_dir_all(&spec).unwrap();
    std::fs::write(
        schemas.join("unified/vocabulary.yaml"),
        "schema: openxcvr.unified_vocabulary.v1\nkind: unified_vocabulary\nid: unified\ntitle: Test\nunits: []\noperations: []\nenumerations: []\nareas:\n  - { name: identity, code: 1, call: identity, description: Identity. }\n",
    )
    .unwrap();
    std::fs::write(spec.join("enum.yaml"), ENUM).unwrap();
    std::fs::write(spec.join("page.yaml"), page).unwrap();
    std::fs::write(
        spec.join("_index.yaml"),
        "schema: openxcvr.schema_index.v1\nkind: memory_map\nincludes: [enum.yaml, page.yaml]\n",
    )
    .unwrap();
}

#[test]
fn invalid_unified_binding_fails_the_generator_and_names_it() {
    let temp = tempfile::tempdir().unwrap();
    let schemas = temp.path().join("schemas");
    let bad = PAGE.replace(
        "{ name: value, offset: 128, type: u8 }",
        "{ name: value, offset: 128, type: u8, provides: not_a_concept }",
    );
    write_unified_fixture(&schemas, &bad);
    for spec in ["cmis", "unified"] {
        let out = temp.path().join(format!("out-{spec}"));
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("keep.txt"), "unrelated").unwrap();
        let before = files(&out);
        let result = generate(&schemas, &out, spec, "rust");
        assert!(
            !result.status.success(),
            "--spec {spec} accepted an invalid unified binding"
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        for expected in ["value", "not_a_concept"] {
            assert!(
                stderr.contains(expected),
                "--spec {spec} failure should name {expected}: {stderr}"
            );
        }
        assert_eq!(
            files(&out),
            before,
            "--spec {spec} wrote output after a binding failure"
        );
    }

    let unsupported = temp.path().join("out-typescript");
    let result = generate(&schemas, &unsupported, "unified", "typescript");
    assert!(
        !result.status.success(),
        "typescript was accepted for unified"
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("typescript") && stderr.contains("supported languages"),
        "typescript failure should name the supported languages: {stderr}"
    );
    assert!(
        !unsupported.join("mod.rs").exists(),
        "typescript wrote a unified module"
    );
}

#[test]
fn unified_rust_emits_only_the_module() {
    let temp = tempfile::tempdir().unwrap();
    let schemas = temp.path().join("schemas");
    write_unified_fixture(&schemas, PAGE);
    let out = temp.path().join("out");
    let result = generate(&schemas, &out, "unified", "rust");
    assert!(
        result.status.success(),
        "unmodified schemas failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let written: Vec<_> = files(&out).into_keys().collect();
    assert_eq!(
        written,
        vec![
            PathBuf::from("areas.rs"),
            PathBuf::from("compliance.rs"),
            PathBuf::from("mod.rs"),
            PathBuf::from("tables.rs"),
            PathBuf::from("types.rs"),
            PathBuf::from("vocabulary.rs"),
        ],
        "unified rust wrote unexpected files: {written:?}"
    );
}

fn batch_fixture(schemas: &Path) {
    write_unified_fixture(
        schemas,
        &PAGE
            .replace("sample_page", "CmisLowerMemory")
            .replace("'01h'", "lower")
            .replace("name: value, offset: 128", "name: cmis_revision, offset: 1"),
    );
    for (spec, id, imports) in [
        ("sff-8636", "Sff8636Sample", ""),
        ("sff-8472", "Sff8472Sample", ""),
        (
            "cmis-lt-1.0",
            "LinkTrainingSample",
            "imports: [../cmis/_index.yaml]\n",
        ),
        (
            "elsfp-1.0",
            "ElsfpSample",
            "imports: [../cmis/_index.yaml]\n",
        ),
    ] {
        let dir = schemas.join(spec);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("page.yaml"),
            PAGE.replace("sample_page", &format!("{id}Page")),
        )
        .unwrap();
        std::fs::write(
            dir.join("enum.yaml"),
            ENUM.replace("SampleState", &format!("{id}State")),
        )
        .unwrap();
        std::fs::write(
            dir.join("_index.yaml"),
            format!("kind: memory_map\n{imports}includes: [page.yaml, enum.yaml]\n"),
        )
        .unwrap();
    }
}

fn batch(schemas: &Path, root: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"))
        .current_dir(root)
        .args(["generate", "--schemas"])
        .arg(schemas)
        .args(args)
        .output()
        .unwrap()
}

fn success(result: std::process::Output) -> String {
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn default_batch_emits_packaged_bindings_all_markdown_and_unified() {
    let root = tempfile::tempdir().unwrap();
    let schemas = tempfile::tempdir().unwrap();
    batch_fixture(schemas.path());
    success(batch(schemas.path(), root.path(), &["--all"]));
    for path in [
        "crates/openxcvr-cmis/src/generated/mod.rs",
        "crates/openxcvr-sff8636/src/generated/mod.rs",
        "crates/openxcvr-sff8472/src/generated/mod.rs",
        "crates/openxcvr/src/generated/unified/mod.rs",
        "bindings/c/generated/pages/cmis_lower_memory.h",
        "bindings/python/openxcvr/_generated/cmis_lower_memory.py",
        "docs/reference/elsfp-1.0/index.md",
        "docs/reference/cmis-lt-1.0/index.md",
        "docs/reference/unified/support-matrix.md",
    ] {
        assert!(root.path().join(path).is_file(), "missing {path}");
    }
    let cmis = std::fs::read_to_string(root.path().join("docs/reference/cmis/index.md")).unwrap();
    assert!(!cmis.contains("Reached via imports"), "{cmis}");
    assert!(!root.path().join("crates/openxcvr-cmis-lt").exists());
    let c_pages = root.path().join("bindings/c/generated/pages");
    assert!(!std::fs::read_dir(c_pages).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("link_training")));
}

#[test]
fn selected_batch_matches_single_targets_in_order_byte_for_byte() {
    let schemas_dir = tempfile::tempdir().unwrap();
    let schemas = schemas_dir.path();
    batch_fixture(schemas);
    let actual = tempfile::tempdir().unwrap();
    let reference = tempfile::tempdir().unwrap();
    let logged = success(batch(
        schemas,
        actual.path(),
        &["--spec-set", "sff-8472,unified,cmis-lt-1.0"],
    ));

    // Independent reconstruction of the legacy calls, with deliberately
    // non-default family order, a companion and unified in mid-selection.
    let mut expected = String::new();
    let mut run_single = |spec, lang, dest| {
        let output = success(generate(schemas, &reference.path().join(dest), spec, lang));
        let prefix = reference.path().display().to_string();
        let trimmed = output
            .replace(&format!("{prefix}/"), "")
            .replace(&format!("{prefix}\\"), "");
        expected.push_str(&trimmed);
    };
    run_single("sff-8472", "rust", "crates/openxcvr-sff8472/src/generated");
    for (lang, dest) in [
        ("python", "bindings/python/openxcvr/_generated"),
        ("typescript", "bindings/typescript/generated"),
        ("java", "bindings/java/src/main/java/com/openxcvr/generated"),
        ("csharp", "bindings/csharp/generated"),
        ("openapi", "bindings/openapi/generated"),
        ("markdown", "docs/reference"),
    ] {
        for spec in ["sff-8472", "cmis-lt-1.0"] {
            run_single(spec, lang, dest);
        }
    }
    for spec in ["sff-8472", "cmis-lt-1.0"] {
        for (lang, dest) in [
            ("c", "bindings/c/generated"),
            ("go", "bindings/go/generated"),
            ("php", "bindings/php/src/Generated"),
        ] {
            run_single(spec, lang, dest);
        }
    }
    for (lang, dest) in [
        ("rust", "crates/openxcvr/src/generated/unified"),
        ("c", "bindings/c"),
        ("python", "bindings/python/openxcvr/_generated"),
        ("go", "bindings/go/unified"),
        ("php", "bindings/php/src/Unified/Generated"),
        ("openapi", "bindings/openapi/generated"),
        ("markdown", "docs/reference"),
    ] {
        run_single("unified", lang, dest);
    }
    assert_eq!(logged, expected, "target order differed");
    let actual_files = files(actual.path());
    let reference_files = files(reference.path());
    assert!(
        actual_files.keys().eq(reference_files.keys()),
        "file sets differed"
    );
    for (path, bytes) in actual_files {
        assert!(
            bytes == reference_files[&path],
            "{} differed",
            path.display()
        );
    }
    assert!(!actual.path().join("docs/reference/elsfp-1.0").exists());
    assert!(actual.path().join("docs/reference/cmis/index.md").is_file());
    assert!(actual
        .path()
        .join("docs/reference/cmis-lt-1.0/index.md")
        .is_file());
    assert!(!actual.path().join("crates/openxcvr-cmis").exists());
}

#[test]
fn invalid_batch_flags_and_specs_fail_before_creating_any_files() {
    let root = tempfile::tempdir().unwrap();
    let schemas = root.path().join("missing-schemas");
    for (args, message) in [
        (&["--spec-set", ""][..], "empty spec"),
        (&["--spec-set", "cmis,,sff-8472"][..], "empty spec"),
        (&["--spec-set", "cmis,unknown"][..], "unknown spec"),
        (
            &["--spec-set", "cmis,cmis"][..],
            "repeat output destinations",
        ),
        (&["--all", "--spec-set", "cmis"][..], "cannot be used with"),
        (&["--all", "--spec", "cmis"][..], "cannot be used with"),
        (&["--all", "--lang", "unknown"][..], "unsupported --lang"),
        (&["--all", "--out", "generated"][..], "cannot be used with"),
        (
            &["--spec-set", "unified", "--out", "generated"][..],
            "cannot be used with",
        ),
        (
            &["--spec-set", "unified", "--lang", "typescript"][..],
            "unsupported --lang",
        ),
        (&["--spec", ""][..], "empty --spec"),
        (&["--spec", "unknown"][..], "unknown or empty --spec"),
    ] {
        let result = batch(&schemas, root.path(), args);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && stderr.contains(message),
            "{args:?}: {stderr}"
        );
        assert!(result.stdout.is_empty());
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }
}

#[test]
fn late_destination_conflict_does_not_overwrite_any_earlier_target() {
    let root = tempfile::tempdir().unwrap();
    let sentinel = root
        .path()
        .join("crates/openxcvr-sff8472/src/generated/mod.rs");
    std::fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    std::fs::write(sentinel, "untouched").unwrap();
    let conflict = root.path().join("docs/reference/unified/support-matrix.md");
    std::fs::create_dir_all(&conflict).unwrap();
    let before = files(root.path());
    let schemas = tempfile::tempdir().unwrap();
    batch_fixture(schemas.path());
    let result = batch(
        schemas.path(),
        root.path(),
        &["--spec-set", "sff-8472,unified"],
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("destination collision") && stderr.contains("support-matrix.md"),
        "{stderr}"
    );
    assert!(result.stdout.is_empty());
    assert_eq!(files(root.path()), before);
    assert!(!root.path().join("bindings").exists());
}

#[test]
fn different_schema_ids_that_normalize_to_the_same_destination_collide() {
    let schemas = tempfile::tempdir().unwrap();
    for (spec, id) in [("sff-8636", "SamplePage"), ("sff-8472", "sample_page")] {
        let dir = schemas.path().join(spec);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("enum.yaml"),
            ENUM.replace("SampleState", &format!("{}State", spec.replace('-', ""))),
        )
        .unwrap();
        std::fs::write(
            dir.join("_index.yaml"),
            "kind: memory_map\nincludes: [page.yaml, enum.yaml]\n",
        )
        .unwrap();
        std::fs::write(dir.join("page.yaml"), PAGE.replace("sample_page", id)).unwrap();
    }
    let root = tempfile::tempdir().unwrap();
    let result = batch(
        schemas.path(),
        root.path(),
        &["--spec-set", "sff-8636,sff-8472"],
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    let normalized_stderr = stderr.replace('\\', "/");
    assert!(!result.status.success());
    for expected in [
        "destination collision",
        "sample_page.py",
        "sff-8636/page.yaml",
        "sff-8472/page.yaml",
    ] {
        assert!(normalized_stderr.contains(expected), "{stderr}");
    }
    assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
}

#[test]
fn case_only_destination_collisions_fail_before_writing_any_files() {
    let schemas = tempfile::tempdir().unwrap();
    for (spec, id) in [("sff-8636", "Samplepage"), ("sff-8472", "samplepage")] {
        let dir = schemas.path().join(spec);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("enum.yaml"),
            ENUM.replace("SampleState", &format!("{}State", spec.replace('-', ""))),
        )
        .unwrap();
        std::fs::write(
            dir.join("_index.yaml"),
            "kind: memory_map\nincludes: [page.yaml, enum.yaml]\n",
        )
        .unwrap();
        std::fs::write(dir.join("page.yaml"), PAGE.replace("sample_page", id)).unwrap();
    }
    let root = tempfile::tempdir().unwrap();
    let result = batch(
        schemas.path(),
        root.path(),
        &["--spec-set", "sff-8636,sff-8472"],
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("destination collision"),
        "expected destination collision, got: {stderr}"
    );
    assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
}

#[test]
fn case_only_php_destination_collision_fails_before_writing() {
    let schemas = tempfile::tempdir().unwrap();
    for (spec, id) in [("sff-8636", "AlphaBeta"), ("sff-8472", "Alphabeta")] {
        let dir = schemas.path().join(spec);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("enum.yaml"),
            ENUM.replace("SampleState", &format!("{}State", spec.replace('-', ""))),
        )
        .unwrap();
        std::fs::write(
            dir.join("_index.yaml"),
            "kind: memory_map\nincludes: [page.yaml, enum.yaml]\n",
        )
        .unwrap();
        std::fs::write(dir.join("page.yaml"), PAGE.replace("sample_page", id)).unwrap();
    }
    // Verify even when snake_case names differ (alpha_beta vs alphabeta),
    // case-only collision on PHP/Java/C# destinations (AlphaBeta.php vs Alphabeta.php)
    // is rejected before any output directory or file is created.
    let root = tempfile::tempdir().unwrap();
    let result = batch(
        schemas.path(),
        root.path(),
        &["--spec-set", "sff-8636,sff-8472"],
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("case-insensitive output destination collision")
            && stderr.contains("AlphaBeta")
            && stderr.contains("Alphabeta"),
        "expected case-insensitive collision diagnostic, got: {stderr}"
    );
    assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
}

#[cfg(unix)]
#[test]
fn output_under_symlinked_parent_succeeds_while_symlink_inside_output_refuses() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let schemas = temp.path().join("schemas");
    fixture(&schemas, MACHINE);

    // Caller-owned output root behind a symlinked parent (e.g. macOS /var -> /private/var).
    let real_parent = temp.path().join("real-parent");
    std::fs::create_dir_all(&real_parent).unwrap();
    let link_parent = temp.path().join("link-parent");
    symlink(&real_parent, &link_parent).unwrap();
    let ok_out = link_parent.join("generated");
    let ok = run(&schemas, &ok_out, Some("c"));
    assert!(
        ok.status.success(),
        "output behind symlinked parent should succeed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(real_parent.join("generated/openxcvr_generated.h").is_file());

    // Symlink at the output root itself (--out link -> escape) must be refused.
    let root_escape = temp.path().join("root-escape");
    std::fs::create_dir_all(&root_escape).unwrap();
    let link_root = link_parent.join("symlinked-out");
    symlink(&root_escape, &link_root).unwrap();
    let bad_root = run(&schemas, &link_root, Some("c"));
    assert!(!bad_root.status.success());
    let root_stderr = String::from_utf8_lossy(&bad_root.stderr);
    assert!(
        root_stderr.contains("output destination collision"),
        "expected symlink at output root to be refused, got: {root_stderr}"
    );
    assert!(std::fs::read_dir(&root_escape).unwrap().next().is_none());

    // Symlink inside the output root (e.g. out/pages -> escape) must still be refused.
    let escape = temp.path().join("escape");
    std::fs::create_dir_all(&escape).unwrap();
    let bad_out = link_parent.join("bad-generated");
    std::fs::create_dir_all(&bad_out).unwrap();
    symlink(&escape, bad_out.join("pages")).unwrap();
    let bad = run(&schemas, &bad_out, Some("c"));
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        stderr.contains("output destination collision"),
        "expected symlink inside output root to be refused, got: {stderr}"
    );
    assert!(std::fs::read_dir(&escape).unwrap().next().is_none());
}

#[test]
fn language_filtered_batch_emits_only_selected_language() {
    let root = tempfile::tempdir().unwrap();
    let schemas = tempfile::tempdir().unwrap();
    batch_fixture(schemas.path());

    success(batch(
        schemas.path(),
        root.path(),
        &["--all", "--lang", "python"],
    ));
    assert!(root
        .path()
        .join("bindings/python/openxcvr/_generated/cmis_lower_memory.py")
        .is_file());
    assert!(root
        .path()
        .join("bindings/python/openxcvr/_generated/unified_types.py")
        .is_file());
    assert!(!root.path().join("crates").exists());
    assert!(!root.path().join("bindings/c").exists());
    assert!(!root.path().join("docs").exists());

    let root2 = tempfile::tempdir().unwrap();
    success(batch(
        schemas.path(),
        root2.path(),
        &["--spec-set", "sff-8472,unified", "--lang", "rust"],
    ));
    assert!(root2
        .path()
        .join("crates/openxcvr-sff8472/src/generated/mod.rs")
        .is_file());
    assert!(root2
        .path()
        .join("crates/openxcvr/src/generated/unified/tables.rs")
        .is_file());
    assert!(!root2.path().join("crates/openxcvr-cmis").exists());
    assert!(!root2.path().join("bindings").exists());
}

#[test]
fn manifest_emits_authoritative_json_without_writing_files() {
    let root = tempfile::tempdir().unwrap();
    let schemas = tempfile::tempdir().unwrap();
    batch_fixture(schemas.path());

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"))
        .current_dir(root.path())
        .args(["manifest", "--format", "json", "--schemas"])
        .arg(schemas.path())
        .output()
        .unwrap();
    let stdout = success(out);
    assert!(
        std::fs::read_dir(root.path()).unwrap().next().is_none(),
        "manifest must not create output files"
    );

    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["schema_version"], 1);
    let domains: Vec<(&str, &str)> = parsed["domains"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["root"].as_str().unwrap(), d["rule"].as_str().unwrap()))
        .collect();
    for expected in [
        ("bindings/c/generated", "recursive-files"),
        ("bindings/c/include/openxcvr/unified.h", "exact-file"),
        ("bindings/c/unified-ffi/src/generated.rs", "exact-file"),
        ("bindings/go/unified/types_generated.go", "exact-file"),
        ("bindings/typescript/generated", "flat-ts"),
        ("bindings/typescript/generated/enums", "flat-ts"),
        ("bindings/typescript/index.ts", "exact-file"),
        ("crates/openxcvr-cmis/src/generated", "recursive-files"),
        ("crates/openxcvr/src/generated/unified/mod.rs", "exact-file"),
        (
            "crates/openxcvr/src/generated/unified/tables.rs",
            "exact-file",
        ),
        ("docs/reference/index.md", "exact-file"),
        ("docs/reference/unified/support-matrix.md", "exact-file"),
    ] {
        assert!(
            domains.contains(&expected),
            "missing domain {expected:?} in {domains:?}"
        );
    }

    // Unsupported manifest format fails closed.
    let bad = std::process::Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"))
        .current_dir(root.path())
        .args(["manifest", "--format", "yaml", "--schemas"])
        .arg(schemas.path())
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unsupported --format"));
}

#[test]
fn cmis_rust_generation_emits_cdb_module_and_matches_real_schemas() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let schemas = repo_root.join("schemas");
    let out = tempfile::tempdir().unwrap();

    let result = std::process::Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"))
        .args(["generate", "--spec", "cmis", "--lang", "rust", "--schemas"])
        .arg(&schemas)
        .arg("--out")
        .arg(out.path())
        .output()
        .unwrap();
    success(result);

    for rel in ["cdb/mod.rs", "cdb/catalog.rs", "cdb/codecs.rs"] {
        assert!(
            out.path().join(rel).is_file(),
            "expected generated CDB file {rel}"
        );
    }
    let mod_rs = std::fs::read_to_string(out.path().join("mod.rs")).unwrap();
    assert!(
        mod_rs.contains("pub mod cdb;"),
        "cmis mod.rs must export pub mod cdb"
    );
    let catalog_rs = std::fs::read_to_string(out.path().join("cdb/catalog.rs")).unwrap();
    assert!(catalog_rs.contains("pub enum CdbOp"));
    assert!(catalog_rs.contains("pub const COMMANDS: &[CdbCommandMeta]"));
}
