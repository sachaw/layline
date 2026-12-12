//! Source `layline-codegen` generates and declarations the `layline` derives expand, compiled
//! under the lints of [`layline_codegen::emit::LINT_CONTRACT`]: the `[lints]` tables of this
//! crate's manifest are that contract, and nothing here silences one of them.
//!
//! Each module is compiled twice: as it is written, and under [`plain`] with every derive
//! written out as source, where no lint passes over a macro's expansion.
//!
//! [`layline_codegen::emit::LINT_CONTRACT`]: https://docs.rs/layline-codegen

pub mod derived;

macro_rules! corpus {
    ($dir:literal: $($name:ident),* $(,)?) => {$(
        pub mod $name {
            include!(concat!(env!("OUT_DIR"), $dir, stringify!($name), ".rs"));
        }
    )*};
}

macro_rules! generated {
    ($($name:ident),* $(,)?) => {
        corpus!("/": $($name),*);

        /// The corpus with every derive written out.
        pub mod plain {
            corpus!("/plain/": derived, $($name),*);
        }
    };
}

generated!(
    blue_header,
    blue_keywords,
    conditional,
    context,
    framing,
    kind,
    nested,
    passed,
    rtp_ext,
    rtp_packet,
    shapes,
    tail,
);
