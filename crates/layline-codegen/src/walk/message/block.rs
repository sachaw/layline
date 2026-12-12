//! A block of fixed fields, read and written through a hidden layout.

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};

use super::body::{Bind, Item, Own, Walk, nests};
use super::cursor::read_layout;
use super::patch::{
    Slot, SlotWrite, Target, derived_flag, derived_value, fits, mask_tokens, placeholder,
    slot_ident,
};
use super::table::Row;
use crate::model::split_ref;
use crate::walk::tokens::{ident, int};
use crate::walk::{
    Derived, block_encode, block_field, emit_message_field, hidden_block, kind_ty, row,
};
use crate::{Error, Kind, Scalar, Segment};

/// `let <slot> = ..;`: the position `byte` bytes into the block that began at `block`.
fn in_block(slot: &Ident, block: &Ident, byte: u64) -> TokenStream {
    if byte == 0 {
        quote! { let #slot = #block; }
    } else {
        let pos = int(byte);
        quote! { let #slot = #block.saturating_add(#pos); }
    }
}

impl Walk<'_> {
    pub(super) fn block(
        &mut self,
        item: &mut Item<'_>,
        own: Own<'_>,
        seg: &Segment,
    ) -> Result<(), Error> {
        let (root, owner) = (self.root, self.owner);
        let Segment::Block(fields) = seg else { unreachable!("just matched") };
        let sub = format_ident!("__{}Block{}", owner, item.block_n);
        let block = format_ident!("__block{}", item.block_n);
        item.block_n += 1;
        let total: u64 = fields.iter().map(|f| f.kind.width()).sum();
        if !total.is_multiple_of(8) {
            return Err(Error::Refused(format!(
                "{owner}: block does not end on a byte boundary. Pad it to a whole byte"
            )));
        }
        let len = int((total / 8) as usize);
        self.rows.push(Row::new(&sub.to_string(), row::Span::Fixed(total)).table(
            &sub,
            fields,
            total,
            item.endian,
        ));
        let decls = fields.iter().map(|f| block_field(f, root));
        item.items.extend(hidden_block(root, &sub, &len, &self.endian, quote! { #(#decls)* }));
        item.via.push(quote!(<#sub as #root::__private::Block>::ENCODE_FALLIBLE));
        for f in fields {
            self.public_fields.extend(emit_message_field(f, false, root, &self.skip));
        }

        let mut reserve = TokenStream::new();
        let mut rebuild = TokenStream::new();
        let mut at_marks = TokenStream::new();
        let mut locals: Vec<(String, Ident)> = Vec::new();
        let mut bit_at = 0u64;
        for f in fields {
            let inside: Vec<(&str, &Derived)> = self
                .derived
                .iter()
                .filter_map(|(df, d)| match split_ref(df) {
                    (outer, Some(inner)) if outer == f.name => Some((inner, d)),
                    _ => None,
                })
                .collect();
            if !inside.is_empty() {
                let Kind::Nested { bytes, .. } = &f.kind else {
                    return Err(Error::Refused(format!(
                        "{owner}: a reference reads a field inside `{}`, which is {}. \
                         Only a nested layout has fields to reference",
                        f.name,
                        f.kind.describe(),
                    )));
                };
                if !bit_at.is_multiple_of(8) {
                    return Err(Error::Refused(format!(
                        "{owner}: nested layout `{}` starts at bit {bit_at} of its block. \
                         Align it to a byte boundary",
                        f.name
                    )));
                }
                let child = kind_ty(&f.kind, root);
                let local = format_ident!("__nested_{}", f.name);
                let held = own.get(&f.name);
                let stamps = inside
                    .iter()
                    .map(|(inner, d)| {
                        let id = ident(inner);
                        if let Some(present) = derived_flag(d, own) {
                            return Ok(quote! {
                                __h.#id = #root::__private::WireFlag::from_flag(#present);
                            });
                        }
                        let dotted = format!("{}.{inner}", f.name);
                        let n = derived_value(d, own, &dotted, root)?;
                        let into =
                            Target::Nested { get: quote!(&__h.#id), child: &child, name: inner };
                        let fits = fits(into, &quote!(__v), &dotted, root);
                        Ok(quote! {
                            {
                                let __v = #n;
                                #fits
                                __h.#id = #root::WireInt::from_i64(__v);
                            }
                        })
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                // A later stamp writes into the child in place.
                let binding = if inside.iter().any(|(_, d)| d.reserves().is_some()) {
                    quote!(let mut #local)
                } else {
                    quote!(let #local)
                };
                rebuild.extend(quote! {
                    #binding = {
                        let mut __h = #held.clone();
                        #(#stamps)*
                        __h
                    };
                });
                for (inner, d) in &inside {
                    let Some((which, of)) = d.reserves() else { continue };
                    let slot = slot_ident(which, of);
                    reserve.extend(in_block(&slot, &block, bit_at / 8));
                    self.slots.push(Slot {
                        coll: String::from(of),
                        of: which,
                        mark: slot,
                        width_bytes: *bytes,
                        write: SlotWrite::Nested {
                            value: local.clone(),
                            ty: child.clone(),
                            name: String::from(*inner),
                        },
                    });
                }
                locals.push((f.name.clone(), local));
            }
            if let Some((which, of)) = self
                .derived
                .iter()
                .find(|(df, _)| df == &f.name)
                .and_then(|(_, d)| d.reserves())
                .filter(|(_, of)| !self.follows(&f.name, of))
            {
                let what = which.what();
                let width = f.kind.width();
                if !bit_at.is_multiple_of(8) || width == 0 || !width.is_multiple_of(8) {
                    return Err(Error::Refused(format!(
                        "{owner}: {what} field `{}` is {width} bits at bit {bit_at} of its block. \
                         Encode fills it in after `{of}`, so it must be whole bytes on a byte boundary",
                        f.name
                    )));
                }
                let slot = slot_ident(which, of);
                reserve.extend(in_block(&slot, &block, bit_at / 8));
                self.slots.push(Slot {
                    coll: String::from(of),
                    of: which,
                    mark: slot,
                    width_bytes: (width / 8) as usize,
                    write: SlotWrite::Scalar { ty: kind_ty(&f.kind, root), range: f.range },
                });
            }
            let edges = [
                (bit_at, ("__at_", "__out_"), &self.marked.starts, ("from", "start")),
                (
                    bit_at + f.kind.width(),
                    ("__end_", "__outend_"),
                    &self.marked.ends,
                    ("through", "end"),
                ),
            ];
            for (bit, (decode, encode), wanted, (bound, edge)) in edges {
                if !wanted.contains(&f.name.as_str()) {
                    continue;
                }
                if !bit.is_multiple_of(8) {
                    return Err(Error::Refused(format!(
                        "{owner}: a checksum covers bytes {bound} `{}`, but its {edge} is at bit {bit} of the block. \
                         Bound the range at a field on a byte boundary",
                        f.name,
                    )));
                }
                let decode = format_ident!("{}{}", decode, f.name);
                let encode = format_ident!("{}{}", encode, f.name);
                let pos = int(bit / 8);
                at_marks.extend(quote! { let #decode = __r.ahead(#pos); });
                reserve.extend(in_block(&encode, &block, bit / 8));
            }
            bit_at += f.kind.width();
        }

        let sub_var = format_ident!("__b{}", item.block_n - 1);
        self.parse_steps.extend(at_marks);
        self.parse_steps.extend(read_layout(&sub_var, &sub, &len, root));
        for f in fields {
            let fname = ident(&f.name);
            let ty = kind_ty(&f.kind, root);
            let (ty, value) = if f.stated {
                (quote!(#root::Stated<#ty>), quote!(#root::Stated::new(#sub_var.#fname)))
            } else {
                (ty, quote!(#sub_var.#fname))
            };
            self.binds.push(Bind { name: fname.clone(), ty, value, within: None });
            if f.stated
                && let Some((_, Derived::Flags { bits, .. })) = self
                    .derived
                    .iter()
                    .find(|(df, d)| df == &f.name && matches!(d, Derived::Flags { .. }))
            {
                // Framing holds nothing but its presence bits, so decode refuses any other.
                let masks = bits.iter().map(|(m, ..)| mask_tokens(m, root));
                let err = root.prelude().err;
                let name = f.name.as_str();
                self.parse_steps.extend(quote! {
                    if #root::WireInt::to_i64(&#sub_var.#fname) & !(#(#masks)|*) != 0 {
                        return #err(__r.malformed(#name));
                    }
                });
            }
            if f.kind.is_integer() {
                self.env.bind(&f.name, quote!(#sub_var.#fname));
            } else if matches!(f.kind, Kind::Scalar(Scalar::Bool | Scalar::ByteBool)) {
                self.env.bind_flag(&f.name, quote!(#sub_var.#fname));
            } else if matches!(f.kind, Kind::Scalar(Scalar::F32 | Scalar::F64)) {
                self.env.bind_real(&f.name, quote!(#sub_var.#fname));
            } else if matches!(f.kind, Kind::Nested { .. }) {
                self.env.bind_nested(&f.name, quote!(#sub_var.#fname));
            }
        }
        let inits = fields.iter().map(|f| -> Result<TokenStream, Error> {
            let ty = kind_ty(&f.kind, root);
            if let Some((_, local)) = locals.iter().find(|(n, _)| *n == f.name) {
                return Ok(quote!(&#local));
            }
            Ok(match self.derived.iter().find(|(df, _)| df == &f.name).map(|(_, d)| d) {
                Some(d) => match derived_flag(d, own) {
                    Some(present) => {
                        quote!(<#ty as #root::__private::WireFlag>::from_flag(#present))
                    }
                    // Written after its segment, as that segment's stamp worked it out.
                    None if d.reserves().is_some_and(|(_, of)| self.follows(&f.name, of)) => {
                        let wrote = super::patch::wrote_ident(&f.name);
                        let fits = fits(Target::Field(&ty, 0), &quote!(#wrote), &f.name, root);
                        quote! {
                            {
                                #fits
                                <#ty as #root::WireInt>::from_i64(#wrote)
                            }
                        }
                    }
                    // Stamped later, and range-checked then.
                    None if d.reserves().is_some() => {
                        let held = placeholder(f.range);
                        quote!(<#ty as #root::WireInt>::from_i64(#held))
                    }
                    None => {
                        let n = derived_value(d, own, &f.name, root)?;
                        let fits = fits(Target::Field(&ty, 0), &n, &f.name, root);
                        quote! {
                            {
                                #fits
                                <#ty as #root::WireInt>::from_i64(#n)
                            }
                        }
                    }
                },
                None if f.stated => {
                    return Err(Error::Internal(format!(
                        "{owner}: framing field `{}` has no attribute that writes it",
                        f.name
                    )));
                }
                None if nests(&f.kind) => own.by_ref(&f.name),
                None => own.value(&f.name),
            })
        });
        let bytes = block_encode(root, &sub, &inits.collect::<Result<Vec<_>, Error>>()?);
        let mark = if reserve.is_empty() {
            quote!()
        } else {
            quote! { let #block = out.len(); }
        };
        self.byte_steps.extend(quote! {
            #mark
            #rebuild
            out.push(&#bytes)?;
            #reserve
        });
        Ok(())
    }
}
