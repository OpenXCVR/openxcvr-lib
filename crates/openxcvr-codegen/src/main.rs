use anyhow::{ensure, Context};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::Command;

use openxcvr_codegen::dispatch::{self, BatchSelection};
use openxcvr_codegen::ir::version::Rev;
use openxcvr_codegen::validator::validate_schema_vocabulary;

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
    let census = validate_schema_vocabulary(root)?;
    census.validate_ir(root)?;

    // The structural backend is checkout tooling, not the public compatibility
    // wrapper. The latter runs this binary, so calling it here would recurse.
    let backend =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/maintainer_tools/schema_checks");
    let revisions = Rev::CMIS_ALL
        .iter()
        .map(|rev| rev.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let python = std::env::var_os("OPENXCVR_SCHEMA_PYTHON").unwrap_or_else(|| "python3".into());
    let mut command = Command::new(python);
    command.arg("-B").arg(&backend).arg(root).arg(revisions);
    for (enabled, flag) in [(strict, "--strict"), (gaps, "--gaps"), (units, "--units")] {
        if enabled {
            command.arg(flag);
        }
    }
    command.args(
        volatility
            .iter()
            .map(|value| format!("--volatility={value}")),
    );
    let status = command
        .status()
        .with_context(|| format!("cannot run schema structural backend {}", backend.display()))?;
    ensure!(
        status.success(),
        "schema structural backend failed ({status})"
    );

    // The backend checks flag syntax, including empty and unknown families,
    // and validates source-level volatility rules before the typed pass.
    for family in volatility
        .iter()
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|family| !family.is_empty())
        .collect::<std::collections::BTreeSet<_>>()
    {
        census.validate_volatility_for(root, family)?;
    }
    if !volatility.is_empty() {
        println!("Schema validation passed, including the requested volatility checks.");
    }
    Ok(())
}
