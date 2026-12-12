//! A switch: the arm an earlier value selects, optionally inside a window.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

use super::Check;
use super::body::{Bind, Item, Own, Walk};
use super::cursor::windowed;
use super::eval::number;
use super::prefix::Prefix;
use super::recursion::{bounded_check, names_self};
use super::table::Row;
use crate::root::Prelude;
use crate::walk::tokens::{ident, int, int_as};
use crate::walk::{Derived, SlotOf, doc_attr, path, row};
use crate::{Discriminant, Error, Len, Root, Segment};

/// Assert that every arm of the union `ty` is exactly `bytes` bytes.
fn tiling_check(owner: &str, field: &str, ty: &str, bytes: usize, root: &Root) -> TokenStream {
    let p = path(ty);
    let bits = int(bytes as u64 * 8);
    let msg = format!(
        "`{owner}`: `{field}` gives union `{ty}` {bytes} bytes, but an arm is not {bytes} bytes wide. \
         Declare the arm's spare bytes as a field"
    );
    quote! {
        const _: () = ::core::assert!(
            #root::table::arms_fit(<#p as #root::Choice>::ARMS, #bits),
            #msg
        );
    }
}

impl Walk<'_> {
    pub(super) fn switch(
        &mut self,
        item: &mut Item<'_>,
        own: Own<'_>,
        seg: &Segment,
        last: bool,
    ) -> Result<(), Error> {
        let (root, owner) = (self.root, self.owner);
        let Segment::Switch { name: field, on, choice, window, doc, with, .. } = seg else {
            unreachable!("just matched")
        };
        let ident = ident(field);
        let cty: syn::Path = syn::parse_str(choice).map_err(|_| {
            Error::Refused(format!("{owner}: switch type `{choice}` is not a valid type path"))
        })?;
        item.links.push(quote!(<#cty as #root::Choice>::NODE));
        let d = doc_attr(doc);
        self.public_fields.extend(quote! { #d pub #ident: #cty, });
        self.binds.push(Bind {
            name: ident.clone(),
            ty: quote!(#cty),
            value: quote!(#ident),
            within: None,
        });
        let prefix = window.as_ref().and_then(Prefix::of_len);
        let span = match window {
            None => row::Span::Chosen { on: row::On::of(on) },
            Some(Len::Prefix { .. }) => row::Span::ChosenWithin {
                on: row::On::of(on),
                by: row::By::named(&format!("{field}.len")),
            },
            Some(Len::Bytes(n)) => row::Span::ChosenIn { on: row::On::of(on), bits: *n as u64 * 8 },
            Some(Len::Field { by, .. }) => {
                row::Span::ChosenWithin { on: row::On::of(on), by: row::By::of(by) }
            }
            Some(other) => {
                return Err(Error::Refused(format!(
                    "{owner}: switch `{field}` has window {other:?}. \
                     Use a fixed byte count or an earlier field"
                )));
            }
        };
        let prefix_row = prefix.map(|p| p.row_name(field));
        if let (Some(p), Some(name)) = (prefix, &prefix_row) {
            self.rows.push(p.row(name));
            self.rows.advance(Some(p.repr.bits()));
        }
        let mut row = Row::new(field, span).decoded_by(Some(choice));
        if let Segment::Switch { at: Some(at), .. } = seg {
            row = row.seek(at);
        }
        self.rows.push(row);

        // Inside its own impl, the catalogue is `Self`.
        let arms = if names_self(choice, owner) { quote!(Self) } else { quote!(#cty) };
        let ctx = self.ctx_of(&quote!(<#arms as #root::Choice>::Ctx), field, with, own)?;
        let (read_ctx, write_ctx) = match ctx {
            Some(c) => (c.decode, c.encode),
            None => (quote!(()), quote!(())),
        };
        let wide = quote!(#root::__private::value::Wide::wide);
        let disc = match on {
            Discriminant::Field(on) => self.env.number(owner, "#[switch]", on)?,
            Discriminant::BodyLength => match window {
                None => quote!(#wide(__r.remaining())),
                Some(Len::Bytes(n)) => {
                    let n = int_as(*n, "i64");
                    quote!(#n)
                }
                Some(_) => {
                    return Err(Error::Refused(format!(
                        "{owner}: switch `{field}` selects on the body length but takes its window from a field. \
                         Select on a field, or drop the window"
                    )));
                }
            },
        };
        let arm = quote!(__r.choice::<#arms>(#disc, __depth, #read_ctx)?);
        match window {
            None => self.parse_steps.extend(quote! { let #ident = #arm; }),
            Some(len) => {
                let bound = match prefix {
                    Some(p) => {
                        let n = p.read(field, root);
                        quote! { let __n = #n; }
                    }
                    None => self.window_len(len, "switch", field)?,
                };
                let stated = matches!(len, Len::Field { .. } | Len::Prefix { .. });
                let window = windowed(field, stated, quote! { let __e = #arm; });
                self.parse_steps.extend(quote! {
                    let #ident = {
                        #bound
                        #window
                        __e
                    };
                });
            }
        }
        let held = own.by_ref(field);
        let chosen = format_ident!("__chosen_{}", field);
        let filled = match window {
            Some(Len::Bytes(n)) => {
                let lit = int(*n);
                quote! { #root::EncodeError::agree(#field, #wide(out.since(#chosen).len()), #lit)?; }
            }
            _ => quote!(),
        };
        let Prelude { some, err, .. } = self.root.prelude();
        // The discriminant the fields state, which the arm must agree with unless encode writes
        // it from the arm.
        let mut agree = TokenStream::new();
        let stated = match on {
            Discriminant::Field(by) => {
                let selects =
                    |d: &Derived| matches!(d, Derived::Discriminant { of, .. } if of == field);
                if !self.writes(selects) {
                    let check = self.agree(own, field, quote!(__d), by)?;
                    agree.extend(quote! {
                        if let #some(__d) = #root::Choice::discriminant(#held) {
                            #check
                        }
                    });
                }
                let n = number(by, &|name, want| self.written(own, name, want), root)?;
                quote! {
                    let #some(__stated) = #n else {
                        return #err(#root::EncodeError::Inexact { field: #field, value: 0 });
                    };
                }
            }
            Discriminant::BodyLength => quote! { let __stated = #wide(out.since(#chosen).len()); },
        };
        if let Some(Len::Field { by, .. }) = window {
            let sizes = |d: &Derived| matches!(d, Derived::ArmLen { of, .. } if of == field);
            if !self.writes(sizes) {
                agree.extend(self.agree(own, field, quote!(out.since(#chosen).len()), by)?);
            }
        }
        let (reserve, stamp) = match prefix {
            Some(p) => p.reserve(field, root),
            None => (quote!(), quote!()),
        };
        let Segment::Switch { at, from, .. } = seg else { unreachable!("just matched") };
        let placed = match at {
            Some(at) => {
                let here = self.here_from(*from);
                self.stamp_or_agree(own, field, (SlotOf::Position, true), at, here, None)?
            }
            None => quote!(),
        };
        // A window is a stream of its own, which starts where the arm does.
        let stream = if window.is_some() { quote!(#chosen) } else { quote!(__stream) };
        self.byte_steps.extend(quote! {
            #placed
            #reserve
            let #chosen = out.len();
            #root::Choice::encode_in_stream(#held, out, #stream, #write_ctx)?;
            #stamp
            #filled
            #agree
            if #root::Choice::discriminant(#held).is_none() {
                #stated
                if <#arms as #root::Choice>::defines(__stated) {
                    return #err(#root::EncodeError::Claimed { field: #field, value: __stated });
                }
            }
        });

        match window {
            None if !last => item.checks.push(Check {
                field: String::from(field),
                tokens: bounded_check(owner, field, choice, "switch", root),
            }),
            Some(Len::Bytes(n)) => item.checks.push(Check {
                field: String::from(field),
                tokens: tiling_check(owner, field, choice, *n, root),
            }),
            _ => {}
        }
        Ok(())
    }
}
