//! A self-delimiting value: a `VarCodec`, a nested message, or text.

use proc_macro2::{Literal, TokenStream};
use quote::{format_ident, quote};

use super::body::{Bind, Item, Own, Walk};
use super::cursor::moving;
use super::env::Env;
use super::eval::{argument, blamed};
use super::patch::{Target, derived_value, fits};
use super::prefix::Prefix;
use super::recursion::held_ty;
use super::table::{Row, deferred_type, span_of_kind};
use super::text::{text_codec, text_write};
use crate::model::Ty;
use crate::root::Prelude;
use crate::walk::tokens::{ident, int};
use crate::walk::{Derived, doc_attr, kind_ty, path};
use crate::{Error, Expr, Kind, Len, Root, Segment};

/// The `Message::Ctx` a use site builds, for decode and for encode.
///
/// Decode takes values already read. Encode takes them from the value being written.
pub(super) struct WithCtx {
    pub(super) decode: TokenStream,
    pub(super) encode: TokenStream,
}

/// A self-delimiting value read from the rest of the body, as an expression.
///
/// `what` names the value in errors.
pub(super) fn discovered_read(
    kind: &Kind,
    (what, owner): (&str, &str),
    ctx: Option<&WithCtx>,
    root: &Root,
) -> Result<TokenStream, Error> {
    let Prelude { boxed, .. } = root.prelude();
    match kind {
        Kind::Msg { ty, boxed: b, .. } => {
            let p = held_ty(ty, owner);
            let stated = ctx.map_or_else(|| quote!(()), |c| c.decode.clone());
            let read = quote!(__r.message::<#p>(__depth, #stated)?);
            Ok(if *b { quote!(#boxed::new(#read)) } else { read })
        }
        Kind::Var { ty } => {
            let p = path(ty);
            Ok(quote!(__r.var::<#p>(#what)?))
        }
        Kind::Text { len: Len::Until { terminator }, codec } => {
            let term = Literal::u8_unsuffixed(*terminator);
            let codec = text_codec(codec, root);
            Ok(quote!(__r.text_until::<#codec>(#term, #what)?))
        }
        Kind::Text { len: len @ Len::Prefix { .. }, codec } => {
            let n = Prefix::of_len(len).expect("a prefix length").read(what, root);
            let codec = text_codec(codec, root);
            Ok(quote! {
                {
                    let __len = #n;
                    __r.text::<#codec>(__len, #what)?
                }
            })
        }
        Kind::Text { len: Len::Bytes(n), codec } => {
            let lit = int(*n);
            let codec = text_codec(codec, root);
            Ok(quote!(__r.text_padded::<#codec>(#lit, #what)?))
        }
        Kind::Text { len, .. } => Err(Error::Refused(format!(
            "text element with length {len:?} does not delimit itself. \
             Use a fixed byte count or a terminator"
        ))),
        other => Err(Error::Refused(format!("unsupported collection element {other:?}"))),
    }
}

/// Decode a value segment into a local named after the field.
pub(super) fn value_read(
    env: &Env,
    owner: &str,
    field: &str,
    kind: &Kind,
    ctx: Option<&WithCtx>,
    root: &Root,
) -> Result<TokenStream, Error> {
    let ident = ident(field);
    match kind {
        Kind::Text { len: Len::Field { by, cap, .. }, codec } => {
            let codec = text_codec(codec, root);
            let n = env.size_n(owner, "#[len]", by, *cap)?;
            Ok(quote! {
                let #ident = {
                    #n
                    __r.text::<#codec>(__n, #field)?
                };
            })
        }
        Kind::Text { len: Len::Fill, codec } => {
            let codec = text_codec(codec, root);
            Ok(quote! { let #ident = __r.text::<#codec>(__r.remaining(), #field)?; })
        }
        Kind::Var { .. } => {
            let read = discovered_read(kind, (field, owner), ctx, root)?;
            let read = moving(&quote! { let __e = #read; }, field);
            Ok(quote! {
                let #ident = {
                    #read
                    __e
                };
            })
        }
        Kind::Msg { .. } | Kind::Text { .. } => {
            let read = discovered_read(kind, (field, owner), ctx, root)?;
            Ok(quote! { let #ident = #read; })
        }
        other => Err(Error::Refused(format!(
            "`{field}`: a value segment must be self-delimiting, and {other:?} has a fixed width"
        ))),
    }
}

/// Encode a derived `VarCodec` number.
fn value_write_derived(
    field: &str,
    kind: &Kind,
    d: &Derived,
    own: Own<'_>,
    root: &Root,
) -> Result<TokenStream, Error> {
    let Kind::Var { ty } = kind else {
        return Err(Error::Refused(format!(
            "`{field}`: this field's value is derived, but {kind:?} is not an integer. \
             Declare an integer"
        )));
    };
    let p = path(ty);
    let n = derived_value(d, own, field, root)?;
    let fits = fits(Target::Field(&quote!(#p), 0), &n, field, root);
    Ok(quote! {
        {
            #fits
            let __derived = <#p as #root::WireInt>::from_i64(#n);
            <#p as #root::VarCodec>::encode(&__derived, out)
                .map_err(|__error| __error.named(#field))?;
        }
    })
}

/// Encode a self-delimiting value, given by value as `held` and by reference as `by_ref`.
pub(super) fn value_write(
    (field, owner): (&str, &str),
    kind: &Kind,
    held: TokenStream,
    by_ref: TokenStream,
    ctx: Option<&WithCtx>,
    root: &Root,
) -> Result<TokenStream, Error> {
    match kind {
        Kind::Var { ty } => {
            let p = path(ty);
            Ok(quote! {
                <#p as #root::VarCodec>::encode(#by_ref, out)
                    .map_err(|__error| __error.named(#field))?;
            })
        }
        Kind::Msg { ty, .. } => {
            // `&Box<T>` coerces to `&T`.
            let p = held_ty(ty, owner);
            let stated = match ctx {
                Some(WithCtx { encode, .. }) => quote!(#encode),
                None => quote!(()),
            };
            Ok(quote! {
                <#p as #root::Message>::encode_in_stream(#by_ref, out, __stream, #stated)?;
            })
        }
        Kind::Text { len, codec } => Ok(text_write((field, held), len, codec, root)),
        other => Err(Error::Refused(format!(
            "`{field}`: a value segment must be self-delimiting, and {other:?} has a fixed width"
        ))),
    }
}

impl Walk<'_> {
    /// The context passed to a nested message, or `None` if it takes no parameters.
    ///
    /// Each `#[with]` value is an expression over this body's parameters and earlier fields.
    /// `field` holds the message, and is what a refusal names.
    pub(super) fn with_ctx(
        &self,
        kind: &Kind,
        field: &str,
        own: Own<'_>,
    ) -> Result<Option<WithCtx>, Error> {
        let Kind::Msg { ty, with, .. } = kind else { return Ok(None) };
        let p = held_ty(ty, self.owner);
        let root = self.root;
        self.ctx_of(&quote!(<#p as #root::Message>::Ctx), field, with, own)
    }

    /// The context `with` builds for the `Ctx` type `ctx`, or `None` when it passes nothing.
    ///
    /// A bare name passes the value at its own type. Any other expression is evaluated in `i64`,
    /// and passed at the parameter's type: decode refuses a value it has not, or the parameter
    /// cannot hold, with `Malformed`, and encode with `Inexact` or `Unfit`, naming `field`.
    pub(super) fn ctx_of(
        &self,
        ctx: &TokenStream,
        field: &str,
        with: &[Expr],
        own: Own<'_>,
    ) -> Result<Option<WithCtx>, Error> {
        if with.is_empty() {
            return Ok(None);
        }
        let (root, owner) = (self.root, self.owner);
        let mut read = Vec::new();
        for arg in with {
            // A real passes as the parameter's real type, which may be narrower.
            let bare = arg.as_name().filter(|n| self.env.ty(n) != Some(Ty::Real));
            let Some(name) = bare else {
                let look = |name: &str, want| self.env.read(owner, "#[with]", name, want);
                let (value, ty) = argument(arg, &look, root)?;
                let blamed = blamed(arg, field);
                let value = match ty {
                    Ty::Int => quote!(#root::__private::value::narrow(#value)),
                    Ty::Bool => value,
                    Ty::Real => quote!(#root::__private::value::real::narrow(#value)),
                };
                read.push(quote!(__r.need(#value, #blamed)?));
                continue;
            };
            if self.is_param(name) {
                let id = ident(name);
                read.push(quote!(__ctx.#id));
                continue;
            }
            let Some((access, _)) = self.env.argument(name) else {
                return Err(Error::Refused(format!(
                    "{owner}: `#[with({name})]`: `{name}` is not an earlier integer or `bool` \
                     field, a field of an earlier nested layout, or a parameter. Name one of those"
                )));
            };
            read.push(access);
        }
        let held = self.ctx_encode(ctx, field, with, own)?;
        Ok(Some(WithCtx { decode: quote!(#ctx::new(#(#read),*)), encode: held }))
    }

    /// The context `with` builds for encode, from the value as encode writes it: a parameter
    /// from this body's context, a written field as encode writes it, and any other field as the
    /// value holds it. Encode reads each value and writes none back.
    pub(super) fn ctx_encode(
        &self,
        ctx: &TokenStream,
        field: &str,
        with: &[Expr],
        own: Own<'_>,
    ) -> Result<TokenStream, Error> {
        let root = self.root;
        let mut held = Vec::new();
        for arg in with {
            let bare = arg.as_name().filter(|n| self.env.ty(n) != Some(Ty::Real));
            let Some(name) = bare else {
                let look = |name: &str, want| self.written(own, name, want);
                let (value, ty) = argument(arg, &look, root)?;
                held.push(match ty {
                    Ty::Int => quote!(#root::EncodeError::passed(#field, #value)?),
                    Ty::Bool => quote! {
                        #value.ok_or(#root::EncodeError::Inexact { field: #field, value: 0 })?
                    },
                    Ty::Real => quote! {
                        #root::__private::value::real::narrow(#value)
                            .ok_or(#root::EncodeError::Inexact { field: #field, value: 0 })?
                    },
                });
                continue;
            };
            if self.is_param(name) {
                let id = ident(name);
                held.push(quote!(__ctx.#id));
                continue;
            }
            // A derived field passes the number encode writes, a framing field only that.
            if self.derived.iter().any(|(f, _)| f == name) {
                let (value, ty) = self.written(own, name, Ty::Int)?;
                held.push(match ty {
                    Ty::Bool | Ty::Real => value,
                    Ty::Int => quote!(#root::WireInt::from_i64(#value)),
                });
                continue;
            }
            held.push(match self.env.argument(name) {
                Some((_, true)) => {
                    let flag = own.by_ref(name);
                    quote!(#root::__private::WireFlag::to_flag(#flag))
                }
                _ => own.value(name),
            });
        }
        Ok(quote!(#ctx::new(#(#held),*)))
    }

    pub(super) fn value(
        &mut self,
        item: &mut Item<'_>,
        own: Own<'_>,
        seg: &Segment,
        last: bool,
    ) -> Result<(), Error> {
        let Segment::Value { name: field, kind, doc, .. } = seg else {
            unreachable!("just matched")
        };
        let ident = ident(field);
        let ty = kind_ty(kind, self.root);
        item.hold(super::refuse::held_refusal(kind, self.owner, self.root));
        let d = doc_attr(doc);
        self.public_fields.extend(quote! { #d pub #ident: #ty, });
        self.binds.push(Bind { name: ident.clone(), ty, value: quote!(#ident), within: None });
        if let Kind::Text { len, .. } = kind
            && let Some(p) = Prefix::of_len(len)
        {
            let name = p.row_name(field);
            self.rows.push(p.row(&name));
            self.rows.advance(Some(p.repr.bits()));
        }
        self.rows.push(Row::new(field, span_of_kind(kind, field)).decoded_by(deferred_type(kind)));
        let ctx = self.with_ctx(kind, field, own)?;
        self.parse_steps.extend(value_read(
            &self.env,
            self.owner,
            field,
            kind,
            ctx.as_ref(),
            self.root,
        )?);
        let write = match self.derived.iter().find(|(df, _)| df == field) {
            Some((_, d)) => value_write_derived(field, kind, d, own, self.root)?,
            None => value_write(
                (field, self.owner),
                kind,
                own.get(field),
                own.by_ref(field),
                ctx.as_ref(),
                self.root,
            )?,
        };
        // Text whose length encode does not write: encode checks the text against it.
        let write = match kind {
            Kind::Text { len: Len::Field { by, .. }, .. }
                if !self.writes(|d| matches!(d, Derived::TextLen { of, .. } if of == field)) =>
            {
                let start = format_ident!("__start_{}", field);
                let check = self.agree(own, field, quote!(out.since(#start).len()), by)?;
                quote! {
                    let #start = out.len();
                    #write
                    #check
                }
            }
            _ => write,
        };
        self.byte_steps.extend(write);
        self.held_message(item, field, kind, last)?;
        if kind.is_integer() {
            self.env.bind(field, quote!(#ident));
        }
        Ok(())
    }
}
