//! Compile the Rust readers for every companion page schema, without keeping
//! a second copy of the generated source in the repository.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, ensure, Context, Result};
use openxcvr_codegen::emitters::rust::pages::emit_page as emit_rust_page;
use openxcvr_codegen::emitters::rust::state_machines::emit_state_machine_rust;
use openxcvr_codegen::emitters::rust::RustEmitter;
use openxcvr_codegen::emitters::Emitter;
use openxcvr_codegen::ir::naming::{camel_to_snake, NamingPolicy, RustNaming};
use openxcvr_codegen::parser::enums::load_enum_schema;
use openxcvr_codegen::parser::index::{probe_schema_kind, IndexLoader};
use openxcvr_codegen::parser::pages::load_page_schema;
use openxcvr_codegen::parser::state_machines::load_state_machine_schema;
use openxcvr_codegen::validator::{validate_enums, validate_page_enum_refs, validate_pages};
use walkdir::WalkDir;

const NAMESPACES: [&str; 11] = [
    "c-cmis-1.0",
    "c-cmis-1.1",
    "c-cmis-1.2",
    "c-cmis-1.3",
    "c-cmis-1.4",
    "c-cmis-1.5",
    "cmis-ff-1.0",
    "cmis-lt-1.0",
    "cmis-vcs-1.0",
    "cmis-vcs-1.1",
    "elsfp-1.0",
];

#[test]
fn companion_codegen_compile() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas")
        .canonicalize()
        .context("resolve the schemas directory")?;
    let output = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let mut lib = String::from("#![allow(unused_imports)]\n");
    let mut counts = Vec::new();
    for namespace in NAMESPACES {
        let module = namespace.replace(['-', '.'], "_");
        let dir = output.path().join(&module);
        fs::create_dir(&dir)?;
        let count =
            emit_namespace(&root, namespace, &dir).with_context(|| namespace.to_string())?;
        counts.push((namespace, count));
        lib.push_str(&format!("pub mod {module};\n"));
    }
    fs::write(output.path().join("lib.rs"), lib)?;

    // Indexed setters use the real openxcvr_core::supplied::SpanError.
    let core = core_rlib()?;
    let mut extern_core = OsString::from("openxcvr_core=");
    extern_core.push(&core);
    let mut deps = OsString::from("dependency=");
    deps.push(
        core.parent()
            .context("locate Cargo's profile directory")?
            .join("deps"),
    );
    let compile = Command::new("rustc")
        .current_dir(output.path())
        .args(["--edition", "2021", "--crate-type", "lib", "lib.rs"])
        .arg("--extern")
        .arg(extern_core)
        .arg("-L")
        .arg(deps)
        .output()
        .context("run rustc on all companion readers")?;
    ensure!(
        compile.status.success(),
        "companion readers failed to compile ({}):\n{}",
        compile.status,
        String::from_utf8_lossy(&compile.stderr)
    );
    for (namespace, count) in counts {
        eprintln!("{namespace}: compiled {count} page readers");
    }
    Ok(())
}

fn core_rlib() -> Result<PathBuf> {
    // Ask Cargo for the exact artifact; a shared target directory can contain
    // several openxcvr_core libraries from other features or from clippy.
    let target = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .context("locate the Cargo target directory")?;
    let build = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("CARGO_TARGET_DIR", target)
        .args([
            "build",
            "-p",
            "openxcvr-core",
            "--lib",
            "--offline",
            "--message-format=json",
        ])
        .output()
        .context("locate the openxcvr-core library through Cargo")?;
    ensure!(
        build.status.success(),
        "openxcvr-core build failed ({}):\n{}",
        build.status,
        String::from_utf8_lossy(&build.stderr)
    );
    for line in String::from_utf8(build.stdout)?.lines() {
        let message: serde_json::Value = serde_json::from_str(line)?;
        if message["reason"] == "compiler-artifact" && message["target"]["name"] == "openxcvr_core"
        {
            if let Some(path) = message["filenames"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .map(Path::new)
                .find(|path| path.extension().is_some_and(|ext| ext == "rlib"))
            {
                // Cargo reports the un-hashed library in the profile directory.
                return Ok(path.to_owned());
            }
        }
    }
    bail!("Cargo did not report an openxcvr-core rlib")
}

fn emit_namespace(root: &Path, namespace: &str, output: &Path) -> Result<usize> {
    let source = root.join(namespace);
    let page_paths: Vec<_> = IndexLoader::collect_page_schemas(root, Some(namespace))?
        .into_iter()
        .filter(|path| path.starts_with(&source))
        .collect();
    let enum_paths = IndexLoader::collect_enum_schemas(root, Some(namespace))?;
    let machine_paths = IndexLoader::collect_state_machine_schemas(root, Some(namespace))?;
    ensure!(!page_paths.is_empty(), "no companion page schemas loaded");

    // IndexLoader resolves imports but its schema-kind filter can skip a
    // malformed header. Check the on-disk companion documents against the
    // collected paths so a broken or unindexed YAML file cannot go unnoticed.
    // Fragments are loaded transitively by the page and enum loaders.
    for entry in WalkDir::new(&source).sort_by_file_name() {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type().is_file()
            || !path
                .extension()
                .is_some_and(|ext| ext == "yaml" || ext == "yml")
            || entry.file_name() == "_index.yaml"
            || path.starts_with(source.join("fields"))
            || path.starts_with(source.join("entries"))
        {
            continue;
        }
        let indexed = match probe_schema_kind(path).as_deref() {
            Some("openxcvr.page.v1" | "openxcvr.page.v2") => &page_paths,
            Some("openxcvr.enum.v2") => &enum_paths,
            Some("openxcvr.state_machine.v1" | "openxcvr.state_machine.v2") => &machine_paths,
            _ => bail!(
                "{}: unreadable or unsupported schema header",
                path.display()
            ),
        };
        ensure!(
            indexed.iter().any(|p| p == path),
            "{}: schema missing from index",
            path.display()
        );
    }

    let enums = enum_paths
        .iter()
        .map(|path| load_enum_schema(path).with_context(|| format!("load {}", path.display())))
        .collect::<Result<Vec<_>>>()?;
    validate_enums(&enums).context("validate enum schemas")?;
    let pages = page_paths
        .iter()
        .map(|path| load_page_schema(path).with_context(|| format!("load {}", path.display())))
        .collect::<Result<Vec<_>>>()?;
    validate_pages(&pages).context("validate page schemas")?;
    validate_page_enum_refs(&pages, &enums).context("validate page enum references")?;
    for path in machine_paths {
        let machine = load_state_machine_schema(&path)?;
        // As in `generate`, emission also checks parity with the enum registry.
        // Only the page readers and their enum dependencies are compiled here.
        emit_state_machine_rust(&machine, &enums)
            .with_context(|| format!("validate state machine {}", path.display()))?;
    }

    let mut module = String::new();
    for schema in &enums {
        write_module(
            output,
            &mut module,
            &schema.id,
            &RustEmitter.emit_enum(schema),
        )?;
    }
    for schema in &pages {
        write_module(output, &mut module, &schema.id, &emit_rust_page(schema))?;
    }
    fs::write(output.join("mod.rs"), module)?;
    Ok(pages.len())
}

fn write_module(dir: &Path, parent: &mut String, id: &str, code: &str) -> Result<()> {
    let module = camel_to_snake(id);
    let ty = RustNaming.type_name(id);
    let path = dir.join(format!("{id}.rs"));
    ensure!(!path.exists(), "duplicate output file {}", path.display());
    fs::write(&path, code).with_context(|| format!("write {}", path.display()))?;
    // Requiring the emitted type also catches an empty output that would
    // otherwise compile. Siblings see the enums through `use super::*`.
    parent.push_str(&format!(
        "#[path = \"{id}.rs\"]\npub mod {module};\npub use {module}::{ty};\n"
    ));
    Ok(())
}
