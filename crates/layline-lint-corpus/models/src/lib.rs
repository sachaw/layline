//! The models the lint corpus generates source from: every shape of the model, and packages
//! shaped as RTP and as BLUE headers are.

mod blue;
mod conditional;
mod context;
mod framing;
mod kind;
mod nested;
mod passed;
mod rtp;
mod shapes;
mod tail;

use layline_codegen::Error;
use layline_codegen::emit::Package;

/// Each corpus module's name and its generated source.
///
/// # Errors
///
/// Whatever the generator refuses.
pub fn sources() -> Result<Vec<(String, String)>, Error> {
    let single = |name: &str, module| Package::new(vec![(String::from(name), module)]);
    let packages = [
        single("conditional", conditional::module()),
        single("context", context::module()),
        single("framing", framing::module()),
        single("kind", kind::module()),
        single("nested", nested::module()),
        single("passed", passed::module()),
        single("shapes", shapes::module()),
        single("tail", tail::module()),
        rtp::package(),
        blue::package(),
    ];
    let mut sources = Vec::new();
    for package in packages {
        let generated = package.generate()?;
        sources.extend(generated.into_iter().map(|(name, generated)| (name, generated.source)));
    }
    Ok(sources)
}
