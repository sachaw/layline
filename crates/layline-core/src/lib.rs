//! Runtime for layline.
//!
//! `no_std`, with no dependencies.
//!
//! - [`Layout`]: a fixed-size type, described by a [`FieldDef`](table::FieldDef) table.
//! - [`Message`]: a variable-length type, described by a [`SegmentDef`](table::SegmentDef) table.
//! - [`Reader`]: the cursor decode reads through.
//! - [`EncodeError`]: why an encode refused a value.
//! - [`Stated`]: a number the wire states about other fields, which encode writes.
//! - [`audit`]: prints those tables.
//! - [`frame`] (feature `frame`): stream framing.
//! - [`num`] (feature `num`): LEB128, VLQ, Exp-Golomb and reserved values.
//! - [`order`]: byte order as a type, for a message that reads its order from its holder.

#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]
#![forbid(unsafe_code)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod audit;
pub mod checksum;

#[cfg(feature = "frame")]
pub mod frame;
#[cfg(feature = "num")]
pub mod num;
pub mod order;
#[cfg(feature = "alloc")]
pub mod text;

mod bits;
mod bound;
mod buffer;
mod codec;
mod dispatch;
mod encode;
mod extent;
mod field;
mod int;
mod mask;
mod message;
mod reach;
mod reader;
mod row;
mod segment;
mod slot;
mod stated;
mod value;
mod var;
mod view;
mod word;

#[cfg(test)]
pub(crate) mod buf {
    use core::fmt;

    pub(crate) struct Buf([u8; 4096], usize);

    impl fmt::Write for Buf {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0[self.1..self.1 + s.len()].copy_from_slice(s.as_bytes());
            self.1 += s.len();
            Ok(())
        }
    }

    impl Buf {
        pub(crate) fn of(what: impl fmt::Display) -> Self {
            use fmt::Write;
            let mut b = Buf([0; 4096], 0);
            write!(b, "{what}").unwrap();
            b
        }

        pub(crate) fn text(&self) -> &str {
            core::str::from_utf8(&self.0[..self.1]).unwrap()
        }
    }
}

/// Table row types, and the `const fn`s that check them.
///
/// Rows borrow for `'a` rather than `'static`, so a code generator can build them from its own model.
pub mod table {
    pub use crate::field::{
        ConstDef, FieldDef, ParamDef, PositionDef, PositionUnit, RangeDef, TypeDef, check_layout,
        field_width, type_is,
    };
    pub use crate::segment::{
        ArmCover, ArmDef, By, CoverDef, CoverEdge, Discriminant, Presence, SegmentDef, Span, Start,
        arms_fit, fixed_bits,
    };
}

/// Items used by generated code.
///
/// Generated code names only `layline::__private::..` and `::core::..` paths, so a user's own
/// `Vec`, `String` or `Result` cannot shadow them.
#[doc(hidden)]
pub mod __private {
    pub use ::core;

    #[cfg(feature = "alloc")]
    pub use alloc::{boxed::Box, string::String, vec, vec::Vec};

    pub use crate::bound::{Nestable, WireFlag, fits_in_field};
    pub use crate::encode::{Buffered, Buffers, Encoded, Encodes};

    pub use crate::__layline_alloc as alloc_only;
    pub use crate::field::{Block, Decoded, Decodes, Fallibility, assert_layout};
    pub use crate::order::{Be, ByteOrder, Le};
    pub use crate::reach::{Link, Node, Unfrozen};

    /// The searches that work out a message's constants across the types it holds.
    pub mod reach {
        pub use crate::reach::{open_ended, refuses};
    }
    pub use crate::word::BitWord;

    /// The arithmetic of attribute expressions.
    pub mod value {
        pub use crate::value::*;
    }

    #[cfg(feature = "alloc")]
    pub use crate::text::{TextCodec, Utf8};

    /// Requires a `#[checksum(..)]` field's type to be the algorithm's [`Checksum::Output`].
    ///
    /// [`Checksum::Output`]: crate::Checksum::Output
    #[diagnostic::on_unimplemented(
        message = "a `{Self}` checksum does not fit a `{T}` field",
        label = "this field must be `<{Self} as layline::Checksum>::Output`",
        note = "a checksum field must have the algorithm's output type. \
                Change the field's type, or use an algorithm whose output is `{T}`"
    )]
    pub trait ChecksumFits<T>: crate::sealed::ChecksumFits {}

    #[diagnostic::do_not_recommend]
    impl<A> crate::sealed::ChecksumFits for A where A: crate::Checksum {}

    #[diagnostic::do_not_recommend]
    impl<A, T> ChecksumFits<T> for A where A: crate::Checksum<Output = T> {}

    /// Requirements on types a derive names but cannot see. Each is a call in a `const _`, so an
    /// unmet one is an error at the type, worded by the trait's `on_unimplemented`.
    pub mod must {
        /// `T` is a [`WireInt`](crate::WireInt).
        pub const fn wire_int<T: crate::WireInt>() {}

        /// The field at a place is a [`WireInt`](crate::WireInt).
        pub const fn wire_int_at<T: crate::WireInt>(_: &T) {}

        /// A place exists.
        pub const fn field_at<T>(_: &T) {}

        /// `T` is a [`VarCodec`](crate::VarCodec).
        pub const fn var_codec<T: crate::VarCodec>() {}

        /// `T` is a [`BitCodec`](crate::BitCodec) in the bit order `MSB`.
        pub const fn bit_codec<T: crate::BitCodec<MSB>, const MSB: bool>() {}

        /// `T` can be nested in a message.
        pub const fn nestable<T: super::Nestable>() {}

        /// The checksum `A` fits a field of type `T`.
        pub const fn checksum_fits<A: super::ChecksumFits<T>, T>() {}
    }
}

/// Its items with the `alloc` feature, and nothing without it, for generated code that returns
/// a vector.
#[cfg(feature = "alloc")]
#[doc(hidden)]
#[macro_export]
macro_rules! __layline_alloc {
    ($($item:tt)*) => { $($item)* };
}

/// Its items with the `alloc` feature, and nothing without it.
#[cfg(not(feature = "alloc"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __layline_alloc {
    ($($item:tt)*) => {};
}

/// Seals the bound traits so only the blanket impls exist.
mod sealed {
    pub trait Nestable {}
    pub trait ChecksumFits {}
    pub trait WireFlag {}
    pub trait CrcWord {}
    pub trait ByteOrder {}
    pub trait Ordered {}
}

pub use bits::{BitCodec, BitReader, BitWriter};
pub use bound::WireInt;
pub use buffer::{Buffer, Fixed, Mark, Overflow};
pub use checksum::Checksum;
pub use codec::{FieldCodec, Nonzero};
pub use dispatch::Dispatch;
pub use encode::EncodeError;
pub use extent::Extent;
pub use field::{Layout, LayoutError, Word};
pub use int::{I, U};
pub use message::{MAX_NESTING_DEPTH, ParseError};
pub use reader::{Reader, Window};
pub use segment::{Choice, Message, MessageRef};
pub use slot::Slot;
pub use stated::Stated;
pub use var::VarCodec;
pub use view::View;

#[cfg(feature = "alloc")]
pub use text::TextCodec;
