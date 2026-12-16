use clap::{Parser, Subcommand};
use std::path::PathBuf;

use openxcvr_codegen::dispatch;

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
        #[arg(long)]
        spec: Option<String>,
        #[arg(long, default_value = "generated")]
        out: PathBuf,
        /// Output language: rust (default), python, go, php, c, typescript, java, csharp, openapi, or markdown
        #[arg(long, default_value = "rust")]
        lang: String,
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
            spec,
            out,
            lang,
            catalog_instances_out,
        } => dispatch::generate_with_options(
            &schemas,
            spec.as_deref(),
            &out,
            &lang,
            catalog_instances_out.as_deref(),
        ),
    }
}
