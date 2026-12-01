//! `pflow-cosmwasm generate <schema> <out-dir> [--crate-name NAME] [--no-fmt]`
//! `pflow-cosmwasm standards <out-root> [--no-fmt]`
//! `pflow-cosmwasm manifest <out.json> <results.json>`
//!
//! `generate` writes the CosmWasm contract crate for a pflow-dsl (`.sexpr`)
//! or pflow-tokenmodel JSON schema; `standards` writes one crate per
//! canonical standard (`pflow_tokenmodel::standards::all()`) into
//! `<out-root>/pflow-<name>/`. Both run rustfmt over the Rust files.
//! `manifest` writes the ontology's realizations manifest from the
//! standards and the per-vector results the conformance test recorded.

use std::path::{Path, PathBuf};
use std::process::{exit, Command};

use pflow_cosmwasm::{Error, File, Options};

fn usage() -> ! {
    eprintln!(
        "usage: pflow-cosmwasm generate <schema.sexpr|schema.json> <out-dir> [--crate-name NAME] [--no-fmt]\n       pflow-cosmwasm standards <out-root> [--no-fmt]\n       pflow-cosmwasm manifest <out.json> <results.json>"
    );
    exit(2)
}

fn write(out: &Path, files: &[File], fmt: bool) -> Result<(), Error> {
    let _ = std::fs::remove_dir_all(out);
    pflow_cosmwasm::write_files(out, files)?;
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
            return Err(Error::Unsupported(
                "rustfmt failed on the generated code".into(),
            ));
        }
    }
    Ok(())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| usage());
    let mut run = || -> Result<(), Error> {
        match cmd.as_str() {
            "generate" => {
                let schema_path = PathBuf::from(args.next().unwrap_or_else(|| usage()));
                let out = PathBuf::from(args.next().unwrap_or_else(|| usage()));
                let stem = schema_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("contract")
                    .to_string();
                let mut opts = Options::new(&format!("pflow-{stem}"));
                let mut fmt = true;
                while let Some(a) = args.next() {
                    match a.as_str() {
                        "--crate-name" => {
                            opts.crate_name = args.next().unwrap_or_else(|| usage())
                        }
                        "--no-fmt" => fmt = false,
                        _ => usage(),
                    }
                }
                let schema = pflow_cosmwasm::load_schema(&schema_path)?;
                let files = pflow_cosmwasm::generate(&schema, &opts)?;
                write(&out, &files, fmt)?;
                eprintln!("wrote {} files to {}", files.len(), out.display());
            }
            "standards" => {
                let root = PathBuf::from(args.next().unwrap_or_else(|| usage()));
                let fmt = match args.next().as_deref() {
                    None => true,
                    Some("--no-fmt") => false,
                    _ => usage(),
                };
                for s in pflow_tokenmodel::standards::all() {
                    let dir = pflow_cosmwasm::standard_dir(&s.id);
                    let files =
                        pflow_cosmwasm::generate(&s.schema, &Options::new(&dir))
                            .map_err(|e| Error::Schema(format!("{}: {e}", s.id)))?;
                    write(&root.join(&dir), &files, fmt)?;
                    eprintln!("{}: wrote {} files to {}", s.id, files.len(), root.join(&dir).display());
                }
            }
            "manifest" => {
                let out = PathBuf::from(args.next().unwrap_or_else(|| usage()));
                let results = PathBuf::from(args.next().unwrap_or_else(|| usage()));
                let r = std::fs::read_to_string(&results)?;
                let m = pflow_cosmwasm::manifest::realizations(&r)?;
                std::fs::write(&out, m)?;
                eprintln!("wrote {}", out.display());
            }
            _ => usage(),
        }
        Ok(())
    };
    if let Err(e) = run() {
        eprintln!("pflow-cosmwasm: {e}");
        exit(1)
    }
}
