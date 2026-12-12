//! Declarations for each derive, whose expansions the contract's lints read.

use layline::num::Uleb128;
use layline::{Layout, Word};

/// A four-bit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, layline::FieldCodec)]
#[bits(4)]
pub struct State(pub u8);

/// A word of bit fields.
#[derive(Debug, Clone, PartialEq, Eq, layline::Layout)]
#[layout(bits = 32)]
pub struct StatusWord {
    #[bits(3)]
    pub version: u8,
    #[bits(1)]
    pub urgent: bool,
    #[bits(12)]
    #[at(bit = 4)]
    pub sequence: u16,
    #[bits(4)]
    pub state: State,
    #[bits(10)]
    pub payload_len: u16,
    #[bits(2)]
    pub spare: u8,
}

/// Bytes with a constant.
#[derive(Debug, Clone, PartialEq, Eq, layline::Layout)]
#[layout(bytes = 8, endian = le)]
pub struct Sealed {
    #[magic(b"SEAL")]
    pub signature: [u8; 4],
    pub file_size: u32,
}

/// Reals, arrays and a view.
#[derive(Debug, Clone, PartialEq, layline::Layout)]
#[layout(bytes = 80, view)]
pub struct NavState {
    pub week: u32,
    pub time_of_week: f64,
    pub nav_status: u32,
    pub hw_status: u32,
    #[at(byte = 20)]
    pub theta: [f32; 3],
    pub uvw: [f32; 3],
    #[at(byte = 44)]
    pub lla: [f64; 3],
    pub ned: [f32; 3],
}

/// A two-byte payload.
#[derive(Debug, Clone, PartialEq, Eq, layline::Layout)]
#[layout(bytes = 2, endian = be)]
pub struct Ping {
    pub seq: u16,
}

/// A four-byte payload.
#[derive(Debug, Clone, PartialEq, Eq, layline::Layout)]
#[layout(bytes = 4, endian = be)]
pub struct Pong {
    pub seq: u32,
}

/// The arms of a switch.
#[derive(Debug, Clone, PartialEq, Eq, layline::Message)]
#[message(closed, endian = be)]
pub enum Body {
    #[value(0)]
    #[bytes(2)]
    Ping(Ping),
    #[value(1)]
    #[bytes(4)]
    Pong(Pong),
}

/// A switch between fixed fields.
#[derive(Debug, Clone, PartialEq, Eq, layline::Message)]
#[message(endian = be)]
pub struct Switched {
    pub kind: u8,
    #[switch(kind)]
    pub body: Body,
    pub crc: u16,
}

/// A count read from a nested layout, a self-delimiting number and the rest of the body.
#[derive(Debug, Clone, PartialEq, Eq, layline::Message)]
#[message(endian = be)]
pub struct Marker {
    #[bytes(2)]
    pub ping: Ping,
    #[count(ping.seq)]
    pub words: Vec<u16>,
    #[var]
    pub id: Uleb128,
    #[fill]
    pub rest: Vec<u8>,
}

/// Payloads keyed by an id.
#[derive(Debug, Clone, PartialEq, Eq, layline::Dispatch)]
#[dispatch(id = u8)]
pub enum Payload {
    #[value(1)]
    Ping(Ping),
    #[value(2)]
    Pong(Pong),
    #[other]
    Unknown { id: u8, body: Vec<u8> },
}

/// The arm of the `conditional` module that a marked packet, or payload type 127, selects.
pub const DESCRIBED: u8 = 128;

/// The checksum of the `tail` module.
pub type Crc32 = layline::checksum::Crc<u32, 0xEDB8_8320, 0xFFFF_FFFF, 0xFFFF_FFFF, true>;

/// A view over a nested layout that encodes every value.
#[derive(Debug, Clone, PartialEq, Eq, layline::Layout)]
#[layout(bytes = 6, endian = be, view)]
pub struct Echo {
    #[bytes(2)]
    pub ping: Ping,
    pub stamp: u32,
}

/// A five-bit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, layline::FieldCodec)]
#[bits(5)]
pub struct Step(pub u8);

/// A signed field under an overlay.
#[derive(Debug, Clone, PartialEq, Eq, layline::Layout)]
#[layout(bits = 8)]
pub struct Trim {
    #[bits(5)]
    #[overlay(step: Step)]
    pub offset: i8,
    #[bits(3)]
    pub gain: u8,
}

/// A nested layout that is `Copy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, layline::Layout)]
#[layout(bytes = 2, endian = be)]
pub struct Tick {
    pub count: u16,
}

/// A word no other crate sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, layline::Layout)]
#[layout(bits = 16, truncate, view)]
pub(crate) struct Latch {
    #[bits(4)]
    pub(crate) slot: u8,
    #[bits(12)]
    pub(crate) level: u16,
}

/// Bytes no other module sees.
#[derive(Debug, Clone, PartialEq, Eq, layline::Layout)]
#[layout(bytes = 3, endian = be)]
struct Seal {
    kind: u8,
    serial: u16,
}

/// A copied layout and a private one in the fixed fields of a message.
#[derive(Debug, Clone, PartialEq, Eq, layline::Message)]
#[message(endian = be)]
pub struct Sealed3 {
    #[bytes(2)]
    pub tick: Tick,
    #[bytes(3)]
    seal: Seal,
    #[fill]
    pub rest: Vec<u8>,
}

/// Every method of the layouts no other crate sees.
#[must_use]
pub fn latched(wire: [u8; 2]) -> [u8; 5] {
    let latch = Latch::decode(&wire);
    let mut view = LatchView::new(latch.encode());
    view.set_slot(latch.slot);
    view.set_level(Latch::from_bits(latch.to_bits()).level);
    let [slot, level] = LatchView::from_wire(view.as_wire()).decode().encode();
    let seal = Seal::decode(&[view.slot(), slot, level]);
    let [kind, high, low] = seal.encode();
    let spare = LatchView::zeroed().slot();
    [kind, high, low, seal.kind.max(spare), view.level().to_be_bytes()[0]]
}
