//! Framing from `layline-codegen`'s model: prefixes, presence flags and a `Stated` field emit
//! source that compiles, round-trips, and compares a decoded value equal to a built one.
//! `layline-lint-corpus` generates the source when it builds.

#![cfg(feature = "derive")]

use layline::{EncodeError, Message, Stated};

use layline_lint_corpus::framing::*;

#[test]
fn an_emitted_record_frames_its_fields_and_compares_equal_decoded() {
    let built = Record {
        n: Stated::default(),
        tag: 0x0102,
        flags: Stated::default(),
        a: None,
        b: Some(3),
        items: vec![7],
        name: "ab".into(),
        blob: vec![9, 9],
        note: None,
        path: Some(vec![5]),
    };
    let wire = built.encode().unwrap();
    assert_eq!(
        wire,
        [1, 0x01, 0x02, 0x02, 3, 0, 7, 2, b'a', b'b', 0, 2, 9, 9, 0, 1, 0, 1, 5],
        "n, tag, flags, b, items, name.len, name, blob.len, blob, note.present, path.present, \
         path.count, path",
    );
    let (decoded, used) = Record::decode(&wire).unwrap();
    assert_eq!((decoded.n.get(), used), (1, wire.len()));
    assert_eq!(decoded, built);

    let over = Record { blob: vec![0; 65], ..built };
    assert_eq!(over.encode(), Err(EncodeError::OverCap { field: "blob", len: 65, cap: 64 }));
}
