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
        #[arg(long, conflicts_with_all = ["spec_set", "spec", "out", "lang"])]
        all: bool,
        /// Generate selected surfaces in the current directory (cmis,sff-8636,sff-8472,cmis-lt-1.0,unified).
        #[arg(long, conflicts_with_all = ["spec", "out", "lang"])]
        spec_set: Option<String>,
        #[arg(long)]
        spec: Option<String>,
        /// Single-target output directory (default: generated).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Output language: rust (default), python, go, php, c, typescript, java, csharp, openapi, or markdown.
        #[arg(long)]
        lang: Option<String>,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Generate {
            schemas,
            all,
            spec_set,
            spec,
            out,
            lang,
        } => {
            if all {
                dispatch::generate_batch(&schemas, BatchSelection::All)
            } else if let Some(spec_set) = spec_set.as_deref() {
                dispatch::generate_batch(&schemas, BatchSelection::SpecSet(spec_set))
            } else {
                dispatch::generate(
                    &schemas,
                    spec.as_deref(),
                    out.as_deref().unwrap_or(Path::new("generated")),
                    lang.as_deref().unwrap_or("rust"),
                )
            }
        }
    }
}
