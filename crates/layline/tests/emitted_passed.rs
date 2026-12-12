//! `#[with]` values that are expressions, from `layline-codegen`'s model: Kaitai's
//! `compound_ext((extension_len - 1) - len)` passes a computed count to a nested message, and a
//! switch passes a scaled length and a tested bit to its arm. The emitted source compiles and
//! round-trips. `layline-lint-corpus` generates the source when it builds.

#![cfg(feature = "derive")]

use layline::{EncodeError, Message, ParseError};

use layline_lint_corpus::passed::*;

fn extension(extension_len: u8, len: u8, items: &[u8]) -> Extension {
    Extension { extension_len, len, compound: Compound { items: items.to_vec() } }
}

#[test]
fn an_emitted_holder_passes_a_computed_count() {
    let ext = extension(5, 2, &[7, 8]);
    let wire = ext.encode().unwrap();
    assert_eq!(wire, [5, 2, 7, 8]);
    assert_eq!(Extension::decode(&wire), Ok((ext, 4)));
    assert_eq!(
        extension(5, 1, &[7, 8]).encode(),
        Err(EncodeError::Mismatch { field: "items", value: 2, stated: 3 })
    );
    assert_eq!(
        extension(1, 1, &[]).encode(),
        Err(EncodeError::Unfit { field: "compound", value: -1, bits: 0 })
    );
    assert_eq!(
        Extension::decode(&[1, 1]),
        Err(ParseError::Malformed { field: "extension_len", at: 2 })
    );
}

#[test]
fn an_emitted_switch_passes_a_scaled_length_and_a_tested_bit() {
    for (flags, one) in [(0x80, [0x00, 0x01]), (0x00, [0x01, 0x00])] {
        let frame =
            Frame { kind: 1, flags, words: 1, body: Body::Samples(Samples { items: vec![1, 2] }) };
        let wire = frame.encode().unwrap();
        assert_eq!(wire[3..5], one);
        assert_eq!(Frame::decode(&wire), Ok((frame, wire.len())));
    }
}
