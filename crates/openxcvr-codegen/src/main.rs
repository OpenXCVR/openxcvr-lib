use anyhow::{ensure, Context};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::Command;

use openxcvr_codegen::dispatch::{self, BatchSelection};
use openxcvr_codegen::validator::{
    dump_ir_json, parse_volatility_flags, validate_schema_vocabulary, StructuralOptions,
    CONFORMANCE_RECEIPT_FAMILIES,
};

#[derive(Parser)]
#[command(name = "openxcvr-codegen", about = "openxcvr schema codegen tool")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Validate schema vocabulary, references, and structure without generating output.
    Validate {
        #[arg(long, default_value = "schemas")]
        schemas: PathBuf,
        /// Promote structural warnings (not unit advisories) to errors.
        #[arg(long)]
        strict: bool,
        /// Report uncovered bytes and intra-byte holes.
        #[arg(long)]
        gaps: bool,
        /// Report numeric fields without units.
        #[arg(long)]
        units: bool,
        /// Opt in to D1 volatility checks. Repeated flags union their families.
        #[arg(long, require_equals = true, value_name = "FAMILY[,FAMILY...]")]
        volatility: Vec<String>,
    },
    /// Emit canonical resolved family/page/field IR as JSON.
    DumpIr {
        #[arg(long, default_value = "schemas")]
        schemas: PathBuf,
        /// Output format (json).
        #[arg(long, default_value = "json")]
        format: String,
        /// Restrict IR dump to a comma-separated list of families (defaults to all families).
        #[arg(long)]
        family: Option<String>,
    },
    Generate {
        #[arg(long, default_value = "schemas")]
        schemas: PathBuf,
        /// Generate the packaged families, all Markdown namespaces, and unified surfaces in the current directory.
        #[arg(long, conflicts_with_all = ["spec_set", "spec", "catalog_instances_out"])]
        all: bool,
        /// Generate selected surfaces in the current directory (cmis,sff-8636,sff-8472,cmis-lt-1.0,unified).
        #[arg(long, conflicts_with_all = ["spec", "catalog_instances_out"])]
        spec_set: Option<String>,
        #[arg(long)]
        spec: Option<String>,
        /// Single-target output directory (default: generated), or Markdown output override with --lang markdown.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Output language: rust (default), python, go, php, c, typescript, java, csharp, openapi, or markdown.
        #[arg(long)]
        lang: Option<String>,
        /// Optional output path for the Rust core catalog instance projection.
        #[arg(long)]
        catalog_instances_out: Option<PathBuf>,
    },
    /// Generate the internal C volatility tables for all three families.
    GenerateVolatility {
        #[arg(long, default_value = "schemas")]
        schemas: PathBuf,
        #[arg(long, default_value = "generated")]
        out: PathBuf,
    },
    /// Emit the authoritative generated file ownership manifest directly from schemas and emitters.
    Manifest {
        #[arg(long, default_value = "schemas")]
        schemas: PathBuf,
        /// Output format (json).
        #[arg(long, default_value = "json")]
        format: String,
        /// Restrict manifest to a single output language.
        #[arg(long)]
        lang: Option<String>,
        /// Restrict manifest to a comma-separated spec set instead of all surfaces.
        #[arg(long)]
        spec_set: Option<String>,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Validate {
            schemas,
            strict,
            gaps,
            units,
            volatility,
        } => validate(&schemas, strict, gaps, units, &volatility),
        Commands::DumpIr {
            schemas,
            format,
            family,
        } => {
            let rendered = dump_ir_json(&schemas, &format, family.as_deref())?;
            println!("{rendered}");
            Ok(())
        }
        Commands::GenerateVolatility { schemas, out } => {
            dispatch::generate_volatility(&schemas, &out)
        }
        Commands::Manifest {
            schemas,
            format,
            lang,
            spec_set,
        } => {
            let selection = match spec_set.as_deref() {
                Some(set) => BatchSelection::SpecSet(set),
                None => BatchSelection::All,
            };
            let rendered = dispatch::emit_manifest(&schemas, &format, selection, lang.as_deref())?;
            println!("{rendered}");
            Ok(())
        }
        Commands::Generate {
            schemas,
            all,
            spec_set,
            spec,
            out,
            lang,
            catalog_instances_out,
        } => {
            if all {
                dispatch::generate_batch_with_options(
                    &schemas,
                    BatchSelection::All,
                    lang.as_deref(),
                    out.as_deref(),
                )
            } else if let Some(spec_set) = spec_set.as_deref() {
                dispatch::generate_batch_with_options(
                    &schemas,
                    BatchSelection::SpecSet(spec_set),
                    lang.as_deref(),
                    out.as_deref(),
                )
            } else {
                dispatch::generate_with_options(
                    &schemas,
                    spec.as_deref(),
                    out.as_deref().unwrap_or_else(|| Path::new("generated")),
                    lang.as_deref().unwrap_or("rust"),
                    catalog_instances_out.as_deref(),
                )
            }
        }
    }
}

fn validate(
    root: &Path,
    strict: bool,
    gaps: bool,
    units: bool,
    volatility: &[String],
) -> anyhow::Result<()> {
    // Parse and validate --volatility flags upfront (fail closed on empty or
    // unknown family names before doing any other work).
    let volatility_families = parse_volatility_flags(volatility)?;

    let census = validate_schema_vocabulary(root)?;
    census.validate_ir(root)?;

    let report = census.validate_structural(
        root,
        StructuralOptions {
            strict,
            report_gaps: gaps,
            report_units: units,
        },
    );

    if units && !report.advisories.is_empty() {
        for message in &report.advisories {
            eprintln!("WARN {message}");
        }
        eprintln!("{} unit advisory(ies).", report.advisories.len());
    }

    if !report.warnings.is_empty() {
        for message in &report.warnings {
            eprintln!("WARN {message}");
        }
        eprintln!(
            "{} warning(s) (non-fatal; --strict to enforce).",
            report.warnings.len()
        );
    }

    if !report.failures.is_empty() {
        for message in &report.failures {
            println!("FAIL {message}");
        }
        eprintln!(
            "Schema validation failed: {} issue(s).",
            report.failures.len()
        );
        std::process::exit(1);
    }

    if volatility_families.is_empty() {
        println!(
            "Schema validation passed for {} file(s), {} enum(s).",
            report.files_checked, report.enum_count
        );
        return Ok(());
    }

    println!(
        "Structural schema checks passed for {} file(s), {} enum(s).",
        report.files_checked, report.enum_count
    );

    for family in &volatility_families {
        census.validate_volatility_for(root, family)?;
    }

    // Decoupled conformance receipt check: only run Python when --volatility
    // was explicitly requested AND a committed receipt file exists for that
    // family under <repo_root>/tests/volatility-conformance/<family>.json.
    let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if let Some(repo_root) = canonical_root.parent() {
        let receipts_dir = repo_root.join("tests/volatility-conformance");
        let families_with_receipts: Vec<&str> = volatility_families
            .iter()
            .map(String::as_str)
            .filter(|fam| {
                CONFORMANCE_RECEIPT_FAMILIES.contains(fam)
                    && receipts_dir.join(format!("{fam}.json")).is_file()
            })
            .collect();
        if !families_with_receipts.is_empty() {
            verify_volatility_receipts(root, repo_root, &receipts_dir, &families_with_receipts)?;
        }
    }

    println!("Schema validation passed, including the requested volatility checks.");
    Ok(())
}

fn verify_volatility_receipts(
    schemas_dir: &Path,
    repo_root: &Path,
    receipts_dir: &Path,
    families: &[&str],
) -> anyhow::Result<()> {
    let tool =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/check-volatility-conformance.py");
    let python = std::env::var_os("OPENXCVR_SCHEMA_PYTHON").unwrap_or_else(|| "python3".into());
    let mut command = Command::new(python);
    command
        .arg("-B")
        .arg(&tool)
        .arg("--check")
        .arg("--family")
        .arg(families.join(","))
        .arg("--schemas-dir")
        .arg(schemas_dir)
        .arg("--receipts-dir")
        .arg(receipts_dir)
        .arg("--repo-root")
        .arg(repo_root);
    if let Ok(exe) = std::env::current_exe() {
        command.env("OPENXCVR_CODEGEN_BIN", exe);
    }
    let status = command
        .status()
        .with_context(|| format!("cannot run volatility conformance check {}", tool.display()))?;
    ensure!(
        status.success(),
        "volatility conformance receipt check failed ({status})"
    );
    Ok(())
}
