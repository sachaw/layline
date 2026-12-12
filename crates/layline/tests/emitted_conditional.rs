//! `if c { a } else { b }` from `layline-codegen`'s model: a DW-shaped packet whose marker bit or
//! payload type 127 selects the described bytes, and an arm whose count is words or bytes as a
//! parameter says. The emitted source compiles and round-trips.
//! `layline-lint-corpus` generates the source when it builds.

#![cfg(feature = "derive")]

use layline::{EncodeError, Message, Stated};

use layline_lint_corpus::conditional::*;

fn words(wide: bool, bytes: &[u8]) -> Packet {
    Packet {
        marker: false,
        pt: 1,
        wide,
        payload: Payload::Words { n: Stated::default(), bytes: bytes.to_vec() },
    }
}

#[test]
fn an_emitted_selector_over_two_fields_picks_the_arm() {
    for (packet, wire) in [
        (words(false, &[7, 8]), vec![0, 1, 0, 2, 7, 8]),
        (words(true, &[7, 8]), vec![0, 1, 1, 1, 7, 8]),
        (
            Packet { marker: true, pt: 1, wide: false, payload: Payload::Described(vec![1]) },
            vec![1, 1, 0, 1],
        ),
        (
            Packet { marker: false, pt: 127, wide: true, payload: Payload::Described(vec![]) },
            vec![0, 127, 1],
        ),
    ] {
        assert_eq!(packet.encode().unwrap(), wire, "{packet:?}");
        assert_eq!(Packet::decode(&wire), Ok((packet, wire.len())));
    }
}

#[test]
fn an_emitted_conditional_count_writes_its_field_or_refuses() {
    assert_eq!(words(true, &[7]).encode(), Err(EncodeError::Inexact { field: "n", value: 1 }));
    let marked = Packet { marker: true, ..words(false, &[]) };
    assert_eq!(
        marked.encode(),
        Err(EncodeError::Mismatch { field: "payload", value: 1, stated: 128 })
    );
}
