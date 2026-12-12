//! Formatted Rust source generated from the [model](crate).
//!
//! [`Module::new`] uses [`Spelling::Bare`]: `Vec<Entry>`, `u32`, `Ok(..)`. Runtime paths stay
//! qualified. A module imports the `Box`, `String` and `Vec` its items hold from
//! `::layline::__private`, so it builds under `no_std` with `alloc`.
//!
//! The source silences no lint. [`LINT_CONTRACT`] names the lints it is clean under.

mod committed;
mod graph;
mod resolve;
mod verbatim;

use std::fmt::Write as _;

use proc_macro2::{Delimiter, Ident, Span, TokenStream, TokenTree};
use quote::quote;

pub use committed::{Change, Committed, Drift, Drifted};
pub use resolve::{Caps, Extern, INLINE_ARM_MAX};

use crate::walk::{emit_choice, emit_dispatch, emit_enum, emit_layout, emit_message};
use crate::{Derive, Error, Invalid, Item, Kind, Root, Spelling};
use resolve::{Names, World};

/// The lints generated source and derive expansions are clean under, as the `[lints]` tables of
/// a Cargo manifest. Generated source needs no `#[allow]` in a crate that sets them.
///
/// It leaves out the lints that measure the caller's definition rather than the generated code:
/// a function's length, a struct's `bool` fields, and the wording of documentation the model
/// supplies. It rests on no nursery lint that guesses at constness: a generated function is
/// `const` only where its body is for every shape.
pub const LINT_CONTRACT: &str = include_str!("../lints/contract.toml");

/// A module to generate.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Module {
    /// Module doc lines, without `//!`, written after the `// @generated` marker.
    ///
    /// ```no_run
    /// # use layline_codegen::emit::Module;
    /// const COMMAND: &str = "cargo codegen";
    /// Module::new(vec![]).with_doc(vec![
    ///     "The block catalogue.".into(),
    ///     String::new(),
    ///     format!("Regenerate with `{COMMAND}`. Edit `codegen/src/spec.rs`."),
    ///     String::new(),
    ///     "Source: reference manual, revision 4, 2025-10-09.".into(),
    /// ]);
    /// ```
    pub doc: Vec<String>,
    /// `use` lines, each written as `use <line>;`.
    pub uses: Vec<String>,
    /// Extra derives for every struct and enum, after `Debug, Clone, PartialEq`.
    ///
    /// Derives that name a `cfg` follow in one `#[cfg_attr(..)]` per predicate.
    pub derives: Vec<Derive>,
    /// The items, in output order.
    pub items: Vec<Item>,
    /// The runtime path and prelude spelling.
    pub root: Root,
}

impl Module {
    /// A module of `items`, with root `::layline` in [`Spelling::Bare`] and nothing else set.
    #[must_use]
    pub fn new(items: Vec<Item>) -> Self {
        Self {
            doc: Vec::new(),
            uses: Vec::new(),
            derives: Vec::new(),
            items,
            root: Root::new(syn::parse_quote!(::layline), Spelling::Bare),
        }
    }

    /// Sets [`root`](Self::root).
    #[must_use]
    pub fn with_root(self, root: Root) -> Self {
        Self { root, ..self }
    }

    /// Sets [`doc`](Self::doc).
    #[must_use]
    pub fn with_doc(self, doc: Vec<String>) -> Self {
        Self { doc, ..self }
    }

    /// Sets [`uses`](Self::uses).
    #[must_use]
    pub fn with_uses(self, uses: Vec<String>) -> Self {
        Self { uses, ..self }
    }

    /// Sets [`derives`](Self::derives).
    #[must_use]
    pub fn with_derives(self, derives: Vec<Derive>) -> Self {
        Self { derives, ..self }
    }
}

/// Modules generated together, so that each knows the types the others define.
///
/// Every type an item holds is an item of the package or one of its [`externs`](Self::externs).
/// From that the generator works out what the caller would otherwise declare or silence: which
/// types derive `Eq`, which values are boxed, and which names a module imports.
///
/// ```
/// use layline_codegen::emit::{Caps, Extern, Module, Package};
/// use layline_codegen::{Item, Kind, MessageDef, Segment};
///
/// let id = Kind::Var { ty: "wire::Id".into() };
/// let frame = MessageDef::new("Frame", vec![Segment::value("id", id)]);
/// let package = Package::new(vec![("frame".into(), Module::new(vec![Item::Message(frame)]))])
///     .with_externs(vec![Extern::new("wire::Id").with_caps(Caps::ALL)]);
/// let (name, generated) = &package.generate().unwrap()[0];
/// assert_eq!(name, "frame");
/// assert!(generated.source.contains("#[derive(Debug, Clone, PartialEq, Eq)]"));
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Package {
    /// The modules, each with the name the others reach it by: the `frame` of
    /// `super::frame::Frame`.
    pub modules: Vec<(String, Module)>,
    /// The types the modules hold and do not define.
    pub externs: Vec<Extern>,
}

impl Package {
    /// A package of `modules`, which hold no type they do not define.
    #[must_use]
    pub fn new(modules: Vec<(String, Module)>) -> Self {
        Self { modules, externs: Vec::new() }
    }

    /// Sets [`externs`](Self::externs).
    #[must_use]
    pub fn with_externs(self, externs: Vec<Extern>) -> Self {
        Self { externs, ..self }
    }

    /// Generates each module's source and audit artifact, in order, with the module's name.
    ///
    /// # Errors
    ///
    /// As [`generate`], and [`Error::Invalid`] for a type an item holds that is neither an item
    /// of the package nor one of its [`externs`](Self::externs).
    pub fn generate(&self) -> Result<Vec<(String, Generated)>, Error> {
        let generated = emit(&self.modules, &self.externs, true)?;
        Ok(self.modules.iter().map(|(name, _)| name.clone()).zip(generated).collect())
    }

    /// Whether `items` generate, taking any type they hold and do not define as one that
    /// implements nothing and has no known size. For a caller that tests one type apart from
    /// the package it belongs to.
    ///
    /// # Errors
    ///
    /// As [`generate`].
    pub fn probe(items: &[Item]) -> Result<(), Error> {
        emit(&[(String::new(), Module::new(items.to_vec()))], &[], false).map(|_| ())
    }
}

/// A generated module and its audit artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Generated {
    /// The formatted Rust source.
    pub source: String,
    /// The field tables, one record per line, in `layline_core::audit`'s format.
    ///
    /// Empty when the module has only enums and verbatim items.
    pub audit: String,
}

/// Generates a module's source and audit artifact: a [`Package`] of the one module.
///
/// ```
/// use layline_codegen::emit::{Module, generate};
/// use layline_codegen::{Container, Endian, Field, Item, Kind, LayoutDef, Scalar};
///
/// let head = LayoutDef::new(
///     "Head",
///     Container::Bytes { bytes: 2, endian: Endian::Be },
///     vec![Field::new("len", Kind::Scalar(Scalar::U(16)))],
/// );
/// let out = generate(&Module::new(vec![Item::Layout(head)])).unwrap();
/// assert!(out.source.contains("pub struct Head"));
/// assert!(out.audit.starts_with("L Head"));
/// ```
///
/// # Errors
///
/// [`Error::Invalid`] when an item fails validation, holds a type the module does not define,
/// or derives a trait a type it holds does not implement, or when a `use` line, derive or `cfg`
/// is not one this crate can write.
/// [`Error::Refused`] when valid items do not work together, such as an endless recursion.
/// [`Error::Internal`] when the generated source does not parse, or silences a lint.
pub fn generate(module: &Module) -> Result<Generated, Error> {
    let mut generated = emit(&[(String::new(), module.clone())], &[], true)?;
    generated.pop().ok_or_else(|| Error::Internal(String::from("a module generated nothing")))
}

fn emit(
    modules: &[(String, Module)],
    externs: &[Extern],
    strict: bool,
) -> Result<Vec<Generated>, Error> {
    let facts = World::new(modules, externs, strict).facts()?;
    let mut first = 0;
    modules
        .iter()
        .map(|(_, module)| {
            let mut module = module.clone();
            let (caps, boxed) = (&facts.caps[first..], &facts.boxed[first..]);
            let large = &facts.large[first..];
            let names = facts.names[first..].iter().take(module.items.len());
            let names = names.fold(Names::default(), |all, item| all.join(*item));
            first += module.items.len();
            for ((item, boxed), large) in module.items.iter_mut().zip(boxed).zip(large) {
                for (kind, indirect) in resolve::messages(item).into_iter().zip(boxed) {
                    if let Kind::Msg { boxed, .. } = kind {
                        *boxed = *indirect;
                    }
                }
                let Item::Choice(choice) = item else { continue };
                for (arm, field) in large {
                    match choice.arms.get_mut(*arm) {
                        Some(arm) => arm.boxed.push(field.clone()),
                        None => choice.other_boxed = true,
                    }
                }
            }
            let mut audit = String::new();
            let source = emit_source(&module, caps, names, &mut audit)?;
            Ok(Generated { source, audit })
        })
        .collect()
}

/// Refuse generated code that silences a lint. It gives a linter nothing to silence, by
/// construction, so an `allow` or `expect` attribute is a fault in this crate.
fn guard(tokens: &TokenStream) -> Result<(), Error> {
    let mut hash = false;
    for tree in tokens.clone() {
        match &tree {
            TokenTree::Punct(p) if p.as_char() == '#' => hash = true,
            TokenTree::Punct(p) if hash && p.as_char() == '!' => {}
            TokenTree::Group(g) => {
                let silences = |lint| crate::walk::mentions(&g.stream(), lint);
                if hash
                    && g.delimiter() == Delimiter::Bracket
                    && (silences("allow") || silences("expect"))
                {
                    return Err(Error::Internal(format!("generated code silences a lint: #{g}")));
                }
                guard(&g.stream())?;
                hash = false;
            }
            _ => hash = false,
        }
    }
    Ok(())
}

fn emit_source(
    module: &Module,
    caps: &[Caps],
    names: Names,
    audit: &mut String,
) -> Result<String, Error> {
    let root = &module.root;

    // `use` lines bypass the pretty-printer, so parse them here.
    for u in &module.uses {
        syn::parse_str::<syn::ItemUse>(&format!("use {u};")).map_err(|_| {
            Error::Invalid(
                String::from("uses"),
                Invalid::Other(format!(
                    "`{u}` is not a valid `use` path. \
                     Write one path per entry, such as `crate::wire::Head`"
                )),
            )
        })?;
    }

    graph::recursion(module)?;

    let derives = &module.derives;
    let mut tokens = TokenStream::new();
    for (item, caps) in module.items.iter().zip(caps) {
        let derived = |own: &[Derive], name: &str| {
            let all: Vec<&Derive> = derives.iter().chain(own).collect();
            resolve::derivable(name, &all, *caps).map(|()| caps.eq)
        };
        let code = match item {
            Item::Enum(e) => emit_enum(e, derives, derived(&e.derives, &e.name)?, root)?,
            Item::Layout(l) => {
                let code = emit_layout(l, derives, derived(&l.derives, &l.name)?, root)?;
                audit.push_str(&crate::audit::layout(l));
                code
            }
            Item::Dispatch(d) => emit_dispatch(d, derives, derived(&d.derives, &d.name)?, root)?,
            Item::Choice(c) => {
                let (code, arms) = emit_choice(c, derives, derived(&c.derives, &c.name)?, root)?;
                audit.push_str(&crate::audit::choice(&c.name, &c.needs, &arms));
                code
            }
            Item::Message(m) => {
                graph::terminal_switches(module, m)?;
                let (code, rows) = emit_message(m, derives, derived(&m.derives, &m.name)?, root)?;
                audit.push_str(&crate::audit::message(&m.name, &m.needs, &rows));
                code
            }
            Item::Verbatim(verbatim) => {
                verbatim::refuse_codec(verbatim)?;
                tokens.extend(verbatim.clone());
                continue;
            }
        };
        guard(&code)?;
        tokens.extend(code);
    }

    // The bare spelling names the allocating types the items hold, so the module imports those.
    let named: Vec<Ident> = [(names.boxed, "Box"), (names.string, "String"), (names.vec, "Vec")]
        .into_iter()
        .filter(|(held, _)| *held && root.spelling() == Spelling::Bare)
        .map(|(_, name)| Ident::new(name, Span::call_site()))
        .collect();
    let imports = (!named.is_empty()).then(|| quote! { use #root::__private::{#(#named),*}; });

    let body = crate::source::render(quote! { #imports #tokens })?;

    let mut out = String::new();
    let _ = writeln!(out, "// @generated by layline-codegen — do not edit.");
    for line in &module.doc {
        let _ = writeln!(out, "//! {line}");
    }
    let _ = writeln!(out);
    for u in &module.uses {
        let _ = writeln!(out, "use {u};");
    }
    if !module.uses.is_empty() {
        let _ = writeln!(out);
    }
    out.push_str(&body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::message_parts;
    use crate::{
        Arm, ChoiceDef, Collection, Container, Count, CoverTo, Coverage, Discriminant, Endian,
        Expr, Field, Kind, LayoutDef, MessageDef, Presence, Scalar, Segment,
    };

    fn emit_module(module: &Module) -> Result<String, Error> {
        generate(module).map(|g| g.source)
    }

    #[test]
    fn generated_code_that_silences_a_lint_is_refused() {
        for silenced in [
            quote!(
                #[allow(dead_code)]
                struct S;
            ),
            quote!(#![expect(unused)]),
            quote!(
                mod m {
                    #[cfg_attr(test, allow(unused))]
                    fn f() {}
                }
            ),
        ] {
            assert!(matches!(guard(&silenced), Err(Error::Internal(_))), "{silenced}");
        }
        let clean = quote! {
            #[derive(Debug)]
            struct S;
            fn f(x: Option<u8>) -> u8 { x.expect("a byte") }
        };
        assert!(guard(&clean).is_ok());
    }

    #[test]
    fn a_verbatim_item_is_the_callers_to_silence() {
        let item = Item::Verbatim(quote!(
            #[allow(dead_code)]
            fn spare() {}
        ));
        let out = emit_module(&Module::new(vec![item])).expect("verbatim items are not guarded");
        assert!(out.contains("#[allow(dead_code)]"), "{out}");
    }

    #[test]
    fn a_type_the_package_does_not_know_is_refused_and_a_declared_one_is_not() {
        let held = |ty: &str| {
            let id = Kind::Var { ty: ty.into() };
            Item::Message(MessageDef::new("Frame", vec![Segment::value("id", id)]))
        };
        let module = Module::new(vec![held("wire::Id")]);
        let Err(Error::Invalid(name, why)) = generate(&module) else {
            panic!("`wire::Id` is undeclared");
        };
        assert_eq!(name, "Frame");
        assert!(why.to_string().contains("Extern::new(\"wire::Id\")"), "{why}");

        let declared = |caps| {
            Package::new(vec![(String::new(), module.clone())])
                .with_externs(vec![Extern::new("wire::Id").with_caps(caps)])
                .generate()
                .expect("declared")
                .remove(0)
                .1
                .source
        };
        assert!(declared(Caps::ALL).contains("#[derive(Debug, Clone, PartialEq, Eq)]"));
        assert!(declared(Caps::NONE).contains("#[derive(Debug, Clone, PartialEq)]"));
        assert!(Package::probe(&module.items).is_ok(), "a probe takes the type as opaque");

        let runtime = generate(&Module::new(vec![held("::layline::num::Uleb128")]));
        assert!(runtime.expect("a runtime type").source.contains("PartialEq, Eq)]"));
    }

    #[test]
    fn a_large_arm_is_boxed_and_a_small_one_is_not() {
        let block = |name: &str, bytes: usize| {
            let fields = vec![Field::new("raw", Kind::bytes(bytes))];
            Item::Message(MessageDef::new(name, vec![Segment::Block(fields)]))
        };
        let arm = |value, ty: &str| {
            let held = Kind::Msg { ty: ty.into(), boxed: false, with: Vec::new() };
            Arm::new(value, ty, vec![Segment::value("value", held)])
        };
        // A layout packs its fields, so one of 32 single bytes is no larger than 32.
        let layout = |name: &str, bytes: usize| {
            let fields = (0..bytes).map(|at| Field::new(&format!("f{at}"), Kind::bytes(1)));
            let container = Container::Bytes { bytes, endian: Endian::Le };
            Item::Layout(LayoutDef::new(name, container, fields.collect()))
        };
        let nested = |value, ty: &str, bytes| {
            let held = Kind::Nested { ty: ty.into(), bytes };
            Arm::new(value, ty, vec![Segment::block(vec![Field::new("value", held)])])
        };
        let arms = ChoiceDef::new(
            "Body",
            vec![arm(1, "Small"), arm(2, "Large"), nested(3, "Narrow", 32), nested(4, "Wide", 33)],
        );
        let module = Module::new(vec![
            Item::Choice(arms),
            block("Small", 32),
            block("Large", 33),
            layout("Narrow", 32),
            layout("Wide", 33),
        ]);
        let out = emit_module(&module).expect("it emits");
        assert!(out.contains("Small(Small)") && out.contains("Large(Box<Large>)"), "{out}");
        assert!(out.contains("Narrow(Narrow)") && out.contains("Wide(Box<Wide>)"), "{out}");
        assert!(out.contains("use ::layline::__private::Box;"), "only what is named:\n{out}");
    }

    #[test]
    fn a_switch_may_discriminate_on_body_length() {
        let module = Module {
            items: vec![
                Item::Choice(ChoiceDef {
                    depth: None,
                    needs: Vec::new(),
                    endian_from: None,
                    name: "VelocityForm".into(),
                    endian: Endian::Le,
                    arms: vec![
                        Arm::new(
                            16,
                            "F32",
                            vec![Segment::Block(vec![
                                Field::new("velocity", Kind::array(Scalar::F32, 3)),
                                Field::new("sigma", Kind::Scalar(Scalar::F32)),
                            ])],
                        ),
                        Arm::new(
                            24,
                            "F64",
                            vec![Segment::Block(vec![Field::new(
                                "velocity",
                                Kind::array(Scalar::F64, 3),
                            )])],
                        ),
                    ],
                    other: None,
                    other_bytes: None,
                    other_boxed: false,
                    doc: None,
                    derives: Vec::new(),
                }),
                Item::Message(MessageDef {
                    depth: None,
                    tail: Vec::new(),
                    name: "VelocityReport".into(),
                    endian: Endian::Le,
                    endian_from: None,
                    bits: None,
                    needs: Vec::new(),
                    segments: vec![Segment::Switch {
                        position: None,
                        name: "form".into(),
                        on: Discriminant::BodyLength,
                        choice: "VelocityForm".into(),
                        window: None,
                        doc: None,
                        with: Vec::new(),
                        at: None,
                        from: crate::Origin::Message,
                    }],
                    doc: None,
                    derives: Vec::new(),
                    lifetime: None,
                }),
            ],
            ..Module::new(Vec::new())
        };
        let out = emit_module(&module).expect("specification emits");
        assert!(
            out.contains("::layline::__private::value::Wide::wide(__r.remaining())"),
            "the discriminant is the body the switch can see:\n{out}"
        );
        let dense: String = out.split_whitespace().collect();
        assert!(dense.contains(".choice::<VelocityForm,>("), "{out}");
        assert!(out.contains("fn decode_from("), "{out}");
        assert!(out.contains(r#"__r.malformed("VelocityForm")"#), "{out}");
    }

    #[test]
    fn a_checksum_may_live_inside_one_arm_of_a_choice() {
        let module = Module {
            items: vec![Item::Choice(ChoiceDef {
                depth: None,
                needs: Vec::new(),
                endian_from: None,
                name: "Body".into(),
                endian: Endian::Le,
                arms: vec![
                    Arm::new(
                        0,
                        "Bare",
                        vec![Segment::Block(vec![Field::new("seq", Kind::Scalar(Scalar::U(16)))])],
                    ),
                    Arm::new(
                        1,
                        "Checked",
                        vec![
                            Segment::Block(vec![Field::new("seq", Kind::Scalar(Scalar::U(16)))]),
                            Segment::Checksum {
                                position: None,
                                name: "crc".into(),
                                repr: Scalar::U(16),
                                algorithm: "::wire::Crc16Ccitt".into(),
                                over: Coverage::whole(),
                                doc: None,
                            },
                        ],
                    ),
                    Arm::new(
                        2,
                        "Excised",
                        vec![
                            Segment::Checksum {
                                position: None,
                                name: "sum".into(),
                                repr: Scalar::U(16),
                                algorithm: "::wire::Sum16NegLe".into(),
                                over: Coverage::whole().to(CoverTo::After("tail".into())),
                                doc: None,
                            },
                            Segment::Repeat {
                                position: None,
                                collection: Collection::Vec,
                                when: None,
                                name: "tail".into(),
                                doc: None,
                                element: Kind::Scalar(Scalar::U(8)),
                                count: Count::Fill { cap: None },
                                at: None,
                                from: crate::Origin::Message,
                            },
                        ],
                    ),
                ],
                other: None,
                other_bytes: None,
                other_boxed: false,
                doc: None,
                derives: Vec::new(),
            })],
            ..Module::new(Vec::new())
        };
        let out = emit_module(&module).expect("specification emits");
        assert!(out.contains("__BodyCk0"), "the arm gets its own one-field layout:\n{out}");
        assert!(
            out.contains("out.since(__base)") && out.contains(r#"__r.span(0, __ck_to_crc, "crc")"#),
            "the arm's range starts at the arm's own first byte:\n{out}"
        );
        assert!(out.contains("ParseError::Checksum"), "{out}");

        assert!(
            out.contains("Checksum>::init()") && out.contains("Checksum>::finish("),
            "an excludes_self range is the fold:\n{out}"
        );
        assert!(
            out.contains("<__BodyCk1 as ::layline::__private::Block>::encode_in::<__O>((0,))"),
            "the reserved bytes:\n{out}"
        );
        assert!(
            out.contains("::layline::Mark::<2>::at(__out_sum)"),
            "…stamped once the range has landed:\n{out}"
        );
        assert!(
            out.contains("const COVERED: &'static [::layline::table::ArmCover<'static>]"),
            "the checksum column, per arm:\n{out}"
        );
        let covered: Vec<&str> =
            out.split("ArmCover::new(").skip(1).filter_map(|s| s.split('"').nth(1)).collect();
        assert_eq!(covered, ["Checked", "Excised"], "an arm with no checksum has no row:\n{out}");
        assert!(out.contains("            true,\n"), "the hole is its own bytes:\n{out}");
    }

    #[test]
    fn a_checksum_refuses_a_range_it_cannot_resolve() {
        let msg = |over: Coverage| MessageDef {
            depth: None,
            tail: Vec::new(),
            name: "Packet".into(),
            endian: Endian::Le,
            endian_from: None,
            bits: None,
            needs: Vec::new(),
            segments: vec![
                Segment::Block(vec![Field::new("magic", Kind::Scalar(Scalar::U(16)))]),
                Segment::Checksum {
                    position: None,
                    name: "crc".into(),
                    repr: Scalar::U(16),
                    algorithm: "::wire::Crc16Ccitt".into(),
                    over,
                    doc: None,
                },
            ],
            doc: None,
            derives: Vec::new(),
            lifetime: None,
        };
        assert!(matches!(
            message_parts(&msg(Coverage::from_field("nope")), &[], &Root::default()),
            Err(Error::Invalid(..)),
        ));
        assert!(message_parts(&msg(Coverage::from_field("magic")), &[], &Root::default()).is_ok());
        assert!(message_parts(&msg(Coverage::whole()), &[], &Root::default()).is_ok());
    }

    #[test]
    fn a_checksum_field_may_not_also_be_a_count() {
        let out = message_parts(
            &MessageDef {
                depth: None,
                tail: Vec::new(),
                name: "Packet".into(),
                endian: Endian::Le,
                endian_from: None,
                bits: None,
                needs: Vec::new(),
                segments: vec![
                    Segment::Checksum {
                        position: None,
                        name: "crc".into(),
                        repr: Scalar::U(16),
                        algorithm: "::wire::Crc16Ccitt".into(),
                        over: Coverage::whole(),
                        doc: None,
                    },
                    Segment::Repeat {
                        position: None,
                        collection: Collection::Vec,
                        when: None,
                        name: "items".into(),
                        element: Kind::Scalar(Scalar::U(8)),
                        count: Count::Field { by: Expr::name("crc"), cap: None },
                        at: None,
                        doc: None,
                        from: crate::Origin::Message,
                    },
                ],
                doc: None,
                derives: Vec::new(),
                lifetime: None,
            },
            &[],
            &Root::default(),
        );
        let Err(err) = out else {
            panic!("a doubly-derived field must be refused");
        };
        let why = err.to_string();
        assert!(why.contains("crc"), "{why}");
    }

    #[test]
    fn a_bool_presence_flag_is_written_from_its_first_field_and_checked_for_the_rest() {
        let opt = |name: &str, kind| Segment::Opt {
            when: Presence::When(Expr::name("head.on")),
            field: Field::new(name, kind),
        };
        let msg = |extra: Segment| MessageDef {
            depth: None,
            tail: Vec::new(),
            name: "Packet".into(),
            endian: Endian::Le,
            endian_from: None,
            bits: None,
            needs: Vec::new(),
            segments: vec![
                Segment::Block(vec![Field::new(
                    "head",
                    Kind::Nested { ty: "Head".into(), bytes: 1 },
                )]),
                opt("a", Kind::Scalar(Scalar::U(8))),
                extra,
            ],
            doc: None,
            derives: Vec::new(),
            lifetime: None,
        };

        let out = message_parts(&msg(opt("b", Kind::Scalar(Scalar::U(8)))), &[], &Root::default());
        assert!(out.is_ok(), "`a` writes the flag and `b` is checked against it");

        let out = message_parts(
            &msg(Segment::Repeat {
                position: None,
                collection: Collection::Vec,
                when: None,
                name: "items".into(),
                element: Kind::Scalar(Scalar::U(8)),
                count: Count::Field { by: Expr::name("head.on"), cap: None },
                at: None,
                doc: None,
                from: crate::Origin::Message,
            }),
            &[],
            &Root::default(),
        );
        assert!(matches!(out, Err(Error::Refused(_))), "a count over a presence flag");
    }

    #[test]
    fn a_field_may_not_follow_an_open_ended_switch() {
        let module = Module {
            items: vec![
                Item::Choice(ChoiceDef {
                    depth: None,
                    needs: Vec::new(),
                    endian_from: None,
                    name: "Body".into(),
                    endian: Endian::Le,
                    arms: vec![Arm::new(
                        0,
                        "Ping",
                        vec![Segment::Block(vec![Field::new("seq", Kind::Scalar(Scalar::U(16)))])],
                    )],
                    other: Some("Unknown".into()),
                    other_bytes: None,
                    other_boxed: false,
                    doc: None,
                    derives: Vec::new(),
                }),
                Item::Message(MessageDef {
                    depth: None,
                    tail: Vec::new(),
                    name: "Packet".into(),
                    endian: Endian::Le,
                    endian_from: None,
                    bits: None,
                    needs: Vec::new(),
                    segments: vec![
                        Segment::Block(vec![Field::new("kind", Kind::Scalar(Scalar::U(8)))]),
                        Segment::Switch {
                            position: None,
                            name: "body".into(),
                            on: Discriminant::Field(Expr::name("kind")),
                            choice: "Body".into(),
                            window: None,
                            doc: None,
                            with: Vec::new(),
                            at: None,
                            from: crate::Origin::Message,
                        },
                        Segment::Block(vec![Field::new("trailer", Kind::Scalar(Scalar::U(8)))]),
                    ],
                    doc: None,
                    derives: Vec::new(),
                    lifetime: None,
                }),
            ],
            ..Module::new(Vec::new())
        };
        assert!(matches!(emit_module(&module), Err(Error::Invalid(_, Invalid::AfterOpenEnd(_)))));
    }
}
