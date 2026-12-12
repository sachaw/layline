//! Emits `impl Layout`, `impl Word`, a message's `impl Block`, the field tables and overlay
//! accessors.

use proc_macro2::{Literal, TokenStream};
use quote::{format_ident, quote, quote_spanned};

use layline_codegen::__derive::{int, int_as, known};
use layline_codegen::{PositionUnit, Root};

use super::access::{
    Access, Place, Writing, field_bits, hex, resize, signed_raw, size, wide_mask_of, win_literal,
    wire_fns,
};
use super::{Body, Packed, Plan, Reading, body_ty, nested_ty};

fn row(at: u64, name: &str, width: u32, root: &Root) -> (u64, TokenStream) {
    let start = int_as(at, "u64");
    let width = int_as(width, "u32");
    (
        at,
        quote! {
            #root::table::FieldDef::new(#name, #root::Extent::new(#start, #width))
        },
    )
}

impl Plan<'_> {
    pub(super) fn emit(&self) -> TokenStream {
        let root = self.root;
        let ident = &self.ident;
        let wire_bytes = size(self.wire_bytes);

        let mut checks = Vec::new();
        for item in &self.items {
            self.width_checks(&item.body, &item.ident, &mut checks);
        }
        checks.extend(self.check_fits());
        let of = self.implements();
        checks.extend((self.bits > 0).then(|| {
            let bits = int_as(self.bits, "u64");
            quote! {
                const _: () = #root::__private::assert_layout(<#ident as #of>::FIELDS, #bits);
            }
        }));
        let consts = [self.lens_array(), self.magic_const()];
        let (overlay_checks, overlays) = self.overlay_accessors();
        let inherent = (consts.iter().any(Option::is_some) || !overlays.is_empty()).then(|| {
            quote! {
                #[automatically_derived]
                impl #ident {
                    #(#consts)*
                    #(#overlays)*
                }
            }
        });
        if self.internal.0 {
            let block = self.block_impl();
            return quote! {
                #(#checks)*
                #block
                #inherent
            };
        }

        let array = quote!([::core::primitive::u8; #wire_bytes]);
        let decoded = self.decoded_ty();
        let encoded = self.encoded_ty(&array);
        // A word-sized layout is straight-line shifts and masks on one register, so it inlines.
        let inline = self.register().map(|_| quote!(#[inline]));
        let (decode, encode, word) = match self.word_ty() {
            Some(bits) => {
                let (from, to) = super::access::byte_fns(self.endian);
                let from_bits = self.decode_from_raw();
                let to_bits = self.encode_bits(self.encodes(&bits).as_ref());
                let to_bits = self.encoded(
                    &bits,
                    quote! {
                        #to_bits
                        __bits
                    },
                );
                let held = quote!(<Self as #root::Word>::to_bits(self));
                let encode = match self.tried(&bits, &held) {
                    None => quote!(#held.#to()),
                    Some(tried) => self.returned(&array, quote!(#tried.map(#bits::#to))),
                };
                let encoded_bits = self.encoded_ty(&bits);
                (
                    quote! { <Self as #root::Word>::from_bits(#bits::#from(*wire)) },
                    encode,
                    Some(quote! {
                        #[automatically_derived]
                        impl #root::Word for #ident {
                            type Bits = #bits;

                            type EncodedBits = #encoded_bits;

                            #[inline]
                            fn from_bits(bits: Self::Bits) -> Self::Decoded {
                                let __raw = bits;
                                #from_bits
                            }

                            #[inline]
                            fn to_bits(&self) -> Self::EncodedBits {
                                #to_bits
                            }
                        }
                    }),
                )
            }
            None => {
                let encode = self.encode_body(self.encodes(&array).as_ref());
                (self.decode_body(), self.encoded(&array, encode), None)
            }
        };
        let held = quote!(<Self as #root::Layout>::encode(self));
        let pushed = match self.tried(&array, &held) {
            None => held,
            Some(tried) => quote!(#tried?),
        };
        let slice_decoded = self.decode_tried(quote!(<Self as #root::Layout>::decode(wire)));
        let wire = sized(&wire_bytes, root);
        let consts = self.layout_consts();
        let view = self.view.then(|| self.view_type());

        quote! {
            #(#checks)*
            #(#overlay_checks)*

            #[automatically_derived]
            impl #root::Layout for #ident {
                #consts

                type Wire = #array;

                type Decoded = #decoded;

                type Encoded = #encoded;

                #inline
                fn decode(wire: &Self::Wire) -> Self::Decoded {
                    #decode
                }

                #inline
                fn encode(&self) -> Self::Encoded {
                    #encode
                }

                fn decode_slice(
                    bytes: &[::core::primitive::u8],
                ) -> ::core::result::Result<Self, #root::ParseError> {
                    #wire
                    #slice_decoded
                }

                fn encode_into<__B: #root::Buffer>(
                    &self,
                    out: &mut __B,
                ) -> ::core::result::Result<(), #root::EncodeError> {
                    #root::Buffer::push(out, &#pushed)?;
                    ::core::result::Result::Ok(())
                }
            }

            #word

            #inherent

            #view
        }
    }

    /// The trait the derive implements: `Block` for a message's hidden block, else `Layout`.
    fn implements(&self) -> TokenStream {
        let root = self.root;
        if self.internal.0 { quote!(#root::__private::Block) } else { quote!(#root::Layout) }
    }

    /// `impl Block`: the fields decoded and encoded in the order `__O` the message picks.
    fn block_impl(&self) -> TokenStream {
        let root = self.root;
        let ident = &self.ident;
        let wire_bytes = size(self.wire_bytes);
        let field_defs = self.field_defs();
        let fallible = self.encode_fallible().unwrap_or_else(|| quote!(false));
        let order = quote!(#root::__private::ByteOrder);
        let wire = sized(&wire_bytes, root);
        let decode = self.decode_body();
        let encode = self.encode_body(None);
        let names = self.items.iter().map(|item| &item.ident);
        let held = self.items.iter().map(|item| {
            let ty = body_ty(&item.body);
            if nested_ty(&item.body).is_some() { quote!(&'__a #ty) } else { ty }
        });
        quote! {
            #[automatically_derived]
            impl #root::__private::Block for #ident {
                const FIELDS: &'static [#root::table::FieldDef<'static>] = &[ #(#field_defs),* ];

                const ENCODE_FALLIBLE: ::core::primitive::bool = #fallible;

                type Wire = [::core::primitive::u8; #wire_bytes];

                type Held<'__a> = (#(#held,)*);

                #[inline]
                fn decode_slice_in<__O: #order>(
                    bytes: &[::core::primitive::u8],
                ) -> ::core::result::Result<Self, #root::ParseError> {
                    #wire
                    #decode
                }

                #[inline]
                fn encode_in<__O: #order>(
                    (#(#names,)*): Self::Held<'_>,
                ) -> ::core::result::Result<Self::Wire, #root::EncodeError> {
                    ::core::result::Result::Ok({ #encode })
                }
            }
        }
    }

    /// A field's value in encode: a parameter of a block's `encode_in`, else a field of `self`.
    pub(super) fn held(&self, name: &syn::Ident) -> TokenStream {
        if self.internal.0 { quote!(#name) } else { quote!(self.#name) }
    }

    /// `Layout::Decoded`: a `Result` for a layout that checks its own bytes, `Decoded` of the
    /// layouts it nests, or `Self`.
    fn decoded_ty(&self) -> TokenStream {
        let root = self.root;
        match self.fallible() {
            None => quote!(Self),
            Some(_) if self.checks_own() => {
                quote!(::core::result::Result<Self, #root::ParseError>)
            }
            Some(nested) => quote!(#root::__private::Decoded<Self, { #nested }>),
        }
    }

    /// What `decode` returned, `decoded`, as a `Result`.
    fn decode_tried(&self, decoded: TokenStream) -> TokenStream {
        let root = self.root;
        match self.fallible() {
            None => quote!(::core::result::Result::Ok(#decoded)),
            Some(_) if self.checks_own() => decoded,
            Some(nested) => quote! {
                <#root::__private::Fallibility<{ #nested }> as #root::__private::Decodes<Self>>::result(
                    #decoded,
                )
            },
        }
    }

    /// What an encode of `t` returns: `t`, a `Result` for a layout that refuses values itself,
    /// or `Encoded` of what it holds.
    fn encoded_ty(&self, t: &TokenStream) -> TokenStream {
        let f = self.encode_fallible().unwrap_or_else(|| quote!(false));
        layline_codegen::__derive::signatures(&f, t, self.root).1
    }

    /// `<Fallibility<F> as Encodes<t>>`, which converts what an encode of `t` returns when only
    /// the held types settle it.
    pub(super) fn encodes(&self, t: &TokenStream) -> Option<TokenStream> {
        let root = self.root;
        let f = self.encode_fallible().filter(|f| known(f).is_none())?;
        Some(quote!(<#root::__private::Fallibility<{ #f }> as #root::__private::Encodes<#t>>))
    }

    /// The `Result` `tried`, of a `t`, as what an encode of `t` returns. Only for an encode that
    /// can refuse.
    fn returned(&self, t: &TokenStream, tried: TokenStream) -> TokenStream {
        match self.encodes(t) {
            Some(encodes) => quote!(#encodes::finish(#tried)),
            None => tried,
        }
    }

    /// `body`, whose value is a `t`, as the body of an encode of `t`.
    fn encoded(&self, t: &TokenStream, body: TokenStream) -> TokenStream {
        match self.encode_fallible() {
            None => body,
            Some(_) => self.returned(t, quote!(::core::result::Result::Ok({ #body }))),
        }
    }

    /// What an encode of `t` returned, `encoded`, as a `Result`, or `None` for an encode that
    /// returns the `t`.
    pub(super) fn tried(&self, t: &TokenStream, encoded: &TokenStream) -> Option<TokenStream> {
        self.encode_fallible()?;
        Some(match self.encodes(t) {
            Some(encodes) => quote!(#encodes::result(#encoded)),
            None => encoded.clone(),
        })
    }

    fn lens_array(&self) -> Option<TokenStream> {
        let root = self.root;
        if !self.hoisted() || self.register().is_some() {
            return None;
        }
        let n = self.items.len();
        let entries = self.items.iter().map(|item| {
            let Body::Packed(p) = &item.body else {
                unreachable!("the container grid carries bit fields only")
            };
            let (start, width) = (item.phys_bit, p.bits);
            quote! { #root::Extent::new(#start, #width) }
        });
        Some(quote! {
            #[doc(hidden)]
            const __LAYLINE_LENSES: [#root::Extent; #n] = [ #(#entries),* ];
        })
    }

    fn position_defs(&self) -> Vec<TokenStream> {
        let root = self.root;
        self.items
            .iter()
            .filter_map(|item| {
                let stated = item.at?.position.published(item.phys_bit);
                let field = item.ident.to_string();
                let unit = match stated.unit {
                    PositionUnit::Byte => quote!(Byte),
                    PositionUnit::Bit => quote!(Bit),
                    _ => unreachable!("the `#[at]` parser builds bits and bytes"),
                };
                let pos = int_as(stated.pos, "u64");
                Some(quote! {
                    #root::table::PositionDef::new(#field, #root::table::PositionUnit::#unit, #pos)
                })
            })
            .collect()
    }

    fn carrier_defs(&self) -> Vec<TokenStream> {
        let root = self.root;
        self.items
            .iter()
            .map(|item| {
                let field = item.ident.to_string();
                let ty = type_name(&item.body);
                quote! {
                    #root::table::TypeDef::new(#field, #ty)
                }
            })
            .collect()
    }

    fn field_defs(&self) -> Vec<TokenStream> {
        let fields: Vec<layline_codegen::Field> = self
            .items
            .iter()
            .map(|i| layline_codegen::Field::new(&i.ident.to_string(), i.body.kind()))
            .collect();
        layline_codegen::__derive::field_rows(&fields, &self.grid)
            .into_iter()
            .map(|r| row(r.extent.start(), &r.name, r.extent.width(), self.root).1)
            .collect()
    }

    fn decode_body(&self) -> TokenStream {
        let place = Place { buf: quote!(wire), buf_ref: quote!(wire), hoisted: true };
        let prologue = self.load_prologue(&place);
        if self.hoisted() {
            let rest = self.decode_from_raw();
            return quote! {
                #prologue
                #rest
            };
        }
        self.decode_checked(quote! {
            let _ = wire;
            #prologue
        })
    }

    /// Decode a hoisted layout from `__raw`, the container already loaded.
    fn decode_from_raw(&self) -> TokenStream {
        self.decode_checked(quote!())
    }

    /// The fields read and the checks run, after `prologue`.
    fn decode_checked(&self, prologue: TokenStream) -> TokenStream {
        let place = Place { buf: quote!(wire), buf_ref: quote!(wire), hoisted: true };
        let fields = self.items.iter().enumerate().map(|(i, item)| {
            let name = &item.ident;
            let value = self.read(&item.body, item.phys_bit, i, &place);
            quote! { #name: #value, }
        });
        let built = quote! { Self { #(#fields)* } };
        if !self.asserts.any() && self.prefix_value.is_none() {
            let root = self.root;
            return if self.checks_own() {
                quote! { #prologue ::core::result::Result::Ok(#built) }
            } else if let Some(nested) = self.fallible() {
                quote! {
                    #prologue
                    <#root::__private::Fallibility<{ #nested }> as #root::__private::Decodes<Self>>::finish(
                        ::core::result::Result::Ok(#built),
                    )
                }
            } else {
                quote! { #prologue #built }
            };
        }
        // Every check reads the wire, so the value is built once, in the return slot.
        let field = |name: &syn::Ident| {
            let (i, item) = self
                .items
                .iter()
                .enumerate()
                .find(|(_, item)| &item.ident == name)
                .expect("a check names a field of this layout");
            self.read(&item.body, item.phys_bit, i, &place)
        };
        let magic = self.magic_checks(&quote!(Self));
        let prefix = self.prefix_check(self.hoisted());
        let ranges = self.range_checks(&field);
        let flags = self.flag_checks(&quote!(wire));
        let verify = self.check_verify(&field);
        quote! {
            #magic
            #prefix
            #prologue
            #flags
            #ranges
            #verify
            ::core::result::Result::Ok(#built)
        }
    }

    /// `return`s `err` from `decode`, in the type `decode` returns.
    pub(super) fn decode_error(&self, err: TokenStream) -> TokenStream {
        if self.checks_own() {
            return quote! { return ::core::result::Result::Err(#err) };
        }
        let root = self.root;
        let nested = self.fallible().expect("only a layout that nests reads a nested layout");
        quote! {
            return <#root::__private::Fallibility<{ #nested }> as #root::__private::Decodes<Self>>::finish(
                ::core::result::Result::Err(#err),
            )
        }
    }

    pub(super) fn prefix_window(&self) -> Access {
        let at = self.prefix_physical();
        let (c0, span) = self.container_window(at, u64::from(self.prefix));
        Access::Window {
            offset: self.wire_offset(c0, span),
            len: span,
            reg: span.next_power_of_two(),
            shift: (at % 8) as u32,
            mask: wide_mask_of(self.prefix),
            tail: None,
        }
    }

    /// Refuses prefix bits other than `prefix_value`, read from `__raw` when `loaded`, and from
    /// `wire` otherwise.
    pub(super) fn prefix_check(&self, loaded: bool) -> TokenStream {
        let Some(expected) = self.prefix_value else {
            return quote!();
        };
        let root = self.root;
        let expected = int(expected as u64);
        let (raw, reg, shift) = if loaded {
            (quote!(__raw), self.register().unwrap_or(16), self.prefix_physical() as u32)
        } else {
            let Access::Window { offset, len, reg, shift, .. } = self.prefix_window() else {
                unreachable!("prefix_window builds a window")
            };
            (self.window_bytes(offset, len, reg, &quote!(wire)), reg, shift)
        };
        let mask =
            (self.prefix < reg as u32 * 8).then(|| win_literal(reg, wide_mask_of(self.prefix)));
        let got = resize(field_bits(raw, shift, mask), reg as u32 * 8, 64, root);
        quote! {
            {
                let __got = #got;
                if __got != #expected {
                    return ::core::result::Result::Err(#root::ParseError::Prefix {
                        expected: #expected,
                        got: __got,
                    });
                }
            }
        }
    }

    /// Builds the register `__bits` of a word-sized layout from the fields.
    fn encode_bits(&self, finish: Option<&TokenStream>) -> TokenStream {
        let reg = self.register().expect("a register layout");
        let place = Place { buf: quote!(__out), buf_ref: quote!(__out), hoisted: true };
        let fields = self.items.iter().enumerate().map(|(i, item)| {
            let name = &item.ident;
            let value = self.held(name);
            let writing = Writing {
                place: &place,
                idx: i,
                name,
                fits_guard: !self.truncate,
                borrowed: self.internal.0 && matches!(item.body, Body::Nested { .. }),
                finish,
            };
            self.write(&item.body, item.phys_bit, &writing, &value)
        });
        let ty = super::access::win_ty(reg);
        let prefix = self.prefix_value.map(|v| {
            let v = win_literal(reg, v << self.prefix_physical());
            quote! { __bits |= #v; }
        });
        let guards = self.range_guards();
        quote! {
            #guards
            let mut __bits: ::core::primitive::#ty = 0;
            #prefix
            #(#fields)*
        }
    }

    fn encode_body(&self, finish: Option<&TokenStream>) -> TokenStream {
        let root = self.root;
        let wire_bytes = size(self.wire_bytes);
        let hoisted = self.hoisted();
        if self.register().is_some() {
            let bits = self.encode_bits(finish);
            let store = self.register_store();
            return quote! {
                #bits
                #store
            };
        }
        let place = Place { buf: quote!(__out), buf_ref: quote!(__out), hoisted };
        let fields = self.items.iter().enumerate().map(|(i, item)| {
            let name = &item.ident;
            let value = self.held(name);
            let writing = Writing {
                place: &place,
                idx: i,
                name,
                fits_guard: !self.truncate,
                borrowed: self.internal.0 && matches!(item.body, Body::Nested { .. }),
                finish,
            };
            self.write(&item.body, item.phys_bit, &writing, &value)
        });
        if hoisted {
            let (from, to) = (quote!(zeroed), wire_fns(self.endian).1);
            let bits = self.bits;
            let prefix = self.prefix_value.map(|v| {
                let v = hex(v << self.prefix_physical(), "u128");
                quote! { __bits |= #v; }
            });
            let guards = self.range_guards();
            quote! {
                let mut __bits: ::core::primitive::u128 = 0;
                #guards
                #prefix
                #(#fields)*
                let mut __w = #root::__private::BitWord::<#bits, #wire_bytes>::#from();
                __w.set_raw(__bits);
                __w.#to()
            }
        } else {
            let magic = self.magic_writes();
            let checksums = self.checksum_writes();
            let guards = self.range_guards();
            let prefix = self.prefix_store(&place);
            let writes = quote! { #(#fields)* #prefix #magic #checksums };
            // A layout with no field has nothing to write.
            if writes.is_empty() {
                return quote! { [0u8; #wire_bytes] };
            }
            quote! {
                let mut __out = [0u8; #wire_bytes];
                #guards
                #writes
                __out
            }
        }
    }

    fn overlay_accessors(&self) -> (Vec<TokenStream>, Vec<TokenStream>) {
        let root = self.root;
        let mut checks = Vec::new();
        let mut accessors = Vec::new();
        for item in &self.items {
            let Body::Packed(p) = &item.body else {
                continue;
            };
            let (fname, fty, n) = (&item.ident, &p.ty, p.bits);
            for ov in &item.overlays {
                let getter = &ov.name;
                let setter = format_ident!("set_{}", crate::attr::name(&ov.name));
                let oty = &ov.ty;
                let held = quote! { self.#fname };
                let primary_raw = match p.reading {
                    Reading::Uint(prim) => resize(held, prim, 64, root),
                    Reading::Int => signed_raw(&held, fty),
                    _ => quote! { <#fty as #root::FieldCodec>::to_raw(&#held) },
                };
                let store_raw = quote! { <#oty as #root::FieldCodec>::to_raw(&value) };
                let store = match p.reading {
                    Reading::Uint(prim) => resize(store_raw, 64, prim, root),
                    Reading::Int => {
                        quote! { <#fty as #root::__private::value::Raw>::from_raw(#store_raw, #n) }
                    }
                    _ => quote! { <#fty as #root::FieldCodec>::from_raw(#store_raw) },
                };
                let msg = crate::check::assert_msg(format!(
                    "overlay `{}`: `<{} as FieldCodec>::BITS` does not match the field's \
                     #[bits({n})]",
                    ov.name,
                    quote!(#oty),
                ));
                let spanned = layline_codegen::__derive::respan(root, ov.span);
                checks.push(quote_spanned! {ov.span=>
                    const _: () = ::core::assert!(<#oty as #spanned::FieldCodec>::BITS == #n, #msg);
                });
                let getter_doc = format!("Read the `{fname}` bits as `{}`.", quote!(#oty));
                let setter_doc =
                    format!("Write the `{fname}` bits from a `{}` value.", quote!(#oty));
                accessors.push(quote! {
                    #[doc = #getter_doc]
                    #[inline]
                    #[must_use]
                    pub fn #getter(&self) -> #oty {
                        <#oty as #root::FieldCodec>::from_raw(#primary_raw)
                    }
                    #[doc = #setter_doc]
                    #[inline]
                    pub fn #setter(&mut self, value: #oty) {
                        self.#fname = #store;
                    }
                });
            }
        }
        (checks, accessors)
    }
}

impl Plan<'_> {
    fn width_checks(&self, body: &Body, name: &syn::Ident, out: &mut Vec<TokenStream>) {
        let root = self.root;
        match body {
            Body::Packed(Packed { ty, reading: Reading::Codec, bits, bits_span }) => {
                let msg = crate::check::assert_msg(format!(
                    "field `{name}`: #[bits({bits})] disagrees with `<{} as FieldCodec>::BITS`",
                    quote!(#ty),
                ));
                let root = layline_codegen::__derive::respan(root, *bits_span);
                out.push(quote_spanned! {*bits_span=>
                    const _: () = ::core::assert!(<#ty as #root::FieldCodec>::BITS == #bits, #msg);
                });
            }
            Body::Nested { ty, bytes, span } => {
                let msg = crate::check::assert_msg(format!(
                    "field `{name}`: #[bytes({bytes})] disagrees with `<{}>::WIRE_BYTES`",
                    quote!(#ty),
                ));
                let nests = crate::check::assert_msg(format!(
                    "field `{name}`: `{}` checks its bytes, and a view reads its fields \
                     unchecked. Remove `view`, or nest it in a layout without one",
                    quote!(#ty),
                ));
                let (root, bytes) = (self.root, size(*bytes));
                let nesting = self.view.then(|| {
                    quote_spanned! {*span=>
                        const _: () = ::core::assert!(!<#ty as #root::Layout>::DECODE_FALLIBLE, #nests);
                    }
                });
                out.push(quote_spanned! {*span=>
                    const _: () = ::core::assert!(<#ty as #root::Layout>::WIRE_BYTES == #bytes, #msg);
                    #nesting
                });
            }
            Body::Repeat { body, .. } => self.width_checks(body, name, out),
            Body::Packed(_) => {}
        }
    }
}

fn type_name(body: &Body) -> String {
    match body {
        Body::Packed(p) => crate::attr::spelled(&p.ty),
        Body::Nested { ty, .. } => crate::attr::spelled(ty),
        Body::Repeat { body, len } => format!("[{};{len}]", type_name(body)),
    }
}

/// A `bool` expression as a const argument: a literal as it is, any other in braces.
pub(super) fn const_arg(f: &TokenStream) -> TokenStream {
    match layline_codegen::__derive::known(f) {
        Some(_) => f.clone(),
        None => quote!({ #f }),
    }
}

/// `#[must_use]` for an encode that returns what `ENCODE_FALLIBLE` of `f` names. A `Result` is
/// already `#[must_use]`, and a type only the held types settle takes `reason`, which either may.
pub(super) fn must_use(f: &TokenStream, reason: &str) -> TokenStream {
    match layline_codegen::__derive::known(f) {
        Some(false) => quote!(#[must_use]),
        Some(true) => quote!(),
        None => quote!(#[must_use = #reason]),
    }
}

/// Binds `wire` to the slice `bytes` as an array of `wire_bytes`, or returns `Short`.
fn sized(wire_bytes: &Literal, root: &Root) -> TokenStream {
    quote! {
        let wire = <&[::core::primitive::u8; #wire_bytes]>::try_from(bytes).map_err(|_| {
            #root::ParseError::Short { need_bytes: #wire_bytes, at: 0, got_bytes: bytes.len() }
        })?;
    }
}

impl Plan<'_> {
    /// The constants of `impl Layout`. One the trait defaults is written only where it differs.
    fn layout_consts(&self) -> TokenStream {
        let root = self.root;
        let name = self.ident.to_string();
        let wire_bytes = size(self.wire_bytes);
        let field_defs = self.field_defs();
        let fallible = self.fallible().map(|f| {
            quote! { const DECODE_FALLIBLE: ::core::primitive::bool = #f; }
        });
        let encode_fallible = self.encode_fallible().map(|f| {
            quote! { const ENCODE_FALLIBLE: ::core::primitive::bool = #f; }
        });
        let prefix_bits = (self.prefix != 0).then(|| {
            let k = Literal::u32_unsuffixed(self.prefix);
            quote! { const PREFIX_BITS: ::core::primitive::u32 = #k; }
        });
        let table = |name: &str, row: &str, rows: Vec<TokenStream>| {
            let (name, row) = (format_ident!("{name}"), format_ident!("{row}"));
            (!rows.is_empty()).then(|| {
                quote! {
                    const #name: &'static [#root::table::#row<'static>] = &[ #(#rows),* ];
                }
            })
        };
        let types = table("TYPES", "TypeDef", self.carrier_defs());
        let stated = table("POSITIONS", "PositionDef", self.position_defs());
        let constants = table("CONSTANTS", "ConstDef", self.const_defs());
        let ranges = table("RANGES", "RangeDef", self.range_defs());
        let covered = table("COVERED", "CoverDef", self.cover_defs());
        quote! {
            const NAME: &'static ::core::primitive::str = #name;

            const WIRE_BYTES: ::core::primitive::usize = #wire_bytes;

            const FIELDS: &'static [#root::table::FieldDef<'static>] = &[ #(#field_defs),* ];

            #fallible
            #encode_fallible
            #prefix_bits
            #types
            #stated
            #constants
            #ranges
            #covered
        }
    }
}
