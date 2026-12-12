//! A `layline-codegen` enum as a switch's selector: the emitted source compiles and selects.
//! `layline-lint-corpus` generates the source when it builds.

#![cfg(feature = "derive")]

use layline::{Message, ParseError};

use layline_lint_corpus::kind::*;

#[derive(Debug, Clone, PartialEq, Message)]
#[message(closed)]
enum Body {
    #[value(1)]
    Ping(u16),
    #[value(2)]
    Pong(u32),
}

#[derive(Debug, Clone, PartialEq, Message)]
struct Frame {
    #[codec(8)]
    kind: Kind,
    #[switch(kind)]
    body: Body,
}

#[test]
fn an_emitted_enum_selects_the_arm() {
    for (frame, wire) in [
        (Frame { kind: Kind::Ping, body: Body::Ping(0x0102) }, vec![1, 0x02, 0x01]),
        (Frame { kind: Kind::Pong, body: Body::Pong(7) }, vec![2, 7, 0, 0, 0]),
    ] {
        assert_eq!(frame.encode().unwrap(), wire, "{frame:?}");
        assert_eq!(Frame::decode(&wire), Ok((frame, wire.len())));
    }
}

#[test]
fn encode_states_the_selector_from_the_arm() {
    let frame = Frame { kind: Kind::Unknown(9), body: Body::Pong(7) };
    assert_eq!(frame.encode().unwrap()[0], 2);
}

#[test]
fn a_value_the_catalogue_does_not_name_is_refused() {
    assert!(matches!(Frame::decode(&[3, 0]), Err(ParseError::Malformed { .. })));
}
