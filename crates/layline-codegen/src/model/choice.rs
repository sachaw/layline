//! Choices: the arms a switch selects between.

use alloc::string::String;
use alloc::vec::Vec;

use super::Derive;

use super::{Endian, Expr, Param, Segment};

/// What a switch selects on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Discriminant {
    /// The value of an expression over earlier fields and parameters, such as `kind` or
    /// `kind & 0x0f`.
    ///
    /// If it is invertible in the one field it reads, encode writes that field from the arm.
    /// Otherwise encode checks the arm against it.
    Field(Expr),
    /// The number of bytes left in the body.
    BodyLength,
}

/// One arm of a switch.
///
/// An arm's fields can refer to each other and to the choice's [`needs`](ChoiceDef::needs).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Arm {
    /// The discriminant value that selects this arm.
    pub value: u64,
    /// The arm's segments, in wire order.
    pub body: Vec<Segment>,
    /// The variant name.
    pub name: String,
    /// Documentation.
    pub doc: Option<String>,
    /// The fields the variant holds in a `Box`, which is inside the `Option` of an optional
    /// field. `emit` sets it itself: it boxes a value too large for an arm to hold inline.
    pub boxed: Vec<String>,
}

impl Arm {
    /// An undocumented arm.
    #[must_use]
    pub fn new(value: u64, name: &str, body: Vec<Segment>) -> Self {
        Self { value, body, name: String::from(name), doc: None, boxed: Vec::new() }
    }

    /// Sets the documentation.
    #[must_use]
    pub fn with_doc(self, doc: &str) -> Self {
        Self { doc: Some(String::from(doc)), ..self }
    }

    /// Whether the arm reads to the end of its input.
    #[must_use]
    pub fn open_ended(&self) -> bool {
        self.body.iter().any(Segment::open_ended)
    }
}

/// The arms of a [`Segment::Switch`].
///
/// With a fallback [`other`](Self::other) variant, an unmatched value keeps its bytes: the rest of
/// the body, or [`other_bytes`](Self::other_bytes) of them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChoiceDef {
    /// The type name.
    pub name: String,
    /// Byte order of the arms' fields.
    pub endian: Endian,
    /// The arms, in declaration order.
    pub arms: Vec<Arm>,
    /// The fallback variant for an unmatched value. `None` makes it a decode error.
    pub other: Option<String>,
    /// The fallback's size in bytes, when the choice is a union.
    ///
    /// `None` takes the rest of the body, so no field can follow the switch.
    pub other_bytes: Option<usize>,
    /// Whether the fallback holds its bytes in a `Box`, as [`Arm::boxed`] is set.
    pub other_boxed: bool,
    /// Documentation.
    pub doc: Option<String>,
    /// Derives for this choice, written after the module's.
    pub derives: Vec<Derive>,
    /// The deepest the choice decodes, as `Choice::MAX_DEPTH`. `None` is
    /// `layline::MAX_NESTING_DEPTH`.
    pub depth: Option<u32>,
    /// The parameters, which generate a `<Name>Ctx` struct used as `Choice::Ctx`.
    ///
    /// The holder passes them with [`Segment::Switch::with`], and an arm reads them as it would
    /// a field: in an expression, or passed on to a message it holds with
    /// [`Kind::Msg::with`](crate::Kind::Msg). So an arm can take the holder's length, or its
    /// mask, count and byte order.
    pub needs: Vec<Param>,
    /// The `bool` [parameter](Self::needs) that picks the byte order of the arms' own fields:
    /// big-endian when `true`, as [`MessageDef::endian_from`](crate::MessageDef::endian_from).
    pub endian_from: Option<String>,
}

impl ChoiceDef {
    /// A little-endian choice with no fallback.
    #[must_use]
    pub fn new(name: &str, arms: Vec<Arm>) -> Self {
        Self {
            name: String::from(name),
            endian: Endian::Le,
            arms,
            other: None,
            other_bytes: None,
            other_boxed: false,
            doc: None,
            derives: Vec::new(),
            depth: None,
            needs: Vec::new(),
            endian_from: None,
        }
    }

    /// Sets the parameters.
    #[must_use]
    pub fn with_needs(self, needs: Vec<Param>) -> Self {
        Self { needs, ..self }
    }

    /// Picks the arms' byte order from the `bool` parameter `param`: big-endian when `true`.
    #[must_use]
    pub fn with_endian_from(self, param: &str) -> Self {
        Self { endian_from: Some(String::from(param)), ..self }
    }

    /// Sets the deepest the choice decodes, as `Choice::MAX_DEPTH`.
    #[must_use]
    pub fn with_depth(self, depth: u32) -> Self {
        Self { depth: Some(depth), ..self }
    }

    /// Sets the derives written on this choice, after the module's.
    #[must_use]
    pub fn with_derives(self, derives: Vec<Derive>) -> Self {
        Self { derives, ..self }
    }

    /// Sets the byte order.
    #[must_use]
    pub fn with_endian(self, endian: Endian) -> Self {
        Self { endian, ..self }
    }

    /// Adds a fallback variant that keeps an unmatched value's bytes.
    #[must_use]
    pub fn with_other(self, other: &str) -> Self {
        Self { other: Some(String::from(other)), ..self }
    }

    /// Makes the choice a union of `bytes` bytes.
    ///
    /// Every arm must fill exactly that size, and a field can follow the switch.
    #[must_use]
    pub fn with_other_bytes(self, bytes: usize) -> Self {
        Self { other_bytes: Some(bytes), ..self }
    }

    /// Sets the documentation.
    #[must_use]
    pub fn with_doc(self, doc: &str) -> Self {
        Self { doc: Some(String::from(doc)), ..self }
    }

    /// Whether the choice reads to the end of the body.
    ///
    /// True when any arm does, or when the fallback has no fixed size.
    #[must_use]
    pub fn open_ended(&self) -> bool {
        (self.other.is_some() && self.other_bytes.is_none())
            || self.arms.iter().any(Arm::open_ended)
    }
}
