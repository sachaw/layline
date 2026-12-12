//! Checks on emitted source, and on the model and the derive agreeing about a layout.
//!
//! There are no snapshots. Each test checks one property of the output.

#![cfg(feature = "emit")]

use layline_codegen::__derive::field_rows;
use layline_codegen::Derive;
use layline_codegen::emit::{Module, generate};
use layline_codegen::{
    BitOrder, Container, Endian, Field, Item, Kind, LayoutDef, Position, Scalar,
};

/// The payload the catalogues of these tests hold.
fn ping() -> Item {
    Item::Layout(LayoutDef::new(
        "Ping",
        Container::Bytes { bytes: 2, endian: Endian::Le },
        vec![Field::new("seq", Kind::Scalar(Scalar::U(16)))],
    ))
}

#[test]
fn a_word_container_emits_as_one_extent() {
    let module = Module::new(vec![Item::Layout(LayoutDef::new(
        "Status",
        Container::word(16, Endian::Be, BitOrder::Msb),
        vec![
            Field::new("version", Kind::Scalar(Scalar::U(4))).with_position(Position::bit(0)),
            Field::new("kind", Kind::Scalar(Scalar::U(8))).with_position(Position::bit(4)),
            Field::new("spare", Kind::Scalar(Scalar::U(4))).with_position(Position::bit(12)),
        ],
    ))]);

    let emitted = generate(&module).expect("the specification emits").source;
    assert!(
        emitted.contains("#[layout(bits = 16, endian = be, order = msb)]"),
        "one 16-bit container, not a run of words:\n{emitted}"
    );
}

/// Declares one layout as a model and as a `#[derive(Layout)]` type, then compares the field tables.
#[test]
fn the_published_rows_are_where_the_derive_puts_a_prefixed_layout() {
    use layline::Layout;

    #[derive(Debug, Clone, PartialEq, layline::Layout)]
    #[layout(bits = 72, prefix = 7)]
    struct Prefixed {
        #[bits(7)]
        channel_original: u8,
        #[bits(7)]
        relay_delay_2: u8,
        #[bits(51)]
        spare: u64,
    }

    let model = LayoutDef::new(
        "Prefixed",
        Container::Word {
            bits: 72,
            prefix: 7,
            prefix_value: None,
            endian: Endian::Le,
            order: BitOrder::Lsb,
        },
        vec![
            Field::new("channel_original", Kind::Scalar(Scalar::U(7))),
            Field::new("relay_delay_2", Kind::Scalar(Scalar::U(7))),
            Field::new("spare", Kind::Scalar(Scalar::U(51))),
        ],
    );
    layline_codegen::validate(&layline_codegen::Item::Layout(model.clone()))
        .expect("the fields fill the bits after the prefix");

    let host: Vec<(String, u64, u32)> = field_rows(&model.fields, &model.container)
        .into_iter()
        .map(|r| (r.name, r.extent.start(), r.extent.width()))
        .collect();
    let compiled: Vec<(String, u64, u32)> = Prefixed::FIELDS
        .iter()
        .map(|f| (f.name.to_string(), f.extent.start(), f.extent.width()))
        .collect();
    assert_eq!(host, compiled, "the model and the derive disagree");
}

/// A derive behind a `cfg` reaches generated code without making the dependency required.
#[test]
fn a_gated_derive_is_one_cfg_attr_per_predicate() {
    let module = Module::new(vec![Item::Layout(LayoutDef::new(
        "Head",
        Container::Bytes { bytes: 2, endian: Endian::Be },
        vec![Field::new("len", Kind::Scalar(Scalar::U(16)))],
    ))])
    .with_derives(vec![
        "Copy".into(),
        Derive::new("serde::Serialize").with_cfg("feature = \"serde\""),
        Derive::new("serde::Deserialize").with_cfg("feature = \"serde\""),
        Derive::new("arbitrary::Arbitrary").with_cfg("test"),
    ]);

    let emitted = generate(&module).expect("the module emits").source;
    assert!(emitted.contains("#[derive(Debug, Clone, PartialEq, Eq, Copy)]"), "{emitted}");
    assert!(
        emitted.contains(
            "#[cfg_attr(feature = \"serde\", derive(serde::Serialize, serde::Deserialize))]"
        ),
        "the two serde derives share one attribute:\n{emitted}"
    );
    assert!(emitted.contains("#[cfg_attr(test, derive(arbitrary::Arbitrary))]"), "{emitted}");
}

/// An enum takes the derives it is given and no others, as a layout does.
#[test]
fn an_enum_derives_only_what_it_is_given() {
    use layline_codegen::{EnumDef, Variant};

    let catalogue = EnumDef::new("Mode", Scalar::U(2), vec![Variant::new(0, "Idle")])
        .with_other("Unlisted")
        .with_derives(vec!["Copy".into(), "Eq".into()]);
    let emitted = generate(&Module::new(vec![Item::Enum(catalogue)])).expect("emits").source;
    assert!(emitted.contains("#[derive(Debug, Clone, PartialEq, Copy, Eq)]"), "{emitted}");
    assert_eq!(emitted.matches("Copy").count(), 1, "one derive, not two:\n{emitted}");
}

/// A module holding both kinds states `Copy` once, and both items take it.
#[test]
fn an_item_adds_its_own_derives_to_the_modules() {
    use layline_codegen::{EnumDef, Variant};

    let catalogue = EnumDef::new("Mode", Scalar::U(2), vec![Variant::new(0, "Idle")])
        .with_other("Unlisted")
        .with_default("Idle")
        .with_derives(vec!["Default".into()]);
    let layout = LayoutDef::new(
        "Head",
        Container::Bytes { bytes: 2, endian: Endian::Be },
        vec![Field::new("len", Kind::Scalar(Scalar::U(16)))],
    )
    .with_doc("The header, from figure 30.");

    let module = Module::new(vec![Item::Enum(catalogue), Item::Layout(layout)])
        .with_derives(vec!["Copy".into(), "Eq".into()]);
    let emitted = generate(&module).expect("emits").source;

    assert!(emitted.contains("#[derive(Debug, Clone, PartialEq, Copy, Eq, Default)]"), "{emitted}");
    assert!(emitted.contains("#[default]"), "the default variant is marked:\n{emitted}");
    assert!(emitted.contains("/// The header, from figure 30."), "{emitted}");
    assert!(
        emitted.contains("#[derive(Debug, Clone, PartialEq, Copy, Eq)]"),
        "the layout takes the module's derives alone:\n{emitted}"
    );
}

#[test]
fn a_default_variant_and_a_default_derive_have_to_agree() {
    use layline_codegen::{Derive, EnumDef, Error, Variant};

    let catalogue =
        || EnumDef::new("Mode", Scalar::U(2), vec![Variant::new(0, "Idle")]).with_other("Unlisted");
    let emit = |e: EnumDef, derives: Vec<Derive>| {
        generate(&Module::new(vec![Item::Enum(e)]).with_derives(derives))
    };

    let Err(Error::Invalid(_, why)) = emit(catalogue().with_default("Idle"), Vec::new()) else {
        panic!("a default variant with nothing deriving `Default` must be refused");
    };
    assert!(format!("{why:?}").contains("Add an ungated `Default`"), "{why:?}");

    let Err(Error::Invalid(_, why)) = emit(catalogue(), vec!["Default".into()]) else {
        panic!("deriving `Default` with no default variant must be refused");
    };
    assert!(format!("{why:?}").contains("with_default"), "{why:?}");

    let gated = vec![Derive::new("Default").with_cfg("feature = \"x\"")];
    let Err(Error::Invalid(_, why)) = emit(catalogue().with_default("Idle"), gated) else {
        panic!("a gated `Default` leaves `#[default]` without a derive when the cfg is off");
    };
    assert!(format!("{why:?}").contains("ungated"), "{why:?}");

    emit(catalogue().with_default("Idle"), vec!["Default".into()]).expect("agreeing is accepted");
}

/// A catalogue states where its id sits, and what keeps an unknown body.
#[test]
fn a_dispatch_states_its_prefix_and_its_fallback_body() {
    use layline_codegen::{DispatchArm, DispatchDef};

    let arms = vec![DispatchArm::new(0b101, "Ping", "Ping")];
    let plain = DispatchDef::new("Frame", Scalar::U(8), arms.clone());
    let emitted =
        generate(&Module::new(vec![Item::Dispatch(plain), ping()])).expect("emits").source;
    assert!(emitted.contains("#[dispatch(id = u8)]"), "{emitted}");
    assert!(emitted.contains("body: Vec<u8>"), "the default keeps allocating:\n{emitted}");

    let stated = DispatchDef::new("Frame", Scalar::U(8), arms)
        .with_prefix(7)
        .with_other_body("UnknownCwBody");
    let emitted =
        generate(&Module::new(vec![Item::Dispatch(stated), ping()])).expect("emits").source;
    assert!(emitted.contains("#[dispatch(id = u8, prefix = 7)]"), "{emitted}");
    assert!(emitted.contains("body: UnknownCwBody"), "{emitted}");
    assert!(!emitted.contains("Vec<u8>"), "nothing is left of the default:\n{emitted}");
    assert!(
        !emitted.contains("__private"),
        "a catalogue that keeps its body without allocating needs no prelude:\n{emitted}"
    );
}

#[test]
fn a_fallback_body_has_to_be_a_type_path() {
    use layline_codegen::{DispatchArm, DispatchDef, Error};

    let d = DispatchDef::new("Frame", Scalar::U(8), vec![DispatchArm::new(1, "Ping", "Ping")])
        .with_other_body("not a type!!");
    let Err(Error::Invalid(_, why)) = generate(&Module::new(vec![Item::Dispatch(d), ping()]))
    else {
        panic!("a fallback body that is not a type path must be refused");
    };
    assert!(format!("{why:?}").contains("not a Rust type path"), "{why:?}");
}

/// A field the type keeps in step with something else is not the caller's to set.
#[test]
fn a_field_states_its_own_visibility() {
    let layout = LayoutDef::new(
        "J12_5I",
        Container::word(16, Endian::Be, BitOrder::Msb),
        vec![
            Field::new("label", Kind::Scalar(Scalar::U(5))).with_visibility("pub(crate)"),
            Field::new("sublabel", Kind::Scalar(Scalar::U(3))).with_visibility(""),
            Field::new("track_number", Kind::Scalar(Scalar::U(8))),
        ],
    );
    let emitted = generate(&Module::new(vec![Item::Layout(layout)])).expect("emits").source;
    assert!(emitted.contains("pub(crate) label: u8"), "{emitted}");
    assert!(emitted.contains("sublabel: u8"), "{emitted}");
    assert!(!emitted.contains("pub sublabel"), "an empty visibility is private:\n{emitted}");
    assert!(emitted.contains("pub track_number: u8"), "the default is unchanged:\n{emitted}");
}

#[test]
fn a_visibility_has_to_be_one_rust_writes() {
    use layline_codegen::Error;

    let layout = LayoutDef::new(
        "Head",
        Container::Bytes { bytes: 1, endian: Endian::Be },
        vec![Field::new("a", Kind::Scalar(Scalar::U(8))).with_visibility("publicish")],
    );
    let Err(Error::Invalid(_, why)) = generate(&Module::new(vec![Item::Layout(layout)])) else {
        panic!("a visibility Rust cannot write must be refused");
    };
    assert!(format!("{why:?}").contains("not a Rust visibility"), "{why:?}");
}

/// The fallback carries the catalogue's own sentence about unlisted values.
#[test]
fn a_fallback_variant_states_its_own_documentation() {
    use layline_codegen::{DispatchArm, DispatchDef, EnumDef, Variant};

    let catalogue = EnumDef::new("Mode", Scalar::U(2), vec![Variant::new(0, "Idle")])
        .with_other("Unlisted")
        .with_other_doc("A code this catalogue does not list, kept rather than lost.");
    let emitted = generate(&Module::new(vec![Item::Enum(catalogue)])).expect("emits").source;
    assert!(emitted.contains("/// A code this catalogue does not list, kept rather than lost."));
    assert!(!emitted.contains("An undefined value"), "{emitted}");

    let frame = DispatchDef::new("Frame", Scalar::U(8), vec![DispatchArm::new(1, "Ping", "Ping")])
        .with_other_doc("An id this build does not carry, kept with its bytes.");
    let emitted =
        generate(&Module::new(vec![Item::Dispatch(frame), ping()])).expect("emits").source;
    assert!(emitted.contains("/// An id this build does not carry, kept with its bytes."));
    assert!(!emitted.contains("An unknown id"), "{emitted}");
}

/// Bits the format reserves carry no information, so serde leaves them out.
#[test]
fn a_spare_field_is_skipped_by_serde_under_the_derives_own_cfg() {
    use layline_codegen::Derive;

    let layout = || {
        LayoutDef::new(
            "Word",
            Container::word(16, Endian::Be, BitOrder::Msb),
            vec![
                Field::new("label", Kind::Scalar(Scalar::U(5))),
                Field::new("spare", Kind::Scalar(Scalar::U(11))).with_spare(),
            ],
        )
    };
    let emit = |derives: Vec<Derive>| {
        generate(&Module::new(vec![Item::Layout(layout())]).with_derives(derives))
            .expect("emits")
            .source
    };

    let gated = emit(vec![Derive::new("serde::Serialize").with_cfg("feature = \"serde\"")]);
    assert!(gated.contains("#[cfg_attr(feature = \"serde\", serde(skip))]"), "{gated}");
    assert_eq!(gated.matches("serde(skip)").count(), 1, "only the spare field:\n{gated}");

    let plain = emit(vec!["serde::Serialize".into()]);
    assert!(plain.contains("#[serde(skip)]"), "an ungated derive gates nothing:\n{plain}");

    let none = emit(Vec::new());
    assert!(!none.contains("serde"), "nothing to skip from:\n{none}");
}

/// A cryptovariable wider than 64 bits is a `u128`, which the derive reads.
#[test]
fn a_field_may_be_wider_than_sixty_four_bits() {
    let layout = LayoutDef::new(
        "J31_1",
        Container::word(72, Endian::Be, BitOrder::Msb),
        vec![
            Field::new("cryptovariable_part_ii", Kind::Scalar(Scalar::U(68))),
            Field::new("spare", Kind::Scalar(Scalar::U(4))),
        ],
    );
    let emitted = generate(&Module::new(vec![Item::Layout(layout)])).expect("emits").source;
    assert!(emitted.contains("pub cryptovariable_part_ii: u128"), "{emitted}");
    assert!(emitted.contains("#[bits(68)]"), "{emitted}");
}

#[test]
fn a_field_wider_than_a_u128_is_refused() {
    use layline_codegen::Error;

    let layout = LayoutDef::new(
        "Wide",
        Container::word(136, Endian::Be, BitOrder::Msb),
        vec![Field::new("too_wide", Kind::Scalar(Scalar::U(136)))],
    );
    let Err(Error::Invalid(_, why)) = generate(&Module::new(vec![Item::Layout(layout)])) else {
        panic!("a field wider than 128 bits must be refused");
    };
    assert!(format!("{why:?}").contains("a field reads 1 to 128"), "{why:?}");
}

#[test]
fn a_range_on_a_field_wider_than_its_bounds_is_refused() {
    use layline_codegen::{Error, Range};

    let layout = LayoutDef::new(
        "Wide",
        Container::word(72, Endian::Be, BitOrder::Msb),
        vec![Field::new("wide", Kind::Scalar(Scalar::U(72))).with_range(Range::new(None, Some(9)))],
    );
    let Err(Error::Invalid(_, why)) = generate(&Module::new(vec![Item::Layout(layout)])) else {
        panic!("a `#[range]` on a field wider than 64 bits must be refused");
    };
    assert!(format!("{why:?}").contains("stated in 64 bits"), "{why:?}");
}

#[test]
fn a_borrowing_message_declares_its_lifetime() {
    use layline_codegen::{Collection, Count, MessageDef, Segment};
    let chunk = |lifetime: Option<&str>, element: Kind| {
        let m = MessageDef::new(
            "Chunk",
            vec![
                Segment::block(vec![Field::new("offset", Kind::Scalar(Scalar::U(32)))]),
                Segment::repeat(
                    "data",
                    element,
                    Count::Fill { cap: None },
                    None,
                    Collection::Borrowed,
                ),
            ],
        );
        Module::new(vec![Item::Message(match lifetime {
            Some(l) => m.with_lifetime(l),
            None => m,
        })])
    };
    let source = generate(&chunk(Some("a"), Kind::Scalar(Scalar::U(8)))).expect("emits").source;
    assert!(source.contains("pub struct Chunk<'a>"), "{source}");
    assert!(source.contains("pub data: &'a [u8]"), "{source}");
    assert!(source.contains("MessageRef<'a> for Chunk<'a>"), "{source}");

    let why = generate(&chunk(None, Kind::Scalar(Scalar::U(8)))).expect_err("no lifetime");
    assert!(why.to_string().contains("needs a message with a lifetime"), "{why}");
    let why = generate(&chunk(Some("a"), Kind::Scalar(Scalar::U(16)))).expect_err("not bytes");
    assert!(why.to_string().contains("a borrowed collection is bytes"), "{why}");
}

/// A message whose order a parameter picks has one generic body, chosen once per message.
#[test]
fn a_byte_order_from_a_parameter_emits_one_generic_body() {
    use layline_codegen::{MessageDef, Param, Segment};

    let m = MessageDef::new(
        "Pdw",
        vec![Segment::block(vec![Field::new("toa", Kind::Scalar(Scalar::I(64)))])],
    )
    .with_needs(vec![Param::new("big_endian", Scalar::Bool)])
    .with_endian_from("big_endian");
    let emitted = generate(&Module::new(vec![Item::Message(m)])).expect("emits").source;
    let flat: String = emitted.split_whitespace().collect();

    assert!(flat.contains("pubbig_endian:bool,"), "the context holds the flag:\n{emitted}");
    assert!(
        flat.contains("if__ctx.big_endian{Self::__layline_decode::<::layline::__private::Be>"),
        "decode picks the order once:\n{emitted}"
    );
    assert!(
        flat.contains("fn__layline_decode<__O:::layline::__private::ByteOrder>"),
        "one body, generic over the order:\n{emitted}"
    );
    assert!(
        flat.contains("Block>::encode_in::<__O>("),
        "the block writes in that order:\n{emitted}"
    );
}

/// A fixed order is the same body, at one order.
#[test]
fn a_fixed_byte_order_names_its_order_once() {
    use layline_codegen::{MessageDef, Segment};

    let m = MessageDef::new(
        "Head",
        vec![Segment::block(vec![Field::new("len", Kind::Scalar(Scalar::U(16)))])],
    )
    .with_endian(Endian::Be);
    let emitted = generate(&Module::new(vec![Item::Message(m)])).expect("emits").source;
    let flat: String = emitted.split_whitespace().collect();
    assert!(flat.contains("type__O=::layline::__private::Be;"), "{emitted}");
    assert!(!flat.contains("__layline_decode"), "{emitted}");
}
