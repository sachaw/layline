//! `#[derive(Layout)]` for fixed-size records.

mod access;
mod asserts;
mod declared;
mod emit;
mod field;
mod group;
mod misplaced;
mod parse;
mod solve;
mod view;

use proc_macro2::{Span, TokenStream};
use quote::quote;

use layline_codegen::{Endian, Root};

use crate::claim::At;
pub(crate) use access::hex;
use asserts::Asserts;
use declared::{Internal, Overlay, Prim};
pub(crate) use field::STRICT_BOOL;
pub use group::{GroupKeys, group_codec};

pub fn derive(input: &syn::DeriveInput) -> syn::Result<TokenStream> {
    let parsed = parse::parse(input)?;
    expand(parsed.declared, &parsed.root, parsed.internal, parsed.truncate)
}

fn expand(
    declared: declared::Declared,
    root: &Root,
    internal: Internal,
    truncate: bool,
) -> syn::Result<TokenStream> {
    let mut plan = declared::plan(declared, root);
    plan.internal = internal;
    plan.truncate = truncate;
    plan.solve()?;
    plan.resolve_assertions()?;
    Ok(plan.emit())
}

struct Plan<'a> {
    ident: syn::Ident,
    vis: syn::Visibility,
    root: &'a Root,
    grid: layline_codegen::Container,
    endian: Endian,
    /// Always `wire_bytes * 8`.
    bits: u32,
    wire_bytes: usize,
    /// Low bits reserved for a dispatcher's id.
    prefix: u32,
    prefix_value: Option<u128>,
    view: bool,
    items: Vec<Item>,
    asserts: Asserts,
    internal: Internal,
    /// Encode keeps the low bits of a value wider than its field, rather than refusing it.
    truncate: bool,
}

struct Item {
    ident: syn::Ident,
    span: Span,
    at: Option<At>,
    body: Body,
    overlays: Vec<Overlay>,
    phys_bit: u64,
    magic: Option<crate::claim::Magic>,
    check: Option<crate::claim::ChecksumSpec>,
    range: Option<crate::claim::Range>,
}

impl Body {
    /// Arrays of codec fields become arrays of scalars, since `field_rows` reads only width and dimensions.
    fn kind(&self) -> layline_codegen::Kind {
        use layline_codegen::{Kind, Scalar};
        let mut dims = Vec::new();
        let mut body = self;
        while let Body::Repeat { body: inner, len } = body {
            dims.push(*len);
            body = inner;
        }
        match body {
            Body::Packed(p) => {
                let scalar = match p.reading {
                    Reading::Int => Scalar::I(u64::from(p.bits)),
                    _ => Scalar::U(u64::from(p.bits)),
                };
                if dims.is_empty() {
                    match p.reading {
                        Reading::Codec => Kind::Codec {
                            ty: quote!(#{ &p.ty }).to_string(),
                            bits: u64::from(p.bits),
                        },
                        _ => Kind::Scalar(scalar),
                    }
                } else {
                    Kind::Array(scalar, dims)
                }
            }
            Body::Nested { ty, bytes, .. } => {
                let ty = quote!(#ty).to_string();
                if dims.is_empty() {
                    Kind::Nested { ty, bytes: *bytes }
                } else {
                    Kind::NestedArray { ty, bytes: *bytes, len: dims.iter().product() }
                }
            }
            Body::Repeat { .. } => unreachable!("the loop above peeled every repeat"),
        }
    }
}

enum Body {
    /// A bit field or a scalar.
    Packed(Packed),
    Nested {
        ty: syn::Type,
        bytes: usize,
        span: Span,
    },
    /// `len` consecutive copies of a body.
    Repeat {
        body: Box<Body>,
        len: usize,
    },
}

struct Packed {
    ty: syn::Type,
    reading: Reading,
    bits: u32,
    bits_span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Uint(u32),
    /// Sign-extended from the declared width.
    Int,
    /// One bit, through `FieldCodec`.
    Bool,
    Codec,
    /// A whole scalar at its own width.
    Native(Prim),
}

impl Body {
    fn width(&self) -> u64 {
        match self {
            Body::Packed(p) => u64::from(p.bits),
            Body::Nested { bytes, .. } => *bytes as u64 * 8,
            Body::Repeat { body, len } => body.width() * *len as u64,
        }
    }

    fn element_bits(&self) -> u64 {
        match self {
            Body::Repeat { body, .. } => body.width(),
            other => other.width(),
        }
    }

    fn describe(&self) -> String {
        match self {
            Body::Nested { .. } => "a nested layout".into(),
            Body::Repeat { body, .. } => match &**body {
                Body::Packed(Packed { reading: Reading::Native(s), .. }) => {
                    format!("a [{}; N] array", s.ident())
                }
                _ => "an array".into(),
            },
            Body::Packed(_) => "a field".into(),
        }
    }
}

impl Packed {
    fn wide(&self) -> bool {
        matches!(self.reading, Reading::Uint(prim) if prim > 64 || self.bits > 64)
    }
}

impl Plan<'_> {
    fn interior_boundary(&self) -> Option<u64> {
        self.grid.interior_boundary()
    }

    fn prefix_physical(&self) -> u64 {
        use layline_codegen::{Kind, Scalar};
        self.grid.physical(&Kind::Scalar(Scalar::U(u64::from(self.prefix))), 0)
    }

    fn unit(&self) -> (u64, &'static str) {
        if self.grid.is_bit_addressed() { (1, "bit") } else { (8, "byte") }
    }

    /// Whether the layout checks its own bytes, so `decode` returns a `Result`.
    fn checks_own(&self) -> bool {
        self.asserts.any() || self.internal.0 || self.prefix_value.is_some()
    }

    /// Whether `decode` returns a `Result`, as a `bool` expression: `true` for a layout that
    /// checks its own bytes, whether a nested layout's `decode` does for one that nests, and
    /// `None` for one that decodes every wire.
    fn fallible(&self) -> Option<TokenStream> {
        if self.checks_own() {
            return Some(quote!(true));
        }
        let root = self.root;
        let nested: Vec<TokenStream> = self
            .items
            .iter()
            .filter_map(|item| nested_ty(&item.body))
            .map(|ty| quote!(<#ty as #root::Layout>::DECODE_FALLIBLE))
            .collect();
        (!nested.is_empty()).then(|| layline_codegen::__derive::refusal(false, &nested))
    }

    /// Whether `encode` returns a `Result`, as a `bool` expression: `true` for a layout that
    /// refuses a value itself (a `#[range]`, or without `truncate` an integer narrower than its
    /// type), the `||` of the `ENCODE_FALLIBLE` of the layouts and codecs it holds, and `None`
    /// for one that encodes every value. The encode twin of [`fallible`](Self::fallible).
    fn encode_fallible(&self) -> Option<TokenStream> {
        let own = self.asserts.ranged()
            || (!self.truncate && self.items.iter().any(|item| refuses_width(&item.body)));
        let root = self.root;
        let mut via = Vec::new();
        for item in &self.items {
            held_encodes(&item.body, self.truncate, root, &mut via);
        }
        if !own && via.is_empty() {
            return None;
        }
        Some(layline_codegen::__derive::refusal(own, &via))
    }
}

/// Whether a body holds an integer narrower than its type, which a value can overflow.
fn refuses_width(body: &Body) -> bool {
    match body {
        Body::Packed(p) => access::refuses_width(p),
        Body::Repeat { body, .. } => refuses_width(body),
        Body::Nested { .. } => false,
    }
}

/// The layout a body nests, alone or as array elements.
fn nested_ty(body: &Body) -> Option<&syn::Type> {
    match body {
        Body::Nested { ty, .. } => Some(ty),
        Body::Repeat { body, .. } => nested_ty(body),
        Body::Packed(_) => None,
    }
}

/// The `ENCODE_FALLIBLE` of each layout and codec a body holds. A `truncate` layout keeps a
/// codec's low bits, so only its nested layouts count.
fn held_encodes(body: &Body, truncate: bool, root: &Root, via: &mut Vec<TokenStream>) {
    match body {
        Body::Nested { ty, .. } => via.push(quote!(<#ty as #root::Layout>::ENCODE_FALLIBLE)),
        Body::Packed(Packed { ty, reading: Reading::Codec, .. }) if !truncate => {
            via.push(quote!(<#ty as #root::FieldCodec>::ENCODE_FALLIBLE));
        }
        Body::Repeat { body, .. } => held_encodes(body, truncate, root, via),
        Body::Packed(_) => {}
    }
}

fn body_ty(body: &Body) -> TokenStream {
    match body {
        Body::Packed(p) => {
            let ty = &p.ty;
            quote!(#ty)
        }
        Body::Nested { ty, .. } => quote!(#ty),
        Body::Repeat { body, len } => {
            let (elem, len) = (body_ty(body), access::size(*len));
            quote!([#elem; #len])
        }
    }
}
