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
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Generate {
            schemas,
            spec,
            out,
            lang,
        } => dispatch::generate(&schemas, spec.as_deref(), &out, &lang),
    }
}
