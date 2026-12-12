//! Context into a switch's arms, from `layline-codegen`'s model: a DW-shaped packet whose
//! payload type picks an element run that needs the header's mask, count and byte order, and an
//! inline arm that reads them itself. The emitted source compiles and round-trips.
//! `layline-lint-corpus` generates the source when it builds.

#![cfg(feature = "derive")]

use layline::Message;

use layline_lint_corpus::context::*;

#[test]
fn an_emitted_packet_passes_its_header_to_the_arm() {
    for big_endian in [false, true] {
        let packet = Packet {
            payload_type: 1,
            mask: 0x01,
            num_elements: 2,
            big_endian,
            payload: Payload::Pdw(Pdws {
                elements: vec![Pdw { toa: Some(7), pw: None }, Pdw { toa: Some(-1), pw: None }],
            }),
        };
        let wire = packet.encode().unwrap();
        assert_eq!(wire.len(), 8 + 16);
        let seven = if big_endian { 7i64.to_be_bytes() } else { 7i64.to_le_bytes() };
        assert_eq!(&wire[8..16], seven);
        assert_eq!(Packet::decode(&wire).unwrap(), (packet, wire.len()));
    }
}

#[test]
fn an_inline_arm_reads_the_parameters_itself() {
    let packet = Packet {
        payload_type: 3,
        mask: 0x01,
        num_elements: 0,
        big_endian: true,
        payload: Payload::Tagged { tag: 0x0102, extra: Some(0x0A0B_0C0D) },
    };
    let wire = packet.encode().unwrap();
    assert_eq!(&wire[8..], [1, 2, 0x0A, 0x0B, 0x0C, 0x0D]);
    assert_eq!(Packet::decode(&wire).unwrap(), (packet, wire.len()));
}
