use std::path::PathBuf;

use clap::Parser;
use zeta_engine::{Manifest, compile};

/// Build an offline dictionary and print its JSON provenance report to stdout.
#[derive(Parser)]
enum Command {
    Build {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// Require pinned sources explicitly cleared for redistribution.
        #[arg(long)]
        release: bool,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Command::Build {
        manifest,
        out,
        release,
    } = Command::parse();
    let mut input = Manifest::load(&manifest)?;
    input.release |= release;
    let report = compile(&input, &out)?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
