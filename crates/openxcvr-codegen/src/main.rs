use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

use openxcvr_codegen::dispatch::{self, BatchSelection};

#[derive(Parser)]
#[command(name = "openxcvr", about = "openxcvr schema codegen tool")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Generate {
        #[arg(long, default_value = "schemas")]
        schemas: PathBuf,
        /// Generate the packaged families, all Markdown namespaces, and unified surfaces in the current directory.
        #[arg(long, conflicts_with_all = ["spec_set", "spec", "out", "lang", "catalog_instances_out"])]
        all: bool,
        /// Generate selected surfaces in the current directory (cmis,sff-8636,sff-8472,cmis-lt-1.0,unified).
        #[arg(long, conflicts_with_all = ["spec", "out", "lang", "catalog_instances_out"])]
        spec_set: Option<String>,
        #[arg(long)]
        spec: Option<String>,
        /// Single-target output directory (default: generated).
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
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::GenerateVolatility { schemas, out } => {
            dispatch::generate_volatility(&schemas, &out)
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
                dispatch::generate_batch(&schemas, BatchSelection::All)
            } else if let Some(spec_set) = spec_set.as_deref() {
                dispatch::generate_batch(&schemas, BatchSelection::SpecSet(spec_set))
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
