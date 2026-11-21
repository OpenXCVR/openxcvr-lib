//! Print one capture's identity and the concepts that module supports.
//!
//! The only argument is a capture path or stem. Open is strict: an unknown
//! revision is an error. Identity is the public area JSON (absent members stay
//! absent). Supported names come from one `capabilities` call.
//!
//! ```sh
//! cargo run -p openxcvr --release --example inspect -- <capture-path-or-stem>
//! ```

use openxcvr::xcvr::{json, open_path, pure::Support, Area, OpenOptions};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: inspect <capture-path>");
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        eprintln!("usage: inspect <capture-path>");
        return ExitCode::from(2);
    }
    match inspect(&path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

fn inspect(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let (identity_json, supported) = {
        let mut module = open_path(path, OpenOptions::default())?;
        let identity = module.identity()?;
        let identity_json = json::area(Area::Identity, identity.standard, &identity.values())?;
        let supported: Vec<&str> = module
            .capabilities()?
            .iter()
            .filter(|item| item.support == Support::Supported)
            .map(|item| item.concept.name())
            .collect();
        (identity_json, supported)
    };
    let supported_json = serde_json::to_string(&supported)?;
    println!("{{\"identity\":{identity_json},\"supported\":{supported_json}}}");
    Ok(())
}
