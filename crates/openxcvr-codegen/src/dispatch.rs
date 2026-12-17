//! Generation entry point shared by the command line and library callers.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::emitters::c::CEmitter;
use crate::emitters::csharp::CSharpEmitter;
use crate::emitters::go::GoEmitter;
use crate::emitters::java::JavaEmitter;
use crate::emitters::openapi::OpenApiEmitter;
use crate::emitters::php::PhpEmitter;
use crate::emitters::python::PythonEmitter;
use crate::emitters::rust::RustEmitter;
use crate::emitters::typescript::TypeScriptEmitter;
use crate::emitters::{self, Emitter};
use crate::ir::catalog::{spec_family, CatalogPageInfo, SPEC_FAMILIES};
use crate::ir::naming::{camel_to_snake, JavaNaming, NamingPolicy, PhpNaming};
use crate::ir::{
    self,
    enums::EnumSchema,
    pages::PageSchema,
    state_machines::StateMachineSchema,
    unified::{UnifiedFile, UnifiedModel},
};
use crate::parser::index::{load_index_file, normalize_path, IndexCache, IndexLoader};
use crate::{media_interface, parser, presence, validator};

const BINDING_SPECS: [&str; 3] = ["cmis", "sff-8636", "sff-8472"];
const COMPANION_SPEC: &str = "cmis-lt-1.0";
const TS_PACKAGE_GENERATED: &str = "bindings/typescript/generated";
const UNIFIED_LANGS: [&str; 6] = ["rust", "c", "python", "go", "php", "markdown"];
const SUPPORTED_LANGS: [&str; 10] = [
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
];

pub enum BatchSelection<'a> {
    All,
    SpecSet(&'a str),
}

/// Generate the same ordered surfaces as `tools/regen-all.sh`, relative to
/// the current directory. Formatting and OpenAPI-derived TypeScript are
/// postprocessing and are not part of the schema generation request.
pub fn generate_batch(schemas: &Path, selection: BatchSelection<'_>) -> anyhow::Result<()> {
    generate_batch_with_options(schemas, selection, None, None)
}

/// Generate batch surfaces, optionally filtered to one `--lang` (and an `--out`
/// override when `--lang markdown`).
pub fn generate_batch_with_options(
    schemas: &Path,
    selection: BatchSelection<'_>,
    lang_filter: Option<&str>,
    out_override: Option<&Path>,
) -> anyhow::Result<()> {
    let (work, markdown_indexes_checked) =
        build_batch_work(schemas, selection, lang_filter, out_override)?;
    if work.is_empty() {
        return Ok(());
    }
    generate_targets(schemas, &work, markdown_indexes_checked)
}

#[derive(serde::Serialize)]
struct ManifestReport {
    schema_version: u32,
    languages: Vec<String>,
    targets: Vec<ManifestTarget>,
    files: Vec<ManifestFile>,
    domains: Vec<ManifestDomain>,
}

#[derive(serde::Serialize)]
struct ManifestTarget {
    spec: Option<String>,
    lang: String,
    out: String,
    files: Vec<String>,
}

#[derive(serde::Serialize)]
struct ManifestFile {
    path: String,
    lang: String,
    spec: Option<String>,
    out: String,
}

#[derive(serde::Serialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ManifestDomain {
    root: String,
    rule: String,
    lang: String,
}

/// Emit the authoritative generated file ownership manifest directly from the
/// schemas and emitters without writing any generated output files.
pub fn emit_manifest(
    schemas: &Path,
    format: &str,
    selection: BatchSelection<'_>,
    lang_filter: Option<&str>,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        format == "json",
        "unsupported --format {format:?}; expected json"
    );
    let (work, markdown_indexes_checked) = build_batch_work(schemas, selection, lang_filter, None)?;
    let (plans, _) = plan_targets(schemas, &work, markdown_indexes_checked)?;

    let mut languages = BTreeSet::new();
    let mut targets = Vec::new();
    let mut files_map: BTreeMap<String, ManifestFile> = BTreeMap::new();
    let mut domains_map: BTreeMap<String, ManifestDomain> = BTreeMap::new();

    for plan in &plans {
        languages.insert(plan.target.lang.clone());
        let out_str = posix_rel_path(&plan.target.out)?;
        let mut target_files = Vec::new();
        for planned in &plan.files {
            let rel_path = posix_rel_path(&planned.path)?;
            target_files.push(rel_path.clone());
            files_map.entry(rel_path.clone()).or_insert(ManifestFile {
                path: rel_path.clone(),
                lang: plan.target.lang.clone(),
                spec: plan.target.spec.clone(),
                out: out_str.clone(),
            });
            let domain = classify_manifest_domain(&rel_path, &plan.target.lang, &out_str);
            if let Some(existing) = domains_map.get(&domain.root) {
                anyhow::ensure!(
                    existing == &domain,
                    "conflicting manifest domain at {}: {:?} vs {:?}",
                    domain.root,
                    (existing.rule.as_str(), existing.lang.as_str()),
                    (domain.rule.as_str(), domain.lang.as_str()),
                );
            } else {
                domains_map.insert(domain.root.clone(), domain);
            }
        }
        target_files.sort();
        target_files.dedup();
        targets.push(ManifestTarget {
            spec: plan.target.spec.clone(),
            lang: plan.target.lang.clone(),
            out: out_str,
            files: target_files,
        });
    }

    let report = ManifestReport {
        schema_version: 1,
        languages: languages.into_iter().collect(),
        targets,
        files: files_map.into_values().collect(),
        domains: domains_map.into_values().collect(),
    };
    Ok(serde_json::to_string_pretty(&report)?)
}

fn posix_rel_path(path: &Path) -> anyhow::Result<String> {
    use std::path::Component;
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let s = part
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("non-UTF8 manifest path: {}", path.display()))?;
                parts.push(s);
            }
            _ => anyhow::bail!("unsafe or non-relative manifest path: {}", path.display()),
        }
    }
    anyhow::ensure!(
        !parts.is_empty(),
        "empty relative manifest path: {}",
        path.display()
    );
    Ok(parts.join("/"))
}

fn classify_manifest_domain(rel_path: &str, lang: &str, out_str: &str) -> ManifestDomain {
    if out_str == TS_PACKAGE_GENERATED {
        if let Some(rest) = rel_path.strip_prefix("bindings/typescript/generated/enums/") {
            if !rest.contains('/') && rest.ends_with(".ts") {
                return ManifestDomain {
                    root: "bindings/typescript/generated/enums".to_string(),
                    rule: "flat-ts".to_string(),
                    lang: lang.to_string(),
                };
            }
        }
        if let Some(rest) = rel_path.strip_prefix("bindings/typescript/generated/") {
            if !rest.contains('/') && rest.ends_with(".ts") {
                return ManifestDomain {
                    root: "bindings/typescript/generated".to_string(),
                    rule: "flat-ts".to_string(),
                    lang: lang.to_string(),
                };
            }
        }
        return ManifestDomain {
            root: rel_path.to_string(),
            rule: "exact-file".to_string(),
            lang: lang.to_string(),
        };
    }

    if lang == "markdown" {
        if let Some(rest) = rel_path.strip_prefix("docs/reference/") {
            let segs: Vec<&str> = rest.split('/').collect();
            if segs.len() == 3 && matches!(segs[1], "pages" | "enums") && segs[2].ends_with(".md") {
                return ManifestDomain {
                    root: format!("docs/reference/{}/{}", segs[0], segs[1]),
                    rule: "flat-md".to_string(),
                    lang: lang.to_string(),
                };
            }
        }
        return ManifestDomain {
            root: rel_path.to_string(),
            rule: "exact-file".to_string(),
            lang: lang.to_string(),
        };
    }

    let leaf = out_str.rsplit('/').next().unwrap_or("");
    if matches!(leaf, "generated" | "_generated" | "Generated")
        && !out_str.starts_with("docs/reference/")
        && !out_str.starts_with("bindings/typescript/generated/")
    {
        return ManifestDomain {
            root: out_str.to_string(),
            rule: "recursive-files".to_string(),
            lang: lang.to_string(),
        };
    }

    ManifestDomain {
        root: rel_path.to_string(),
        rule: "exact-file".to_string(),
        lang: lang.to_string(),
    }
}

fn validate_lang_name(lang: &str) -> anyhow::Result<()> {
    if !SUPPORTED_LANGS.contains(&lang) {
        anyhow::bail!(
            "unsupported --lang {lang:?}; expected rust, python, go, php, c, typescript, java, csharp, openapi, or markdown"
        );
    }
    Ok(())
}

fn build_batch_work(
    schemas: &Path,
    selection: BatchSelection<'_>,
    lang_filter: Option<&str>,
    out_override: Option<&Path>,
) -> anyhow::Result<(Vec<Target>, bool)> {
    if let Some(lang) = lang_filter {
        validate_lang_name(lang)?;
    }
    if out_override.is_some() && lang_filter != Some("markdown") {
        anyhow::bail!("--out cannot be used with --all or --spec-set unless --lang markdown");
    }

    let markdown_only = lang_filter == Some("markdown");
    let markdown_out = out_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("docs/reference"));

    if markdown_only {
        let mut work = Vec::new();
        match selection {
            BatchSelection::All => {
                let namespaces = markdown_namespaces(schemas)?;
                for spec in ordered_namespaces(&namespaces)? {
                    work.push(Target {
                        spec: Some(spec.to_string()),
                        lang: "markdown".to_string(),
                        out: markdown_out.clone(),
                        catalog_instances_out: None,
                    });
                }
                if schemas.join("unified/vocabulary.yaml").is_file() {
                    work.push(Target {
                        spec: Some("unified".to_string()),
                        lang: "markdown".to_string(),
                        out: markdown_out,
                        catalog_instances_out: None,
                    });
                }
                return Ok((work, true));
            }
            BatchSelection::SpecSet(set) => {
                let mut seen = BTreeSet::new();
                for spec in set.split(',') {
                    anyhow::ensure!(
                        !spec.is_empty(),
                        "empty spec in --spec-set; pass a comma-separated list of specs"
                    );
                    anyhow::ensure!(
                        seen.insert(spec),
                        "duplicate spec {spec:?} in --spec-set would repeat output destinations"
                    );
                    work.push(Target {
                        spec: Some(spec.to_string()),
                        lang: "markdown".to_string(),
                        out: markdown_out.clone(),
                        catalog_instances_out: None,
                    });
                }
                return Ok((work, false));
            }
        }
    }

    let (specs, unified, all) = match selection {
        BatchSelection::All => (
            BINDING_SPECS.iter().map(|s| (*s).to_string()).collect(),
            true,
            true,
        ),
        BatchSelection::SpecSet(set) => {
            let mut specs = Vec::new();
            let mut seen = BTreeSet::new();
            let mut unified = false;
            for spec in set.split(',') {
                anyhow::ensure!(
                    !spec.is_empty(),
                    "empty spec in --spec-set; pass a comma-separated list of specs"
                );
                anyhow::ensure!(
                    BINDING_SPECS.contains(&spec) || matches!(spec, COMPANION_SPEC | "unified"),
                    "unknown spec {spec:?} in --spec-set; expected cmis, sff-8636, sff-8472, cmis-lt-1.0, or unified"
                );
                anyhow::ensure!(
                    seen.insert(spec),
                    "duplicate spec {spec:?} in --spec-set would repeat output destinations"
                );
                if spec == "unified" {
                    unified = true;
                } else {
                    specs.push(spec.to_string());
                }
            }
            if unified {
                if let Some(wanted) = lang_filter {
                    anyhow::ensure!(
                        UNIFIED_LANGS.contains(&wanted),
                        "unsupported --lang {wanted} for --spec unified; supported languages: rust, c, python, go, php, markdown"
                    );
                }
            }
            (specs, unified, false)
        }
    };

    let wants = |lang: &str| lang_filter.is_none_or(|wanted| wanted == lang);
    let mut work = Vec::new();
    for lang in ["rust", "python", "typescript", "java", "csharp", "openapi"] {
        if !wants(lang) {
            continue;
        }
        for spec in &specs {
            if (lang, spec.as_str()) != ("rust", COMPANION_SPEC) {
                work.push(batch_target(spec, lang));
            }
        }
    }
    let mut markdown_indexes_checked = false;
    if wants("markdown") {
        if all {
            let namespaces = markdown_namespaces(schemas)?;
            for spec in ordered_namespaces(&namespaces)? {
                work.push(batch_target(spec, "markdown"));
            }
            // The standalone Markdown default emits the support matrix here;
            // the final unified step refreshes it, as in regen-all's old order.
            if schemas.join("unified/vocabulary.yaml").is_file() {
                work.push(batch_target("unified", "markdown"));
            }
            markdown_indexes_checked = true;
        } else {
            for spec in &specs {
                work.push(batch_target(spec, "markdown"));
            }
        }
    }
    for spec in &specs {
        for lang in ["c", "go", "php"] {
            if wants(lang) {
                work.push(batch_target(spec, lang));
            }
        }
    }
    if unified {
        let has_unified_vocab = schemas.join("unified/vocabulary.yaml").is_file();
        for lang in UNIFIED_LANGS {
            if !wants(lang) {
                continue;
            }
            // Single-language --all degrades gracefully on synthetic fixtures without
            // schemas/unified/vocabulary.yaml, while full --all and explicit --spec-set
            // unified always require it.
            if all && lang_filter.is_some() && !has_unified_vocab {
                continue;
            }
            work.push(batch_target("unified", lang));
        }
    }
    Ok((work, markdown_indexes_checked))
}

#[derive(Clone)]
struct Target {
    spec: Option<String>,
    lang: String,
    out: PathBuf,
    catalog_instances_out: Option<PathBuf>,
}

fn batch_target(spec: &str, lang: &str) -> Target {
    let out = match (spec, lang) {
        ("cmis", "rust") => "crates/openxcvr-cmis/src/generated",
        ("sff-8636", "rust") => "crates/openxcvr-sff8636/src/generated",
        ("sff-8472", "rust") => "crates/openxcvr-sff8472/src/generated",
        ("unified", "rust") => "crates/openxcvr/src/generated/unified",
        ("unified", "c") => "bindings/c",
        (_, "c") => "bindings/c/generated",
        (_, "python") => "bindings/python/openxcvr/_generated",
        ("unified", "go") => "bindings/go/unified",
        (_, "go") => "bindings/go/generated",
        ("unified", "php") => "bindings/php/src/Unified/Generated",
        (_, "php") => "bindings/php/src/Generated",
        (_, "typescript") => TS_PACKAGE_GENERATED,
        (_, "java") => "bindings/java/src/main/java/com/openxcvr/generated",
        (_, "csharp") => "bindings/csharp/generated",
        (_, "openapi") => "bindings/openapi/generated",
        (_, "markdown") => "docs/reference",
        _ => unreachable!("invalid batch target {spec} / {lang}"),
    };
    let catalog_instances_out = if lang == "rust"
        && matches!(spec, "cmis" | "sff-8636" | "sff-8472")
        && Path::new("crates/openxcvr-core/src/generated").is_dir()
    {
        Some(PathBuf::from(format!(
            "crates/openxcvr-core/src/generated/{}_instances.rs",
            spec.replace('-', "_")
        )))
    } else {
        None
    };
    Target {
        spec: Some(spec.to_string()),
        lang: lang.to_string(),
        out: out.into(),
        catalog_instances_out,
    }
}

/// Read top-level Markdown metadata before any writes. Nested indexes are
/// index-loader inputs, not independent Markdown namespaces.
fn markdown_namespaces(schemas: &Path) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let mut namespaces = BTreeMap::new();
    for entry in fs::read_dir(schemas)? {
        let entry = entry?;
        let index = entry.path().join("_index.yaml");
        if entry.file_type()?.is_dir() && index.is_file() {
            let spec = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("non-UTF8 spec directory"))?;
            let imports = load_index_file(&index)?
                .imports
                .into_iter()
                .filter_map(|import| {
                    normalize_path(&entry.path().join(import))
                        .strip_prefix(normalize_path(schemas))
                        .ok()?
                        .iter()
                        .next()?
                        .to_str()
                        .map(str::to_owned)
                })
                .collect();
            namespaces.insert(spec, imports);
        }
    }
    Ok(namespaces)
}

fn ordered_namespaces(namespaces: &BTreeMap<String, Vec<String>>) -> anyhow::Result<Vec<&str>> {
    // Match regen-markdown.sh's stable queue: an importer comes before the
    // imported namespace, so the latter writes its own final spec index.
    let mut pending: std::collections::VecDeque<_> =
        namespaces.keys().map(String::as_str).collect();
    anyhow::ensure!(
        !pending.is_empty(),
        "no namespaces with _index.yaml for Markdown generation"
    );
    let mut ordered = Vec::new();
    let mut deferred = 0;
    while let Some(spec) = pending.pop_front() {
        if pending
            .iter()
            .any(|other| namespaces[*other].iter().any(|dep| dep == spec))
        {
            pending.push_back(spec);
            deferred += 1;
            anyhow::ensure!(
                deferred < pending.len(),
                "namespace import cycle while ordering Markdown generation: {pending:?}"
            );
        } else {
            ordered.push(spec);
            deferred = 0;
        }
    }
    Ok(ordered)
}

/// Write the C umbrella header by scanning the output `enums/` and `pages/`
/// directories. Scanning the directory (rather than only the ids generated in
/// this invocation) makes the umbrella whole when multiple specs are
/// generated into one directory via separate `--spec` runs — matching how every
/// other binding accumulates per-spec files into one output tree.
fn write_c_umbrella(out: &Path) -> anyhow::Result<()> {
    let mut code =
        String::from("/* Generated by openxcvr-codegen. DO NOT EDIT. */\n#pragma once\n\n");
    for sub in ["enums", "pages", "catalog", "fsm"] {
        let dir = out.join(sub);
        if !dir.exists() {
            continue;
        }
        let mut stems: Vec<String> = std::fs::read_dir(&dir)?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("h") {
                    p.file_stem().and_then(|s| s.to_str()).map(String::from)
                } else {
                    None
                }
            })
            .collect();
        stems.sort();
        for stem in stems {
            code.push_str(&format!("#include \"{sub}/{stem}.h\"\n"));
        }
    }
    std::fs::write(out.join("openxcvr_generated.h"), code)?;
    Ok(())
}

/// Generate one language surface for a spec, or the default union when `spec`
/// is `None`. The special `unified` spec validates across modeled families.
///
/// The schema loading and validation passes and checked-page preflight happen
/// before any output directory or file is created. Errors during later
/// rendering or I/O do not roll back writes.
pub fn generate(schemas: &Path, spec: Option<&str>, out: &Path, lang: &str) -> anyhow::Result<()> {
    generate_with_options(schemas, spec, out, lang, None)
}

pub fn generate_with_options(
    schemas: &Path,
    spec: Option<&str>,
    out: &Path,
    lang: &str,
    catalog_instances_out: Option<&Path>,
) -> anyhow::Result<()> {
    generate_targets(
        schemas,
        &[Target {
            spec: spec.map(str::to_owned),
            lang: lang.to_owned(),
            out: out.to_path_buf(),
            catalog_instances_out: catalog_instances_out.map(Path::to_path_buf),
        }],
        false,
    )
}

pub fn generate_volatility(schemas: &Path, out: &Path) -> anyhow::Result<()> {
    use crate::emitters::c::volatility::{emit_volatility_c_header, emit_volatility_c_source};
    use crate::ir::version::Family;

    let mut loaded = Vec::new();
    for spec in ["cmis", "sff-8636", "sff-8472"] {
        let paths = IndexLoader::collect_page_schemas(schemas, Some(spec))?;
        let mut pages = Vec::new();
        for path in &paths {
            pages.push(
                parser::pages::load_page_schema(path)
                    .with_context(|| format!("failed to load {}", path.display()))?,
            );
        }
        validator::validate_pages(&pages)?;
        let family = match spec {
            "cmis" => Family::Cmis,
            "sff-8636" => Family::Sff8636,
            "sff-8472" => Family::Sff8472,
            _ => unreachable!(),
        };
        loaded.push((family, pages));
    }
    let out = out.join("volatility");
    fs::create_dir_all(&out)?;
    let refs: Vec<(Family, &[PageSchema])> = loaded
        .iter()
        .map(|(family, pages)| (*family, pages.as_slice()))
        .collect();
    let header = emit_volatility_c_header();
    let source = emit_volatility_c_source(&refs)?;
    fs::write(out.join("xcvr_volatility_tables.h"), header)?;
    fs::write(out.join("xcvr_volatility_tables.c"), source)?;
    println!("Generated volatility tables to {}", out.display());
    Ok(())
}

fn validate_target(schemas: &Path, Target { spec, lang, .. }: &Target) -> anyhow::Result<()> {
    let lang = lang.as_str();
    validate_lang_name(lang)?;
    if let Some(spec) = spec.as_deref() {
        if spec == "unified" {
            anyhow::ensure!(UNIFIED_LANGS.contains(&lang),
                "unsupported --lang {lang} for --spec unified; supported languages: rust, c, python, go, php, markdown");
        } else {
            anyhow::ensure!(
                !spec.is_empty() && Path::new(spec).file_name().and_then(|name| name.to_str()) == Some(spec)
                    && schemas.join(spec).join("_index.yaml").is_file(),
                "unknown or empty --spec {spec:?}; expected a namespace with _index.yaml under {} or unified",
                schemas.display()
            );
        }
    }
    Ok(())
}

fn generate_targets(
    schemas: &Path,
    work: &[Target],
    markdown_indexes_checked: bool,
) -> anyhow::Result<()> {
    let (plans, loaded) = plan_targets(schemas, work, markdown_indexes_checked)?;
    validate_destinations(&plans)?;
    for plan in plans {
        plan.emit(schemas, &loaded)?;
    }
    Ok(())
}

type LoadedSpecs = BTreeMap<Option<String>, LoadedSpec>;

fn plan_targets(
    schemas: &Path,
    work: &[Target],
    markdown_indexes_checked: bool,
) -> anyhow::Result<(Vec<OutputPlan>, LoadedSpecs)> {
    let has_unified = work
        .iter()
        .any(|target| target.spec.as_deref() == Some("unified"));
    let has_markdown = work
        .iter()
        .any(|target| target.lang == "markdown" && target.spec.as_deref() != Some("unified"));
    for target in work {
        validate_target(schemas, target)?;
    }
    if has_markdown && !markdown_indexes_checked {
        markdown_namespaces(schemas)?;
    }

    let mut cache = SchemaCache::default();
    let mut loaded: BTreeMap<Option<String>, LoadedSpec> = BTreeMap::new();
    for target in work
        .iter()
        .filter(|target| target.spec.as_deref() != Some("unified"))
    {
        if let std::collections::btree_map::Entry::Vacant(entry) = loaded.entry(target.spec.clone())
        {
            let mut spec = cache.load_spec(schemas, target.spec.as_deref())?;
            spec.load_behaviour(schemas, target.spec.as_deref(), &mut cache)?;
            entry.insert(spec);
        }
    }

    // Link once across the same modeled families as a single unified run.
    // A family-only request still checks its own bindings if a unified
    // vocabulary is present, without imposing checks on unrelated families.
    let mut link = Vec::new();
    for family in SPEC_FAMILIES {
        let key = Some(family.spec.to_string());
        if has_unified && schemas.join(family.spec).join("_index.yaml").is_file() {
            if let std::collections::btree_map::Entry::Vacant(entry) = loaded.entry(key) {
                entry.insert(cache.load_spec(schemas, Some(family.spec))?);
            }
            link.push(family.spec);
        } else if loaded.contains_key(&key) {
            link.push(family.spec);
        }
    }
    let model = if has_unified || (!link.is_empty() && schemas.join("unified").is_dir()) {
        let unified = parser::unified::load_unified_schemas(&schemas.join("unified"))?;
        let inputs: Vec<_> = link
            .iter()
            .map(|&spec| {
                let data = &loaded[&Some(spec.to_string())];
                validator::UnifiedFamilyInput {
                    spec,
                    pages: &data.pages,
                    enums: &data.enums,
                    catalog_info: &data.info,
                }
            })
            .collect();
        Some(validator::validate_unified_bindings(&unified, &inputs)?)
    } else {
        None
    };

    let mut plans = work
        .iter()
        .map(|target| {
            if target.spec.as_deref() == Some("unified") {
                plan_unified(target, model.as_ref().expect("unified model linked"))
            } else {
                plan_target(schemas, target, &loaded[&target.spec])
            }
        })
        .collect::<anyhow::Result<Vec<_>>>()?;

    // Only the repository package has the aggregate facades. Partial schema
    // roots and arbitrary --out directories still emit standalone modules.
    let ts_package = work
        .iter()
        .find(|target| target.lang == "typescript" && target.out.ends_with(TS_PACKAGE_GENERATED))
        .filter(|_| {
            BINDING_SPECS
                .iter()
                .all(|spec| schemas.join(spec).join("_index.yaml").is_file())
        });
    if let Some(package) = ts_package {
        let barrel_target = Target {
            spec: None,
            lang: "typescript".to_string(),
            out: package
                .out
                .parent()
                .expect("TypeScript package directory")
                .into(),
            catalog_instances_out: None,
        };
        let barrel = plan_typescript_barrel(schemas, &package.out, &mut cache, &loaded, &plans)?;
        let mut plan = OutputPlan::new(&barrel_target);
        plan.file(
            barrel_target.out.join("index.ts"),
            barrel,
            "TypeScript package barrel",
        );
        plans.push(plan);
    }
    for target in work {
        if target.lang == "rust" {
            if let (Some(spec_name), Some(instances_path)) = (
                target.spec.as_deref(),
                target.catalog_instances_out.as_ref(),
            ) {
                if spec_family(spec_name).is_some() {
                    let parent = instances_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."))
                        .to_path_buf();
                    let inst_target = Target {
                        spec: Some(spec_name.to_string()),
                        lang: "rust".to_string(),
                        out: parent,
                        catalog_instances_out: None,
                    };
                    let data = &loaded[&Some(spec_name.to_string())];
                    let instances = emitters::rust::catalog::emit_reserved_instances(
                        spec_name,
                        &data.pages,
                        &data.info,
                    )
                    .map_err(|e| anyhow::anyhow!("catalog instance projection: {e}"))?;
                    let mut plan = OutputPlan::new(&inst_target);
                    plan.file(
                        instances_path.clone(),
                        instances,
                        format_args!("{spec_name} field catalog instances"),
                    );
                    plans.push(plan);
                }
            }
        }
    }
    let c_volatility_out = work
        .iter()
        .find(|target| {
            target.lang == "c"
                && matches!(
                    target.spec.as_deref(),
                    Some("cmis" | "sff-8636" | "sff-8472")
                )
                && target.out.ends_with("bindings/c/generated")
        })
        .map(|target| target.out.clone());
    if let Some(out) = c_volatility_out {
        let vol_target = Target {
            spec: None,
            lang: "c".to_string(),
            out,
            catalog_instances_out: None,
        };
        if let Some(plan) = plan_c_volatility(schemas, &vol_target, &mut cache, &loaded)? {
            plans.push(plan);
        }
    }
    Ok((plans, loaded))
}

fn plan_c_volatility(
    schemas: &Path,
    target: &Target,
    cache: &mut SchemaCache,
    loaded: &BTreeMap<Option<String>, LoadedSpec>,
) -> anyhow::Result<Option<OutputPlan>> {
    use crate::emitters::c::volatility::{emit_volatility_c_header, emit_volatility_c_source};
    use crate::ir::version::Family;

    if !BINDING_SPECS
        .iter()
        .all(|spec| schemas.join(spec).join("_index.yaml").is_file())
    {
        return Ok(None);
    }
    let mut owned = Vec::new();
    for (spec, family, required_page) in [
        ("cmis", Family::Cmis, "CmisLowerMemory"),
        ("sff-8636", Family::Sff8636, "Sff8636LowerMemory"),
        ("sff-8472", Family::Sff8472, "page_a0h_base_memory"),
    ] {
        let pages = if let Some(data) = loaded.get(&Some(spec.to_string())) {
            data.pages.clone()
        } else {
            cache.load_spec(schemas, Some(spec))?.pages
        };
        if !pages.iter().any(|p| p.id == required_page) {
            // Synthetic fixture schema trees without the full audited families
            // skip volatility generation cleanly.
            return Ok(None);
        }
        owned.push((family, pages));
    }
    let refs: Vec<(Family, &[PageSchema])> = owned
        .iter()
        .map(|(family, pages)| (*family, pages.as_slice()))
        .collect();
    let header = emit_volatility_c_header();
    let source = emit_volatility_c_source(&refs)?;
    let mut plan = OutputPlan::new(target);
    let vol_dir = target.out.join("volatility");
    plan.dirs.push(vol_dir.clone());
    plan.file(
        vol_dir.join("xcvr_volatility_tables.h"),
        header.to_string(),
        "C volatility table header",
    );
    plan.file(
        vol_dir.join("xcvr_volatility_tables.c"),
        source,
        "C volatility table source",
    );
    Ok(Some(plan))
}

fn plan_typescript_barrel(
    schemas: &Path,
    out: &Path,
    cache: &mut SchemaCache,
    loaded: &BTreeMap<Option<String>, LoadedSpec>,
    selected: &[OutputPlan],
) -> anyhow::Result<String> {
    // Get the trio's module inventory from the same plans used to write the
    // files. Plan, but do not write, missing specs in a subset invocation.
    let mut specs = BINDING_SPECS.to_vec();
    if schemas.join(COMPANION_SPEC).join("_index.yaml").is_file() {
        specs.push(COMPANION_SPEC);
    }
    let targets: Vec<_> = specs
        .into_iter()
        .map(|spec| Target {
            spec: Some(spec.to_string()),
            lang: "typescript".to_string(),
            out: out.into(),
            catalog_instances_out: None,
        })
        .collect();
    let mut extra = Vec::new();
    for target in &targets {
        if selected
            .iter()
            .any(|plan| same_ts_target(&plan.target, target))
        {
            continue;
        }
        let plan = if let Some(data) = loaded.get(&target.spec) {
            plan_target(schemas, target, data)?
        } else {
            plan_target(
                schemas,
                target,
                &cache.load_spec(schemas, target.spec.as_deref())?,
            )?
        };
        extra.push(plan);
    }
    let mut modules = BTreeMap::<&Path, (usize, &PlannedFile)>::new();
    for (step, plan) in selected
        .iter()
        .filter(|plan| {
            targets
                .iter()
                .any(|target| same_ts_target(&plan.target, target))
        })
        .chain(extra.iter())
        .enumerate()
    {
        for file in &plan.files {
            let path = file.path.strip_prefix(out)?;
            if let Some((previous_step, previous)) = modules.insert(path, (step, file)) {
                anyhow::ensure!(
                    previous_step != step
                        && previous.source == file.source
                        && previous.contents == file.contents,
                    "output destination collision at {}: {} and {}",
                    file.path.display(),
                    previous.source,
                    file.source,
                );
            }
        }
    }
    Ok(emitters::typescript::emit_barrel(modules.into_keys()))
}

fn same_ts_target(a: &Target, b: &Target) -> bool {
    a.lang == b.lang && a.spec == b.spec && a.out == b.out
}

fn plan_target(schemas: &Path, target: &Target, data: &LoadedSpec) -> anyhow::Result<OutputPlan> {
    let spec = target.spec.as_deref();
    let lang = target.lang.as_str();
    let out = &target.out;
    let LoadedSpec {
        enum_pairs,
        page_pairs,
        enums: enum_schemas,
        pages: page_schemas,
        machines: state_machine_schemas,
        rust_machines: rust_machine_outputs,
        info,
    } = data;
    let mut plan = OutputPlan::new(target);
    let rust_mode = lang == "rust";
    let python_mode = lang == "python";
    let go_mode = lang == "go";
    let php_mode = lang == "php";
    let c_mode = lang == "c";
    let ts_mode = lang == "typescript";
    let java_mode = lang == "java";
    let csharp_mode = lang == "csharp";
    let openapi_mode = lang == "openapi";
    let markdown_mode = lang == "markdown";

    // Preflight checked C before any writes. A marked CMIS page is required;
    // unsupported SFF pages remain explicit skips.
    let mut checked_pages = Vec::new();
    if c_mode {
        use ir::checked::{select_checked_c, CheckedCSelection};
        for (path, schema) in page_pairs {
            let namespace = presence::namespace_of(schemas, path);
            let Some(selection) = select_checked_c(spec, namespace.as_deref(), schema) else {
                continue;
            };
            let stem = format!("{}_revision", camel_to_snake(&schema.id));
            match emitters::c::revision::plan_checked_page(schema, &format!("pages/{stem}.h")) {
                Ok(planned) => checked_pages.push((path, stem, planned)),
                // SFF keeps the additive surface: a page without a compatible
                // checked C representation is reported, while raw output stays.
                Err(reason) if selection == CheckedCSelection::IfRepresentable => {
                    eprintln!("checked C page skipped ({}): {reason}", schema.id);
                }
                Err(reason) => {
                    return Err(anyhow::anyhow!("checked page {}: {reason}", schema.id));
                }
            }
        }
    }

    // Preflight ALL checked Python pages before writing ANY output file
    // of this invocation (raw enums, pages and the media helper
    // included): a planning or emission error must leave the whole
    // output tree untouched, with no partial generated files. Target
    // selection is derived, never hand-listed: every page owned by a
    // modeled family namespace (cmis, sff-8636, sff-8472 — the spec
    // directory owning its schema file) that carries field-version
    // metadata (`is_versioned`) gets a checked sibling; unversioned
    // pages and every other namespace get none.
    let mut checked_python_outputs = Vec::new();
    if python_mode {
        for (path, schema) in page_pairs {
            let namespace = presence::namespace_of(schemas, path);
            let family = namespace.as_deref().and_then(spec_family);
            if family.is_none() {
                continue;
            }
            if !schema.is_versioned() {
                continue;
            }
            let planned = ir::checked::plan_checked_page(schema).map_err(anyhow::Error::msg)?;
            let code = emitters::python::emit_checked_page(schema, &planned)
                .map_err(anyhow::Error::msg)?;
            let stem = format!("{}_revision", camel_to_snake(&schema.id));
            checked_python_outputs.push((path, stem, code));
        }
    }

    if python_mode || go_mode || ts_mode || c_mode || openapi_mode {
        plan.dirs.push(out.join("enums"));
    }
    if c_mode || openapi_mode {
        plan.dirs.push(out.join("pages"));
    }
    if php_mode {
        plan.dirs.push(out.join("Enums"));
    }

    if markdown_mode {
        plan_markdown(schemas, spec, out, data, &mut plan)?;
        plan.summary = format!(
            "Generated markdown reference to {} ({} enum(s), {} page(s), lang={})",
            out.display(),
            enum_pairs.len(),
            page_pairs.len(),
            lang,
        );
        return Ok(plan);
    }

    let emitter: &dyn Emitter = match lang {
        "python" => &PythonEmitter,
        "go" => &GoEmitter,
        "php" => &PhpEmitter,
        "c" => &CEmitter,
        "typescript" => &TypeScriptEmitter,
        "java" => &JavaEmitter,
        "csharp" => &CSharpEmitter,
        "openapi" => &OpenApiEmitter,
        _ => &RustEmitter,
    };
    for (path, schema) in enum_pairs {
        let code = emitter.emit_enum(schema);
        let out_file = if python_mode {
            out.join("enums")
                .join(format!("{}.py", camel_to_snake(&schema.id)))
        } else if go_mode {
            out.join("enums")
                .join(format!("{}.go", camel_to_snake(&schema.id)))
        } else if php_mode {
            out.join("Enums").join(format!("{}.php", schema.id))
        } else if c_mode {
            out.join("enums")
                .join(format!("{}.h", camel_to_snake(&schema.id)))
        } else if ts_mode {
            out.join("enums")
                .join(format!("{}.ts", camel_to_snake(&schema.id)))
        } else if java_mode {
            // Java requires the public type and the filename to match.
            // type_name is PascalCase; schema.id is not always (the six SFF-8472 pages).
            out.join(format!("{}.java", JavaNaming.type_name(&schema.id)))
        } else if csharp_mode {
            out.join(format!("{}.cs", schema.id))
        } else if openapi_mode {
            out.join("enums")
                .join(format!("{}.schema.json", camel_to_snake(&schema.id)))
        } else {
            out.join(format!("{}.rs", schema.id))
        };
        plan.file(out_file, code, path.display());
        if c_mode {
            if let Some((filename, table)) = emitters::c::legacy_tables::emit(schema)? {
                plan.file(out.join("catalog").join(filename), table, path.display());
            }
        }
    }

    let media_plan = media_interface::plan_from_schemas(page_schemas, enum_schemas)?;
    if let Some(ref media) = media_plan {
        if python_mode {
            plan.file(
                out.join("enums").join("cmis_media_interface.py"),
                emitters::python::emit_media_interface(media),
                "media interface helper",
            );
        } else if go_mode {
            plan.file(
                out.join("enums").join("cmis_media_interface.go"),
                emitters::go::emit_media_interface(media),
                "media interface helper",
            );
        } else if php_mode {
            plan.file(
                out.join("Enums").join("CmisMediaInterface.php"),
                emitters::php::emit_media_interface(media),
                "media interface helper",
            );
        } else if c_mode {
            plan.file(
                out.join("enums").join("cmis_media_interface.h"),
                emitters::c::emit_media_interface(media),
                "media interface helper",
            );
        } else if ts_mode {
            plan.file(
                out.join("enums").join("cmis_media_interface.ts"),
                emitters::typescript::emit_media_interface(media),
                "media interface helper",
            );
        } else if java_mode {
            // Java requires the public class and the filename to match.
            plan.file(
                out.join("CmisMediaInterface.java"),
                emitters::java::emit_media_interface(media),
                "media interface helper",
            );
        } else if csharp_mode {
            plan.file(
                out.join("CmisMediaInterface.cs"),
                emitters::csharp::emit_media_interface(media),
                "media interface helper",
            );
        }
    }

    for (path, schema) in page_pairs {
        if c_mode {
            let file_stem = camel_to_snake(&schema.id);
            let header_rel = format!("pages/{file_stem}.h");
            let header = CEmitter.emit_page_header(schema);
            let source = CEmitter.emit_page_source(schema, &header_rel);
            plan.file(out.join(&header_rel), header, path.display());
            plan.file(
                out.join("pages").join(format!("{file_stem}.c")),
                source,
                path.display(),
            );
            continue;
        }
        if rust_mode {
            // Plan the same flat and per-revision files as emit_page_dispatched.
            let name = format!("{}.rs", schema.id);
            plan.file(out.join(&name), emitter.emit_page(schema), path.display());
            if schema.is_versioned() {
                for rev in ir::checked::plan_domain(schema) {
                    plan.file(
                        out.join(format!("v{}", rev.dirname())).join(&name),
                        emitters::rust::per_rev::emit_page_per_rev(schema, *rev),
                        path.display(),
                    );
                }
            }
            continue;
        }
        let code = emitter.emit_page(schema);
        let out_file = if python_mode {
            out.join(format!("{}.py", camel_to_snake(&schema.id)))
        } else if go_mode {
            out.join(format!("{}.go", camel_to_snake(&schema.id)))
        } else if php_mode {
            out.join(format!("{}.php", PhpNaming.type_name(&schema.id)))
        } else if ts_mode {
            out.join(format!("{}.ts", camel_to_snake(&schema.id)))
        } else if java_mode {
            out.join(format!("{}.java", JavaNaming.type_name(&schema.id)))
        } else if csharp_mode {
            out.join(format!("{}.cs", schema.id))
        } else {
            out.join("pages")
                .join(format!("{}.schema.json", camel_to_snake(&schema.id)))
        };
        plan.file(out_file, code, path.display());
    }

    // Checked Python siblings join the same flat generated tree as
    // the raw pages; they were all planned and rendered above, before
    // any output file of this invocation was written.
    if python_mode {
        for (path, stem, code) in &checked_python_outputs {
            plan.file(
                out.join(format!("{stem}.py")),
                code.clone(),
                format_args!("checked Python page from {}", path.display()),
            );
        }
    }

    if c_mode {
        // Field-catalog table (P-OBS basic/catalog): one header and
        // source pair per spec under catalog/.
        if let Some(spec) = spec.filter(|spec| spec_family(spec).is_some()) {
            let stem = spec.replace('-', "");
            let header = emitters::c::catalog::emit_catalog_c_header(spec, page_schemas, info)
                .map_err(|e| anyhow::anyhow!("catalog emission: {e}"))?;
            let source = emitters::c::catalog::emit_catalog_c_source(spec, page_schemas, info)
                .map_err(|e| anyhow::anyhow!("catalog emission: {e}"))?;
            let instances = emitters::c::catalog::emit_reserved_instances(spec, page_schemas, info)
                .map_err(|e| anyhow::anyhow!("catalog instance projection: {e}"))?;
            plan.file(
                out.join("catalog").join(format!("{stem}_catalog.h")),
                header,
                format_args!("{spec} field catalog"),
            );
            plan.file(
                out.join("catalog").join(format!("{stem}_catalog.c")),
                source,
                format_args!("{spec} field catalog"),
            );
            plan.file(
                out.join("catalog").join(format!("{stem}_instances.inc")),
                instances,
                format_args!("{spec} field catalog instances"),
            );
        }
        for (path, stem, planned) in checked_pages {
            let origin = format_args!("checked C page from {}", path.display()).to_string();
            plan.file(
                out.join("pages").join(format!("{stem}.h")),
                planned.header,
                &origin,
            );
            plan.file(
                out.join("pages").join(format!("{stem}.c")),
                planned.source,
                &origin,
            );
        }
        // Internal behaviour tables: a pair per machine and the shared descriptor.
        if !state_machine_schemas.is_empty() {
            let fsm_dir = out.join("fsm");
            plan.file(
                fsm_dir.join("behaviour_tables.h"),
                emitters::c::emit_shared_types_header(),
                "shared C behaviour types",
            );
            for (path, schema) in state_machine_schemas {
                let stem = camel_to_snake(&schema.id);
                let header = emitters::c::emit_state_machine_c_header(schema, enum_schemas)?;
                let source = emitters::c::emit_state_machine_c_source(schema, enum_schemas)?;
                plan.file(fsm_dir.join(format!("{stem}.h")), header, path.display());
                plan.file(fsm_dir.join(format!("{stem}.c")), source, path.display());
            }
        }
        plan.accumulated_file(out.join("openxcvr_generated.h"), "C umbrella header");
        plan.finish = Finish::CUmbrella;
    }

    if rust_mode {
        // Wire the tree: generated/mod.rs plus one mod.rs per revision
        // directory, so a regen never needs hand-maintained module
        // declarations (see emitters::rust::module).
        use emitters::rust::module::{emit_mod_rs, emit_rev_mod_rs};
        use emitters::rust::pages::is_versioned;
        use ir::version::Rev;
        let spec_name = spec.unwrap_or("<spec>");
        let mut enum_ids: Vec<String> = enum_schemas.iter().map(|s| s.id.clone()).collect();
        enum_ids.sort();
        let mut page_ids: Vec<String> = page_schemas.iter().map(|s| s.id.clone()).collect();
        page_ids.sort();
        let mut versioned_ids: Vec<String> = page_schemas
            .iter()
            .filter(|s| is_versioned(s))
            .map(|s| s.id.clone())
            .collect();
        versioned_ids.sort();
        // Per-revision directory set: the family domain the
        // generated spec names (CMIS for spec-less union runs),
        // empty when nothing is versioned.
        let revs: &[Rev] = if versioned_ids.is_empty() {
            &[]
        } else {
            ir::version::family_revs_for_spec(Some(spec_name))
        };
        // State-machine behaviour tables: one
        // module per machine under generated/fsm/, plus the fsm/
        // mod.rs wiring. Machines absent from the spec's index emit
        // nothing, and generated/mod.rs declares `pub mod fsm;`
        // only when at least one was collected.
        let mut fsm_machine_ids: Vec<String> = state_machine_schemas
            .iter()
            .map(|(_, s)| s.id.clone())
            .collect();
        fsm_machine_ids.sort();
        if !fsm_machine_ids.is_empty() {
            let fsm_dir = out.join("fsm");
            for (path, stem, code) in rust_machine_outputs {
                plan.file(
                    fsm_dir.join(format!("{stem}.rs")),
                    code.clone(),
                    path.display(),
                );
            }
            plan.file(
                fsm_dir.join("mod.rs"),
                emitters::rust::state_machines::emit_fsm_mod_rs(spec_name, &fsm_machine_ids),
                "Rust behaviour module index",
            );
        }
        plan.file(
            out.join("mod.rs"),
            emit_mod_rs(
                spec_name,
                &enum_ids,
                &page_ids,
                &versioned_ids,
                revs,
                &fsm_machine_ids,
            ),
            "Rust module index",
        );
        for rev in revs {
            plan.file(
                out.join(format!("v{}", rev.dirname())).join("mod.rs"),
                emit_rev_mod_rs(spec_name, *rev, &enum_ids, &versioned_ids),
                "Rust revision module index",
            );
        }
        if spec_family(spec_name).is_some() {
            let catalog = emitters::rust::catalog::emit_catalog(spec_name, page_schemas, info)
                .map_err(|e| anyhow::anyhow!("catalog emission: {e}"))?;
            plan.file(
                out.join("catalog.rs"),
                catalog,
                format_args!("{spec_name} field catalog"),
            );
        }
    }

    plan.summary = format!(
        "Generated {} enum(s) + {} page(s) to {} (lang={})",
        enum_pairs.len(),
        page_pairs.len() + checked_python_outputs.len(),
        out.display(),
        lang,
    );
    Ok(plan)
}

enum Finish {
    None,
    CUmbrella,
    Markdown,
}

struct OutputPlan {
    target: Target,
    dirs: Vec<PathBuf>,
    files: Vec<PlannedFile>,
    finish: Finish,
    summary: String,
}

struct PlannedFile {
    path: PathBuf,
    // The C umbrella and Markdown tree are rendered against the accumulated
    // on-disk tree, in the original target order. Reserve those paths too.
    contents: Option<String>,
    source: String,
}

impl OutputPlan {
    fn new(target: &Target) -> Self {
        Self {
            target: target.clone(),
            dirs: vec![target.out.clone()],
            files: Vec::new(),
            finish: Finish::None,
            summary: String::new(),
        }
    }

    fn file(&mut self, path: PathBuf, contents: String, source: impl std::fmt::Display) {
        self.files.push(PlannedFile {
            path,
            contents: Some(contents),
            source: source.to_string(),
        });
    }

    fn accumulated_file(&mut self, path: PathBuf, source: impl std::fmt::Display) {
        self.files.push(PlannedFile {
            path,
            contents: None,
            source: source.to_string(),
        });
    }

    fn emit(
        self,
        schemas: &Path,
        loaded: &BTreeMap<Option<String>, LoadedSpec>,
    ) -> anyhow::Result<()> {
        let Target { spec, out, .. } = &self.target;
        for dir in self.dirs {
            fs::create_dir_all(&dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }
        for file in self.files {
            if let Some(contents) = file.contents {
                let path = file.path;
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("failed to create {}", parent.display()))?;
                }
                fs::write(&path, contents)
                    .with_context(|| format!("failed to write {}", path.display()))?;
            }
        }
        match self.finish {
            Finish::None => {}
            Finish::CUmbrella => write_c_umbrella(out)?,
            Finish::Markdown => {
                let data = &loaded[spec];
                emitters::markdown::emit_tree(
                    schemas,
                    spec.as_deref(),
                    out,
                    &data.enum_pairs,
                    &data.page_pairs,
                )?;
            }
        }
        if !self.summary.is_empty() {
            println!("{}", self.summary);
        }
        Ok(())
    }
}

fn plan_markdown(
    schemas: &Path,
    spec: Option<&str>,
    out: &Path,
    data: &LoadedSpec,
    plan: &mut OutputPlan,
) -> anyhow::Result<()> {
    use emitters::markdown::{enums::enum_file_stem, pages::page_file_stem};
    let namespace = |path: &Path| {
        presence::namespace_of(schemas, path)
            .unwrap_or_else(|| spec.unwrap_or("ungrouped").to_string())
    };
    let mut owners = BTreeSet::new();
    for (path, schema) in &data.page_pairs {
        let owner = namespace(path);
        let dest = out
            .join(&owner)
            .join("pages")
            .join(format!("{}.md", page_file_stem(schema)));
        plan.accumulated_file(dest, path.display());
        owners.insert(owner);
    }
    for (path, schema) in &data.enum_pairs {
        let owner = namespace(path);
        let dest = out
            .join(&owner)
            .join("enums")
            .join(format!("{}.md", enum_file_stem(schema)));
        plan.accumulated_file(dest, path.display());
        owners.insert(owner);
    }
    for owner in owners {
        // The emitter needs an owning index even for imported or ungrouped schemas.
        anyhow::ensure!(
            schemas.join(&owner).join("_index.yaml").is_file(),
            "missing Markdown index for namespace {owner:?}"
        );
        plan.accumulated_file(
            out.join(&owner).join("index.md"),
            format_args!("{owner} Markdown index"),
        );
    }
    plan.accumulated_file(out.join("index.md"), "top-level Markdown index");
    plan.finish = Finish::Markdown;
    Ok(())
}

fn validate_destinations(plans: &[OutputPlan]) -> anyhow::Result<()> {
    use std::path::Component;

    fn check_path(path: &Path, dir: bool) -> anyhow::Result<()> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("checking output destination {}", path.display()))
            }
        };
        anyhow::ensure!(
            (dir && meta.is_dir()) || (!dir && meta.is_file()),
            "output destination collision at {}: expected a {} (not a symlink or a different entry type)",
            path.display(), if dir { "directory" } else { "regular file" },
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            anyhow::ensure!(
                dir || meta.nlink() == 1,
                "output destination collision at {}: file is hard-linked",
                path.display()
            );
        }
        Ok(())
    }

    fn resolve_output_root(out: &Path) -> anyhow::Result<PathBuf> {
        let abs = normalize_path(&std::path::absolute(out)?);
        let mut suffix = Vec::new();
        let mut cursor = abs.as_path();
        // Refuse if the caller's `--out` root itself is a symlink (or non-dir);
        // only pre-existing ancestors strictly ABOVE `out` (such as macOS
        // `/var -> /private/var`) may resolve through OS-owned symlinks.
        let mut at_root = true;
        loop {
            match fs::symlink_metadata(cursor) {
                Ok(link_meta) => {
                    if at_root {
                        anyhow::ensure!(
                            link_meta.is_dir(),
                            "output destination collision at {}: expected a directory (not a symlink or a different entry type)",
                            cursor.display()
                        );
                    } else {
                        let meta = fs::metadata(cursor).with_context(|| {
                            format!("checking output root {}", cursor.display())
                        })?;
                        anyhow::ensure!(
                            meta.is_dir(),
                            "output destination collision at {}: expected a directory",
                            cursor.display()
                        );
                    }
                    let mut resolved = fs::canonicalize(cursor)
                        .with_context(|| format!("resolving output root {}", cursor.display()))?;
                    for part in suffix.into_iter().rev() {
                        resolved.push(part);
                    }
                    return Ok(normalize_path(&resolved));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    at_root = false;
                    let Some(name) = cursor.file_name() else {
                        return Ok(abs);
                    };
                    suffix.push(name.to_os_string());
                    let Some(parent) = cursor.parent() else {
                        return Ok(abs);
                    };
                    cursor = parent;
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("checking output root {}", cursor.display()))
                }
            }
        }
    }

    fn check_dirs(dirs: &mut BTreeSet<PathBuf>, root: &Path, dir: &Path) -> anyhow::Result<()> {
        let rel = dir.strip_prefix(root).with_context(|| {
            format!(
                "invalid output directory {} (expected under {})",
                dir.display(),
                root.display()
            )
        })?;
        anyhow::ensure!(
            rel.components().all(|c| matches!(c, Component::Normal(_))),
            "invalid output directory {} (expected under {})",
            dir.display(),
            root.display()
        );
        let mut current = root.to_path_buf();
        dirs.insert(current.clone());
        for component in rel.components() {
            current.push(component);
            if dirs.insert(current.clone()) {
                check_path(&current, true)?;
            }
        }
        Ok(())
    }

    fn case_key(path: &Path) -> String {
        path.to_string_lossy().to_lowercase()
    }

    let mut files = BTreeMap::<PathBuf, (usize, &PlannedFile)>::new();
    let mut case_files = BTreeMap::<String, PathBuf>::new();
    let mut dirs = BTreeSet::new();
    let mut case_dirs = BTreeMap::<String, PathBuf>::new();
    for (step, plan) in plans.iter().enumerate() {
        let out_root = resolve_output_root(&plan.target.out)?;
        for dir in &plan.dirs {
            let rel = dir.strip_prefix(&plan.target.out).with_context(|| {
                format!(
                    "invalid output directory {} (expected under {})",
                    dir.display(),
                    plan.target.out.display()
                )
            })?;
            check_dirs(&mut dirs, &out_root, &out_root.join(rel))?;
        }
        for file in &plan.files {
            let rel = file.path.strip_prefix(&plan.target.out)?;
            anyhow::ensure!(
                !rel.as_os_str().is_empty()
                    && rel.components().all(|c| matches!(c, Component::Normal(_))),
                "invalid output destination {} for {} (expected a file under {})",
                file.path.display(),
                file.source,
                plan.target.out.display(),
            );
            let path = normalize_path(&out_root.join(rel));
            if let Some(parent) = path.parent() {
                check_dirs(&mut dirs, &out_root, parent)?;
            }
            let folded = case_key(&path);
            if let Some((original_step, original)) = files.get(&path) {
                // Imported files may be emitted by several specs. Only the
                // same producer may repeat, and only with the same bytes
                // (or for the explicitly accumulated indexes above).
                anyhow::ensure!(
                    *original_step != step
                        && original.source == file.source
                        && original.contents == file.contents,
                    "output destination collision at {}: {} and {}",
                    file.path.display(),
                    original.source,
                    file.source,
                );
            } else if let Some(other) = case_files.get(&folded) {
                let (_, original) = &files[other];
                anyhow::bail!(
                    "case-insensitive output destination collision between {} ({}) and {} ({})",
                    other.display(),
                    original.source,
                    file.path.display(),
                    file.source,
                );
            } else {
                check_path(&path, false)?;
                files.insert(path.clone(), (step, file));
                case_files.insert(folded, path);
            }
        }
    }
    for dir in &dirs {
        let folded = case_key(dir);
        if let Some(other) = case_dirs.get(&folded) {
            if other != dir {
                anyhow::bail!(
                    "case-insensitive output directory collision between {} and {}",
                    other.display(),
                    dir.display(),
                );
            }
        } else {
            case_dirs.insert(folded.clone(), dir.clone());
        }
        if let Some(file_path) = case_files.get(&folded) {
            anyhow::bail!(
                "output destination collision at {}: required as both file ({}) and directory",
                dir.display(),
                file_path.display()
            );
        }
    }
    Ok(())
}

fn plan_unified(target: &Target, model: &UnifiedModel) -> anyhow::Result<OutputPlan> {
    let files = match target.lang.as_str() {
        "rust" => emitters::rust::unified::emit_unified(model)?,
        "c" => emitters::c::unified::emit_unified(model)?,
        "python" => emitters::python::unified::emit_unified(model)?,
        "go" => emitters::go::unified::emit_unified(model)?,
        "php" => emitters::php::unified::emit_unified(model)?,
        "markdown" => emitters::markdown::unified::emit_unified(model)?,
        _ => unreachable!(),
    };
    let mut plan = OutputPlan::new(target);
    for UnifiedFile { path, contents } in files {
        plan.file(target.out.join(path), contents, "unified surface");
    }
    plan.summary = format!("Generated unified surface (lang={})", target.lang);
    Ok(plan)
}

#[derive(Default)]
struct SchemaCache {
    indexes: IndexCache,
    enums: BTreeMap<PathBuf, EnumSchema>,
    pages: BTreeMap<PathBuf, (PageSchema, CatalogPageInfo)>,
    machines: BTreeMap<PathBuf, StateMachineSchema>,
}

struct LoadedSpec {
    enum_pairs: Vec<(PathBuf, EnumSchema)>,
    page_pairs: Vec<(PathBuf, PageSchema)>,
    enums: Vec<EnumSchema>,
    pages: Vec<PageSchema>,
    info: BTreeMap<String, CatalogPageInfo>,
    machines: Vec<(PathBuf, StateMachineSchema)>,
    rust_machines: Vec<(PathBuf, String, String)>,
}

impl SchemaCache {
    fn load_spec(&mut self, schemas: &Path, spec: Option<&str>) -> anyhow::Result<LoadedSpec> {
        let enum_pairs = load_schemas(
            &mut self.enums,
            IndexLoader::collect_enum_schemas(schemas, spec)?,
            "enum",
            parser::enums::load_enum_schema,
        )?;
        let enums: Vec<_> = enum_pairs
            .iter()
            .map(|(_, schema)| schema.clone())
            .collect();
        validator::validate_enums(&enums)?;

        let mut page_pairs = Vec::new();
        let mut info = BTreeMap::new();
        let indexes = &mut self.indexes;
        for (path, (page, facts)) in load_schemas(
            &mut self.pages,
            IndexLoader::collect_page_schemas(schemas, spec)?,
            "page",
            |path| {
                let page = parser::pages::load_page_schema_with_cache(
                    path,
                    &|p| p.display().to_string(),
                    indexes,
                )?;
                validator::validate_checked_c_owner(
                    &page,
                    presence::namespace_of(schemas, path).as_deref(),
                )?;
                let facts = CatalogPageInfo {
                    banked: page.is_banked(),
                    page_select: page.page_select_byte(),
                    path: Some(path.display().to_string()),
                };
                Ok((page, facts))
            },
        )? {
            info.insert(page.id.clone(), facts);
            page_pairs.push((path, page));
        }
        let pages: Vec<_> = page_pairs.iter().map(|(_, page)| page.clone()).collect();
        validator::validate_pages(&pages)?;
        validator::validate_page_enum_refs(&pages, &enums)?;
        Ok(LoadedSpec {
            enum_pairs,
            page_pairs,
            enums,
            pages,
            info,
            machines: Vec::new(),
            rust_machines: Vec::new(),
        })
    }
}

/// Cache by source path, not by requested spec: the binding trio and
/// companion/Markdown namespaces can all import the same schema files.
fn load_schemas<T: Clone>(
    cache: &mut BTreeMap<PathBuf, T>,
    paths: Vec<PathBuf>,
    kind: &str,
    mut load: impl FnMut(&Path) -> anyhow::Result<T>,
) -> anyhow::Result<Vec<(PathBuf, T)>> {
    let mut loaded = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        let schema = match cache.entry(path.clone()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => match load(&path) {
                Ok(schema) => entry.insert(schema),
                Err(error) => {
                    errors.push(format!("{}: {error:#}", path.display()));
                    continue;
                }
            },
        };
        loaded.push((path, schema.clone()));
    }
    anyhow::ensure!(
        errors.is_empty(),
        "failed to load {} {kind} schema(s):\n{}",
        errors.len(),
        errors.join("\n")
    );
    Ok(loaded)
}

impl LoadedSpec {
    fn load_behaviour(
        &mut self,
        schemas: &Path,
        spec: Option<&str>,
        cache: &mut SchemaCache,
    ) -> anyhow::Result<()> {
        self.machines = load_schemas(
            &mut cache.machines,
            IndexLoader::collect_state_machine_schemas(schemas, spec)?,
            "state machine",
            parser::state_machines::load_state_machine_schema,
        )?;
        // Every language checks machine/enum parity using the Rust renderer.
        for (path, schema) in &self.machines {
            let code =
                emitters::rust::state_machines::emit_state_machine_rust(schema, &self.enums)?;
            self.rust_machines
                .push((path.clone(), camel_to_snake(&schema.id), code));
        }
        presence::validate_presence_by_namespace(schemas, &self.page_pairs, &self.info)
            .map_err(|e| anyhow::anyhow!("presence classification: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::generate;
    use std::fs;

    #[test]
    fn checked_python_failure_neither_overwrites_nor_creates_files() {
        let temp = tempfile::tempdir().unwrap();
        let schemas = temp.path().join("schemas");
        let cmis = schemas.join("cmis");
        fs::create_dir_all(&cmis).unwrap();
        for (name, yaml) in [
            (
                "_index.yaml",
                "schema: openxcvr.schema_index.v1\nkind: memory_map\nincludes: [enum.yaml, page.yaml]\n",
            ),
            (
                "enum.yaml",
                "schema: openxcvr.enum.v2\nkind: enum\nid: ProbeEnum\ntitle: Probe enum\nentries:\n  - { value: 0, name: Off, description: Off }\n",
            ),
            (
                "page.yaml",
                "schema: openxcvr.page.v2\nkind: page\nid: ProbePage\ntitle: Probe page\npage_address: '01h'\nfields:\n  - { name: retyped, offset: 128, type: bool, changed_in: [{ rev: '5.0', type: u8 }] }\n",
            ),
        ] {
            fs::write(cmis.join(name), yaml).unwrap();
        }
        let out = temp.path().join("out");
        fs::create_dir_all(out.join("enums")).unwrap();
        let sentinel = out.join("enums/probe_enum.py");
        fs::write(&sentinel, b"existing enum\n").unwrap();

        let error = generate(&schemas, Some("cmis"), &out, "python").unwrap_err();

        assert_eq!(
            error.to_string(),
            "ProbePage.retyped revision 5.0: incompatible Python representation: original \"bool\", resolved \"int\""
        );
        let files: Vec<_> = walkdir::WalkDir::new(out)
            .into_iter()
            .map(Result::unwrap)
            .filter(|entry| entry.file_type().is_file())
            .map(walkdir::DirEntry::into_path)
            .collect();
        assert_eq!(files.as_slice(), std::slice::from_ref(&sentinel));
        assert_eq!(fs::read(sentinel).unwrap(), b"existing enum\n");
    }

    #[test]
    fn unified_rejects_language_before_loading_schemas_or_creating_output() {
        let temp = tempfile::tempdir().unwrap();
        let schemas = temp.path().join("schemas");
        let out = temp.path().join("out");
        for (lang, expected) in [
            (
                "unknown",
                "unsupported --lang \"unknown\"; expected rust, python, go, php, c, typescript, java, csharp, openapi, or markdown",
            ),
            (
                "typescript",
                "unsupported --lang typescript for --spec unified; supported languages: rust, c, python, go, php, markdown",
            ),
        ] {
            let error = generate(&schemas, Some("unified"), &out, lang).unwrap_err();
            assert_eq!(error.to_string(), expected);
            assert!(!out.exists());
        }

        let error = generate(&schemas, Some("unified"), &out, "rust").unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "failed to read unified schema directory {}",
                schemas.join("unified").display()
            )
        );
        assert!(!out.exists());
    }
}
