//! An object that holds itself, from `layline-codegen`'s model, as OpenWire's does: the
//! emitted source compiles, its constants are searched across the cycle, and `depth` bounds it.
//! `layline-lint-corpus` generates the source when it builds.

#![cfg(feature = "derive")]

use layline::{Message, ParseError, Stated};

use layline_lint_corpus::nested::*;

fn object(body: Body) -> Nested {
    Nested { object: Some(Box::new(Object { kind: Stated::default(), body })) }
}

fn chain(levels: usize) -> Nested {
    (0..levels).fold(object(Body::ConnectionId(9)), |below, _| {
        object(Body::MessageId(Box::new(MessageId {
            path: NullArray { items: None },
            producer_id: below,
        })))
    })
}

#[test]
fn an_emitted_object_that_holds_itself_round_trips() {
    const _: () = assert!(!<Object as Message>::OPEN_ENDED && !<Nested as Message>::OPEN_ENDED);
    assert_eq!(<Object as Message>::MAX_DEPTH, 16);
    let id = object(Body::MessageId(Box::new(MessageId {
        path: NullArray { items: Some(vec![Nested { object: None }]) },
        producer_id: object(Body::ConnectionId(-1)),
    })));
    let wire = id.encode().unwrap();
    #[rustfmt::skip]
    assert_eq!(wire, [
        1, 110,                 // present, a MessageId
        1, 0, 1, 0,             // path: present, one, null
        1, 120, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ]);
    assert_eq!(Nested::decode(&wire).unwrap(), (id, wire.len()));
}

#[test]
fn an_emitted_chain_past_its_depth_is_refused() {
    let wire = chain(5).encode().unwrap();
    assert!(Nested::decode(&wire).is_ok());
    let wire = chain(6).encode().unwrap();
    assert_eq!(Nested::decode(&wire), Err(ParseError::TooDeep { limit: 16 }));
}
