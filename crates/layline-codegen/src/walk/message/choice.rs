//! A catalogue: its arms, dispatch, and one segment table per arm.

use proc_macro2::TokenStream;
use quote::quote;

use super::Check;
use super::body::{Bind, Item, Own, Reads, Walked, walk_segments};
use super::cursor::too_deep;
use super::recursion::{names_self, open_end};
use super::refuse::End;
use super::table::covers_table;
use crate::Derive;
use crate::root::Prelude;
#[cfg(feature = "emit")]
use crate::walk::derive_attr;
use crate::walk::tokens::{ident, int};
use crate::walk::{doc_attr, references, row};
use crate::{ChoiceDef, Error, Root};

/// A generated [`ChoiceDef`], in separate pieces. The `emit` backend writes the enum declaration.
pub struct ChoiceParts {
    /// Variant declarations in arm order, open variant last.
    pub variants: TokenStream,
    /// Assertions about types known only by name.
    pub checks: Vec<Check>,
    /// Hidden per-arm layouts, and the constants the arms assert.
    pub blocks: TokenStream,
    /// `impl Choice for Name { const ARMS; fn decode_from; fn encode_into }`.
    pub codec: TokenStream,
}

/// The enum, its `impl Choice`, and each arm's rows.
///
/// # Errors
///
/// Whatever [`lower_choice`] refuses.
#[cfg(feature = "emit")]
pub(crate) fn emit_choice(
    c: &ChoiceDef,
    derives: &[Derive],
    eq: bool,
    root: &Root,
) -> Result<(TokenStream, Vec<row::ArmDef>), Error> {
    let name = ident(&c.name);
    let der = derive_attr(derives, &c.derives, eq)?;
    let doc = doc_attr(&c.doc);
    let (ChoiceParts { variants, checks, blocks, codec }, arms) = lower_choice(c, derives, root)?;
    let checks = checks.into_iter().map(|c| c.tokens);
    Ok((
        quote! {
            #doc
            #der
            pub enum #name {
                #variants
            }

            #(#checks)*

            #blocks

            #codec
        },
        arms,
    ))
}

/// Generate a catalogue's parts.
///
/// # Errors
///
/// [`Error::Invalid`] when [`validate`](crate::validate()) refuses it. [`Error::Refused`] for a
/// shape that cannot be generated.
pub fn choice_parts(c: &ChoiceDef, derives: &[Derive], root: &Root) -> Result<ChoiceParts, Error> {
    lower_choice(c, derives, root).map(|(parts, _)| parts)
}

/// [`choice_parts`] plus each arm's rows.
fn lower_choice(
    c: &ChoiceDef,
    derives: &[Derive],
    root: &Root,
) -> Result<(ChoiceParts, Vec<row::ArmDef>), Error> {
    let Prelude { ok, err, some, none, option, vec, boxed, u8, i64, .. } = root.prelude();
    crate::validate::validate_choice(c).map_err(|why| Error::Invalid(c.name.clone(), why))?;
    let name = ident(&c.name);
    let skip = crate::walk::tokens::serde_skip(derives, &c.derives);
    let mut item = Item::new(&c.name, c.endian, root, &c.needs, skip);

    let mut variants = TokenStream::new();
    let mut decode_arms = TokenStream::new();
    let mut encode_arms: Vec<(Vec<TokenStream>, String, TokenStream)> = Vec::new();
    let mut which_arms = TokenStream::new();
    let mut end = End::default();
    let mut arm_tables: Vec<TokenStream> = Vec::new();
    let mut arm_rows: Vec<row::ArmDef> = Vec::new();

    if c.other.is_none()
        && !c.arms.is_empty()
        && c.arms.iter().all(|arm| {
            references(&arm.body)
                .into_iter()
                .any(|r| !r.avoidable && names_self(r.to.name(), &c.name))
        })
    {
        return Err(Error::Refused(format!(
            "`{}`: every arm always contains a `{}`, so the wire never ends. \
             Let one arm avoid it, or add an `#[other]` arm",
            c.name, c.name,
        )));
    }

    for arm in &c.arms {
        let variant = ident(&arm.name);
        let reads = Reads::default();
        let Walked { base, binds, parse, bytes, table, rows, .. } =
            walk_segments(&mut item, &arm.body, arm.body.len(), Own::Arm(&reads))?;

        // The box holds the value itself, inside an `Option` of it. Encode reads the field
        // through a reference to what the box holds.
        let mut unbox = TokenStream::new();
        let binds: Vec<(Bind, TokenStream)> = binds
            .into_iter()
            .map(|bind| {
                let Bind { name, ty, value, within } = bind;
                if !arm.boxed.iter().any(|field| ident(field) == name) {
                    return (Bind { name: name.clone(), ty, value, within }, quote!(#name));
                }
                let held = quote::format_ident!("__box_{}", name);
                let (ty, value, read) = match &within {
                    Some(inner) => (
                        quote!(#option<#boxed<#inner>>),
                        quote!(#value.map(#boxed::new)),
                        quote! { let #name: #option<&#inner> = #held.as_deref(); },
                    ),
                    None => (
                        quote!(#boxed<#ty>),
                        quote!(#boxed::new(#value)),
                        quote! { let #name: &#ty = #held; },
                    ),
                };
                if reads.has(&name) {
                    unbox.extend(read);
                }
                (Bind { name, ty, value, within }, quote!(#held))
            })
            .collect();
        let body = quote! { #unbox #base #bytes };
        let read: Vec<&(Bind, TokenStream)> =
            binds.iter().filter(|(b, _)| reads.has(&b.name)).collect();
        let (decl, ctor, pattern) = match binds.as_slice() {
            [] => (quote!(,), quote!(), quote!()),
            [(Bind { ty, value, .. }, held)] => {
                let pattern = if read.is_empty() { quote!((_)) } else { quote!((#held)) };
                (quote!((#ty),), quote!((#value)), pattern)
            }
            many => {
                let decls = many.iter().map(|(Bind { name, ty, .. }, _)| quote!(#name: #ty,));
                let inits = many.iter().map(|(Bind { name, value, .. }, _)| {
                    if *name == value.to_string() { quote!(#name,) } else { quote!(#name: #value,) }
                });
                let ids = read.iter().map(|(Bind { name, .. }, held)| {
                    if *name == held.to_string() { quote!(#name,) } else { quote!(#name: #held,) }
                });
                let rest = (read.len() < many.len()).then(|| quote!(..));
                (quote!({ #(#decls)* },), quote!({ #(#inits)* }), quote!({ #(#ids)* #rest }))
            }
        };
        let doc = doc_attr(&arm.doc);
        variants.extend(quote! { #doc #variant #decl });

        let value = int(arm.value as i64);
        let name = arm.name.as_str();
        arm_rows.push(row::ArmDef {
            name: String::from(name),
            value: Some(arm.value as i64),
            segments: rows,
        });
        arm_tables.push(quote! {
            #root::table::ArmDef::new(#name, #some(#value), &[#table]),
        });
        decode_arms.extend(quote! {
            #value => {
                #parse
                #ok(Self::#variant #ctor)
            }
        });
        // Arms that read the same names at the same types and write the same bytes are one arm.
        let reads: String = read.iter().map(|(b, _)| format!("{}: {};", b.name, b.ty)).collect();
        let pattern = quote!(Self::#variant #pattern);
        let written = body.to_string();
        match encode_arms.iter_mut().find(|arm| arm.1 == reads && arm.2.to_string() == written) {
            Some((patterns, ..)) => patterns.push(pattern),
            None => encode_arms.push((vec![pattern], reads, body)),
        }
        which_arms.extend(quote! {
            Self::#variant { .. } => #some(#value),
        });

        let arm_end = open_end(&arm.body, &c.name, root);
        end.open |= arm_end.open;
        end.through.extend(arm_end.through);
    }

    let what = c.name.as_str();
    let (decode_tail, which_tail) = if let Some(other_name) = c.other.as_deref() {
        let other = ident(other_name);
        let (payload, row_span, span_def, decode) = match c.other_bytes {
            Some(n) => {
                let len = int(n);
                let bits = int(n as u64 * 8);
                let (payload, read) = (quote!([#u8; #len]), quote!(__r.array()?));
                let (payload, read) = if c.other_boxed {
                    (quote!(#boxed<#payload>), quote!(#boxed::new(#read)))
                } else {
                    (payload, read)
                };
                (
                    payload,
                    row::Span::Fixed(n as u64 * 8),
                    quote!(#root::table::Span::Fixed(#bits)),
                    quote! { _ => #ok(Self::#other(#read)), },
                )
            }
            None => {
                end.open = true;
                (
                    quote!(#vec<#u8>),
                    row::Span::Fill { cap: None },
                    quote!(#root::table::Span::Fill { cap: ::core::option::Option::None }),
                    quote! { _ => #ok(Self::#other(__r.take(__r.remaining())?.to_vec())), },
                )
            }
        };
        variants.extend(quote! {
            /// The bytes of an undefined discriminant, kept verbatim so they re-encode unchanged.
            #other(#payload),
        });
        arm_rows.push(row::ArmDef {
            name: String::from(other_name),
            value: None,
            segments: vec![row::SegmentDef {
                name: String::from(other_name),
                start: row::Start::At(0),
                span: row_span,
                when: None,
                decoded_by: None,
                table: None,
                covers: None,
            }],
        });
        arm_tables.push(quote! {
            #root::table::ArmDef::new(#other_name, #none, &[
                    #root::table::SegmentDef::new(#other_name, #root::table::Start::At(0), #span_def, None, #none, &[]),
                ]),
        });
        encode_arms.push((
            vec![quote!(Self::#other(__raw))],
            String::new(),
            if c.other_boxed {
                quote! { out.push(__raw.as_slice())?; }
            } else {
                quote! { out.push(__raw)?; }
            },
        ));
        (decode, quote! { Self::#other(_) => #none, })
    } else {
        (quote! { _ => #err(__r.malformed(#what)), }, quote!())
    };

    let per_arm: Vec<TokenStream> = arm_rows
        .iter()
        .filter_map(|arm| {
            let covers = covers_table(&arm.segments, root)?;
            let name = &arm.name;
            Some(quote! {
                #root::table::ArmCover::new(#name, &[#covers]),
            })
        })
        .collect();
    let covered = (!per_arm.is_empty()).then(|| {
        quote! {
            /// The bytes each arm's `#[checksum]` fields cover.
            const COVERED: &'static [#root::table::ArmCover<'static>] = &[#(#per_arm)*];
        }
    });

    let (owner, str_ty) = (c.name.as_str(), root.prelude().primitive("str"));
    let too_deep = too_deep(&quote!(#root::Choice), root);
    let max_depth = super::max_depth(c.depth, root);
    let fixed = |body: &TokenStream| match &c.endian_from {
        Some(_) => quote!(),
        None => super::fixed_order(c.endian, body, root),
    };
    let (ctx_decl, ctx_ty, params) = if c.needs.is_empty() {
        (quote!(), quote!(()), quote!())
    } else {
        let ctx_name = quote::format_ident!("{}Ctx", c.name);
        let rows = c.needs.iter().map(|p| {
            let (name, ty) = (p.name.as_str(), p.repr.primitive());
            quote! { #root::table::ParamDef::new(#name, #ty), }
        });
        (
            super::context_struct(&c.name, &c.needs),
            quote!(#ctx_name),
            quote! {
                /// The parameters the holder supplies, in declaration order.
                const PARAMS: &'static [#root::table::ParamDef<'static>] = &[#(#rows)*];
            },
        )
    };
    let encode_arms: TokenStream = encode_arms
        .iter()
        .map(|(patterns, _, body)| quote! { #(#patterns)|* => { #body } })
        .collect();
    let (parse_order, bytes_order) = (fixed(&decode_arms), fixed(&encode_arms));
    let own = super::refuse::refusal(super::refuse::refuses_itself(&encode_arms), &item.via);
    let consts = super::refuse::constants(
        &own,
        &item.links,
        &end,
        (&quote!(#name), &quote!(Self), &quote!(#root::Choice)),
        owner,
        root,
    );
    let (constants, fallible) = (consts.all(), consts.fallible);
    let inherent =
        super::inherent_encodes(&fallible, &quote!(#root::Choice), Some(!c.needs.is_empty()), root);
    let decode = quote! {
        #parse_order
        #too_deep
        match discriminant {
            #decode_arms
            #decode_tail
        }
    };
    let encode = quote! {
        #bytes_order
        match self {
            #encode_arms
        }
        #ok(())
    };
    let ordered = super::names_order(&decode) || super::names_order(&encode);
    let (decode, encode, held) = match &c.endian_from {
        Some(param) if ordered => super::held_order(
            &name,
            param,
            decode,
            encode,
            &quote!(#root::Choice),
            (quote!(discriminant: #i64,), quote!(discriminant,)),
            root,
        ),
        _ => (decode, encode, quote!()),
    };
    let of = quote!(#root::Choice);
    let decode_methods = super::decode_methods(&decode, &quote!(discriminant: #i64,), root);
    let encode_methods = super::encode_methods(&of, &encode, &quote!(#root::EncodeError), root);
    let codec = quote! {
        #ctx_decl

        impl #root::Choice for #name {
            const NAME: &'static #str_ty = #owner;

            type Ctx = #ctx_ty;

            /// The arms in declaration order, open arm last, each with its value and segment table.
            ///
            /// Positions count from the arm's first bit.
            const ARMS: &'static [#root::table::ArmDef<'static>] = &[#(#arm_tables)*];

            #covered

            #params

            #constants

            #max_depth

            #decode_methods

            fn discriminant(&self) -> #option<#i64> {
                match self {
                    #which_arms
                    #which_tail
                }
            }

            #encode_methods
        }
        impl #name {
            #inherent
        }

        #held
    };

    Ok((ChoiceParts { variants, checks: item.checks, blocks: item.items, codec }, arm_rows))
}
