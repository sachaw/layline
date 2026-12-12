//! A package shaped as RTP is (RFC 3550): a packed first word whose fields count and gate what
//! follows, and a header extension in a module of its own.

use layline_codegen::emit::{Caps, Extern, Module, Package};
use layline_codegen::{
    Arm, BitOrder, ChoiceDef, Collection, Container, Count, Discriminant, Endian, Expr, Field,
    Item, Kind, LayoutDef, Len, MessageDef, Presence, Scalar, Segment,
};

fn u(bits: u64) -> Kind {
    Kind::Scalar(Scalar::U(bits))
}

fn parse(e: &str) -> Expr {
    Expr::parse(e).expect("an expression")
}

fn bytes(name: &str) -> Segment {
    Segment::repeat(name, u(8), Count::Fill { cap: None }, None, Collection::Vec)
}

fn packet() -> Module {
    let bits = LayoutDef::new(
        "RtpBits",
        Container::word(16, Endian::Be, BitOrder::Msb),
        vec![
            Field::new("version", u(2)),
            Field::new("padding", Kind::Scalar(Scalar::Bool)),
            Field::new("extension", Kind::Scalar(Scalar::Bool)),
            Field::new("csrc_count", u(4)),
            Field::new("marker", Kind::Scalar(Scalar::Bool)),
            Field::new("payload_type", u(7)),
        ],
    );
    let packet = MessageDef::new(
        "RtpPacket",
        vec![
            Segment::block(vec![
                Field::new("bits", Kind::Nested { ty: "RtpBits".into(), bytes: 2 }),
                Field::new("sequence", u(16)),
                Field::new("timestamp", u(32)),
                Field::new("ssrc", u(32)),
            ]),
            Segment::repeat(
                "csrc",
                u(32),
                Count::Field { by: Expr::name("bits.csrc_count"), cap: None },
                None,
                Collection::Vec,
            ),
            Segment::opt(
                Presence::when(Expr::name("bits.extension")),
                Field::new(
                    "header_extension",
                    Kind::Msg {
                        ty: "super::rtp_ext::HeaderExtension".into(),
                        boxed: false,
                        with: Vec::new(),
                    },
                ),
            ),
            bytes("payload"),
        ],
    )
    .with_endian(Endian::Be);
    Module::new(vec![Item::Layout(bits), Item::Message(packet)])
}

fn ext() -> Module {
    let held = |ty: &str| Kind::Msg { ty: ty.into(), boxed: false, with: Vec::new() };
    let wide = MessageDef::new(
        "Geolocation",
        vec![Segment::block(vec![
            Field::new("latitude", Kind::Scalar(Scalar::F64)),
            Field::new("longitude", Kind::Scalar(Scalar::F64)),
            Field::new("altitude", Kind::Scalar(Scalar::F64)),
            Field::new("epoch", u(64)),
            Field::new("flags", u(64)),
        ])],
    )
    .with_endian(Endian::Be);
    let body = ChoiceDef::new(
        "ExtensionBody",
        vec![
            Arm::new(1, "Sequence", vec![Segment::block(vec![Field::new("extended", u(32))])]),
            Arm::new(2, "Geolocation", vec![Segment::value("value", held("Geolocation"))]),
            Arm::new(3, "Marker", vec![Segment::value("value", held("crate::derived::Marker"))]),
            Arm::new(4, "Empty", Vec::new()),
            Arm::new(5, "Ignored", Vec::new()),
        ],
    )
    .with_endian(Endian::Be)
    .with_other("Unknown");
    let extension = MessageDef::new(
        "HeaderExtension",
        vec![
            Segment::block(vec![Field::new("profile", u(16)), Field::new("words", u(16))]),
            Segment::switch(
                "body",
                Discriminant::Field(Expr::name("profile")),
                "ExtensionBody",
                Some(Len::Field { by: parse("words * 4"), cap: None, align: None }),
            ),
        ],
    )
    .with_endian(Endian::Be);
    Module::new(vec![Item::Message(extension), Item::Choice(body), Item::Message(wide)])
}

pub fn package() -> Package {
    Package::new(vec![("rtp_packet".into(), packet()), ("rtp_ext".into(), ext())]).with_externs(
        vec![
            Extern::new("crate::derived::Marker").with_caps(Caps::ALL.owned()).with_inline_bytes(8),
        ],
    )
}
