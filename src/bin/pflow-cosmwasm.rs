//! `pflow-cosmwasm generate <schema> <out-dir> [--crate-name NAME] [--privileged a,b]`
//!
//! Writes the CosmWasm contract crate for a pflow-dsl (`.sexpr`) or
//! pflow-tokenmodel JSON schema, then runs rustfmt over its Rust files.

use std::path::PathBuf;
use std::process::{exit, Command};

fn usage() -> ! {
    eprintln!(
        "usage: pflow-cosmwasm generate <schema.sexpr|schema.json> <out-dir> [--crate-name NAME] [--privileged a,b,...] [--no-fmt]"
    );
    exit(2)
}

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("generate") {
        usage()
    }
    let schema_path = PathBuf::from(args.next().unwrap_or_else(|| usage()));
    let out = PathBuf::from(args.next().unwrap_or_else(|| usage()));
    let stem = schema_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("contract")
        .to_string();
    let mut opts = pflow_cosmwasm::Options::new(&format!("pflow-{stem}"));
    let mut fmt = true;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--crate-name" => opts.crate_name = args.next().unwrap_or_else(|| usage()),
            "--privileged" => {
                opts.privileged = args
                    .next()
                    .unwrap_or_else(|| usage())
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            }
            "--no-fmt" => fmt = false,
            _ => usage(),
        }
    }
    let run = || -> Result<(), pflow_cosmwasm::Error> {
        let schema = pflow_cosmwasm::load_schema(&schema_path)?;
        let files = pflow_cosmwasm::generate(&schema, &opts)?;
        pflow_cosmwasm::write_files(&out, &files)?;
        if fmt {
            let rs: Vec<PathBuf> = files
                .iter()
                .filter(|f| f.path.ends_with(".rs"))
                .map(|f| out.join(&f.path))
                .collect();
            let st = Command::new("rustfmt")
                .arg("--edition")
                .arg("2021")
                .args(&rs)
                .status()?;
            if !st.success() {
                return Err(pflow_cosmwasm::Error::Unsupported(
                    "rustfmt failed on the generated code".into(),
                ));
            }
        }
        eprintln!("wrote {} files to {}", files.len(), out.display());
        Ok(())
    };
    if let Err(e) = run() {
        eprintln!("pflow-cosmwasm: {e}");
        exit(1)
    }
}
