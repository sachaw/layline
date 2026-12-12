//! Writes the corpus into `OUT_DIR`: each generated module as its generator writes it, and each
//! of those and the declarations of `src/derived.rs` again under `plain/`, with every derive
//! written out.

use std::error::Error;
use std::path::PathBuf;
use std::{env, fs};

use layline_lint_corpus_plain::plain;

fn main() -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(env::var("OUT_DIR")?);
    fs::create_dir_all(out.join("plain"))?;
    let mut sources = layline_lint_corpus_models::sources()?;
    for (name, source) in &sources {
        fs::write(out.join(format!("{name}.rs")), source)?;
    }
    sources.push((String::from("derived"), fs::read_to_string("src/derived.rs")?));
    for (name, source) in &sources {
        fs::write(out.join(format!("plain/{name}.rs")), plain(source)?)?;
    }
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/derived.rs");
    Ok(())
}
