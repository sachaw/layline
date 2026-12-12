//! The decode cursor.

#[cfg(feature = "alloc")]
use alloc::string::String;

#[cfg(feature = "alloc")]
use crate::TextCodec;
use crate::{Choice, Message, ParseError, VarCodec};

/// A cursor over the bytes of one message.
///
/// Every read checks its own bound, so a decode written against a `Reader` neither indexes nor
/// panics. Positions are byte indices from the message's first byte, and every error reports
/// where it is in the bytes the outermost decode was given.
///
/// ```
/// use layline_core::{ParseError, Reader};
///
/// let mut r = Reader::new(&[0x12, 0x34, 0x56]);
/// assert_eq!(r.array::<2>(), Ok([0x12, 0x34]));
/// assert_eq!(r.take(1), Ok(&[0x56][..]));
/// assert_eq!(r.take(1), Err(ParseError::Short { need_bytes: 4, got_bytes: 3, at: 3 }));
/// ```
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    body: &'a [u8],
    at: usize,
    end: usize,
    high: usize,
    base: usize,
    origin: usize,
    least: usize,
    field: &'static str,
    stated: Option<(&'static str, usize)>,
}

/// The reader a window was opened in, which [`Reader::close`] returns to.
#[derive(Debug)]
#[must_use = "a window stays open until `Reader::close` takes it"]
pub struct Window<'a>(Reader<'a>);

impl<'a> Reader<'a> {
    /// A reader at the first byte of `body`.
    #[must_use]
    pub const fn new(body: &'a [u8]) -> Self {
        Self {
            body,
            at: 0,
            end: body.len(),
            high: 0,
            base: 0,
            origin: 0,
            least: 0,
            field: "",
            stated: None,
        }
    }

    /// The cursor's position.
    #[must_use]
    pub const fn at(&self) -> usize {
        self.at
    }

    /// The position `bytes` past the cursor.
    #[must_use]
    pub const fn ahead(&self, bytes: usize) -> usize {
        self.at.saturating_add(bytes)
    }

    /// The furthest position any read reached, which is the number of bytes the message took.
    #[must_use]
    pub const fn high(&self) -> usize {
        self.high
    }

    /// The number of unread bytes.
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.end - self.at
    }

    /// Whether every byte is read.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.at == self.end
    }

    /// The unread bytes.
    #[must_use]
    pub fn rest(&self) -> &'a [u8] {
        &self.body[self.at..self.end]
    }

    /// The most elements of `each` bytes the unread bytes hold.
    #[must_use]
    pub const fn room(&self, each: usize) -> usize {
        match each {
            0 => self.remaining(),
            each => self.remaining() / each,
        }
    }

    /// The number of elements of `each` bytes that fill the unread bytes.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if a part of an element is left over.
    pub fn whole(&self, each: usize, field: &'static str) -> Result<usize, ParseError> {
        if each != 0 && !self.remaining().is_multiple_of(each) {
            return Err(self.malformed(field));
        }
        Ok(self.room(each))
    }

    /// The next `n` bytes.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer are left.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], ParseError> {
        let Some((bytes, _)) = self.rest().split_at_checked(n) else {
            return Err(self.short(self.at.saturating_add(n)));
        };
        self.advance(n);
        Ok(bytes)
    }

    /// The next `N` bytes, borrowed from the input.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer are left.
    pub fn array_ref<const N: usize>(&mut self) -> Result<&'a [u8; N], ParseError> {
        let Some(bytes) = self.rest().first_chunk::<N>() else {
            return Err(self.short(self.at.saturating_add(N)));
        };
        self.advance(N);
        Ok(bytes)
    }

    /// The next `N` bytes.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer are left.
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], ParseError> {
        self.array_ref().copied()
    }

    /// Passes the next `n` bytes.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer are left.
    pub fn skip(&mut self, n: usize) -> Result<(), ParseError> {
        self.take(n).map(|_| ())
    }

    /// The next byte, which stays unread.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if none is left.
    pub fn peek(&self) -> Result<u8, ParseError> {
        self.rest().first().copied().ok_or_else(|| self.short(self.at.saturating_add(1)))
    }

    /// Whether the next byte is `byte`, which is then read.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if none is left.
    pub fn eat(&mut self, byte: u8) -> Result<bool, ParseError> {
        let found = self.peek()? == byte;
        if found {
            self.advance(1);
        }
        Ok(found)
    }

    /// The presence flag in the next byte: 0 or 1.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, for any other byte, and
    /// [`Short`](ParseError::Short) if none is left.
    pub fn flag(&mut self, field: &'static str) -> Result<bool, ParseError> {
        let set = match self.peek()? {
            0 => false,
            1 => true,
            _ => return Err(self.malformed(field)),
        };
        self.advance(1);
        Ok(set)
    }

    /// What `decode` makes of the next `n` bytes. Its errors count from the first of them.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer are left, or the error `decode` returns.
    pub fn read<T>(
        &mut self,
        n: usize,
        decode: impl FnOnce(&'a [u8]) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let from = self.at;
        let bytes = self.take(n)?;
        decode(bytes).map_err(|error| self.lift_from(error, from))
    }

    /// A self-delimiting value at the cursor.
    ///
    /// # Errors
    ///
    /// The codec's error, with a [`Malformed`](ParseError::Malformed) naming `field`.
    pub fn var<T: VarCodec>(&mut self, field: &'static str) -> Result<T, ParseError> {
        let from = self.at;
        let (value, used) =
            T::decode(self.rest()).map_err(|error| self.blame(error, field, from))?;
        self.skip(used)?;
        Ok(value)
    }

    /// The text the next `n` bytes hold in the encoding `C`.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer are left, or the codec's error, with a
    /// [`Malformed`](ParseError::Malformed) naming `field`.
    #[cfg(feature = "alloc")]
    pub fn text<C: TextCodec>(
        &mut self,
        n: usize,
        field: &'static str,
    ) -> Result<String, ParseError> {
        let from = self.at;
        let bytes = self.take(n)?;
        C::decode(bytes).map_err(|error| self.blame(error, field, from))
    }

    /// The text the next `n` bytes hold, less the zero bytes that pad their end.
    ///
    /// # Errors
    ///
    /// As [`text`](Self::text).
    #[cfg(feature = "alloc")]
    pub fn text_padded<C: TextCodec>(
        &mut self,
        n: usize,
        field: &'static str,
    ) -> Result<String, ParseError> {
        let from = self.at;
        let bytes = self.take(n)?;
        let end = bytes.iter().rposition(|byte| *byte != 0).map_or(0, |last| last + 1);
        C::decode(&bytes[..end]).map_err(|error| self.blame(error, field, from))
    }

    /// The text before the next `terminator`, which is read with it.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if no `terminator` is left, or as
    /// [`text`](Self::text).
    #[cfg(feature = "alloc")]
    pub fn text_until<C: TextCodec>(
        &mut self,
        terminator: u8,
        field: &'static str,
    ) -> Result<String, ParseError> {
        let Some(n) = self.rest().iter().position(|byte| *byte == terminator) else {
            return Err(self.malformed(field));
        };
        let text = self.text::<C>(n, field)?;
        self.advance(1);
        Ok(text)
    }

    /// A nested message at the cursor, one level deeper than `depth`. Its positions count from
    /// its own first byte.
    ///
    /// # Errors
    ///
    /// The message's error.
    pub fn message<T: Message>(&mut self, depth: u32, ctx: T::Ctx) -> Result<T, ParseError> {
        let mut frame = self.frame();
        let value = T::decode_from(&mut frame, depth.saturating_add(1), ctx)?;
        self.advance(frame.high);
        Ok(value)
    }

    /// The arm `discriminant` selects, at the cursor. Its positions count from its own first
    /// byte.
    ///
    /// # Errors
    ///
    /// The arm's error.
    pub fn choice<T: Choice>(
        &mut self,
        discriminant: i64,
        depth: u32,
        ctx: T::Ctx,
    ) -> Result<T, ParseError> {
        let mut frame = self.frame();
        let value = T::decode_from(discriminant, &mut frame, depth, ctx)?;
        self.advance(frame.high);
        Ok(value)
    }

    /// Moves the cursor to `to`, an offset from the message's first byte.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, for a negative offset, and
    /// [`Short`](ParseError::Short) for one past the end.
    pub fn seek(&mut self, to: i64, field: &'static str) -> Result<(), ParseError> {
        let Ok(to) = usize::try_from(to) else { return Err(self.malformed(field)) };
        self.place(to)
    }

    /// Moves the cursor to `to`, an offset from the first byte of the stream: the bytes the
    /// outermost decode was given, or the nearest window.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, for an offset before the message's
    /// first byte, and [`Short`](ParseError::Short) for one past the end.
    pub fn seek_stream(&mut self, to: i64, field: &'static str) -> Result<(), ParseError> {
        let to = usize::try_from(to).ok().and_then(|to| to.checked_sub(self.origin));
        let Some(to) = to else { return Err(self.malformed(field)) };
        self.place(to)
    }

    /// Passes the padding after a value that began at `from`, up to the next multiple of
    /// `align` bytes from there.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if the padding runs past the end.
    pub fn align(&mut self, from: usize, align: usize) -> Result<(), ParseError> {
        let pad = match align {
            0 => 0,
            align => (align - self.at.saturating_sub(from) % align) % align,
        };
        self.place(self.at.saturating_add(pad))
    }

    /// Narrows the reader to the next `n` bytes: a window, which is a stream of its own.
    /// [`close`](Self::close) requires the reads in between to fill it, naming `field`.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer are left.
    pub fn open(&mut self, n: usize, field: &'static str) -> Result<Window<'a>, ParseError> {
        let stated = self.stated;
        self.window(n, n, field, stated)
    }

    /// [`open`](Self::open) for a length the wire states. A read past the window is then
    /// [`Malformed`](ParseError::Malformed), naming `field`, since the length is wrong.
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer are left.
    pub fn open_stated(&mut self, n: usize, field: &'static str) -> Result<Window<'a>, ParseError> {
        let stated = Some((field, self.position()));
        self.window(n, n, field, stated)
    }

    /// [`open_stated`](Self::open_stated) over `n` rounded up to a multiple of `align` bytes.
    /// The reads in between may end anywhere from `n` on, since a record that states its own
    /// size can count the padding.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if the padded length overflows, and
    /// [`Short`](ParseError::Short) if fewer bytes are left.
    pub fn open_padded(
        &mut self,
        n: usize,
        align: usize,
        field: &'static str,
    ) -> Result<Window<'a>, ParseError> {
        let pad = match align {
            0 => 0,
            align => (align - n % align) % align,
        };
        let padded = self.need(n.checked_add(pad), field)?;
        let stated = Some((field, self.position()));
        self.window(padded, n, field, stated)
    }

    /// Returns to the reader `window` was opened in, at the window's end.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming the window's field, if the reads since
    /// [`open`](Self::open) did not fill it.
    pub fn close(&mut self, window: Window<'a>) -> Result<(), ParseError> {
        if self.at < self.least {
            return Err(ParseError::Malformed { field: self.field, at: self.base });
        }
        *self = window.0;
        Ok(())
    }

    /// Moves to the last `n` unread bytes, which a tail field fills. `head` is where the fields
    /// before the tail ended. Returns the position moved to, for [`tail_end`](Self::tail_end).
    ///
    /// # Errors
    ///
    /// [`Short`](ParseError::Short) if fewer than `n` bytes are left after `head`.
    pub fn tail(&mut self, head: usize, n: usize) -> Result<usize, ParseError> {
        match self.end.checked_sub(n) {
            Some(from) if from >= head => {
                self.high = self.high.max(self.end);
                self.at = from;
                Ok(from)
            }
            _ => Err(self.short_at(head.saturating_add(n), head)),
        }
    }

    /// Ends the tail field that began at `from`: the bytes before it are all that is left.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if the field did not fill its bytes.
    pub fn tail_end(&mut self, from: usize, field: &'static str) -> Result<(), ParseError> {
        if self.at != self.end {
            return Err(ParseError::Malformed { field, at: self.base.saturating_add(from) });
        }
        self.end = from;
        self.at = from;
        Ok(())
    }

    /// The byte length of a tail run of `count` elements of `each` bytes.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if the length overflows.
    pub fn run(&self, count: usize, each: usize, field: &'static str) -> Result<usize, ParseError> {
        count
            .checked_mul(each)
            .ok_or(ParseError::Malformed { field, at: self.base.saturating_add(self.end) })
    }

    /// Returns to `head` once the tail is read.
    pub const fn resume(&mut self, head: usize) {
        self.at = head;
    }

    /// Requires every byte to be read.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if bytes are left.
    pub fn finish(&self, field: &'static str) -> Result<(), ParseError> {
        if self.is_empty() { Ok(()) } else { Err(self.malformed(field)) }
    }

    /// Requires the cursor to have moved since `mark`.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if it has not.
    pub fn moved(&self, mark: usize, field: &'static str) -> Result<(), ParseError> {
        if self.at == mark { Err(self.malformed(field)) } else { Ok(()) }
    }

    /// The message's bytes from position `from` up to `to`.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if the message has no such bytes.
    pub fn span(
        &self,
        from: usize,
        to: usize,
        field: &'static str,
    ) -> Result<&'a [u8], ParseError> {
        self.need_at(self.body.get(from..to), field, from)
    }

    /// The message's bytes from position `from` on.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, if `from` is past the end.
    pub fn span_from(&self, from: usize, field: &'static str) -> Result<&'a [u8], ParseError> {
        self.need_at(self.body.get(from..), field, from)
    }

    /// `value`, where an expression over the wire's fields has one.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), naming `field`, for `None`.
    pub fn need<T>(&self, value: Option<T>, field: &'static str) -> Result<T, ParseError> {
        self.need_at(value, field, self.at)
    }

    /// A [`Malformed`](ParseError::Malformed) at the cursor, naming `field`.
    #[must_use]
    pub const fn malformed(&self, field: &'static str) -> ParseError {
        ParseError::Malformed { field, at: self.position() }
    }

    /// `error`, which counts from the cursor, as this reader reports it.
    #[must_use]
    pub fn lift(&self, error: ParseError) -> ParseError {
        self.lift_from(error, self.at)
    }

    /// `error`, which a codec counts from the byte at `from`, with `field` in place of the codec's
    /// name.
    fn blame(&self, error: ParseError, field: &'static str, from: usize) -> ParseError {
        let error = match error {
            ParseError::Malformed { at, .. } => ParseError::Malformed { field, at },
            other => other,
        };
        self.lift_from(error, from)
    }

    fn lift_from(&self, error: ParseError, from: usize) -> ParseError {
        match (error.rebased(self.base.saturating_add(from)), self.stated) {
            (ParseError::Short { .. }, Some((field, at))) => ParseError::Malformed { field, at },
            (error, _) => error,
        }
    }

    fn need_at<T>(
        &self,
        value: Option<T>,
        field: &'static str,
        at: usize,
    ) -> Result<T, ParseError> {
        value.ok_or(ParseError::Malformed { field, at: self.base.saturating_add(at) })
    }

    const fn position(&self) -> usize {
        self.base.saturating_add(self.at)
    }

    fn short(&self, need_bytes: usize) -> ParseError {
        self.short_at(need_bytes, self.at)
    }

    fn short_at(&self, need_bytes: usize, at: usize) -> ParseError {
        match self.stated {
            Some((field, at)) => ParseError::Malformed { field, at },
            None => ParseError::Short {
                need_bytes,
                got_bytes: self.end,
                at: self.base.saturating_add(at),
            },
        }
    }

    fn advance(&mut self, n: usize) {
        self.at = self.at.saturating_add(n).min(self.end);
        self.high = self.high.max(self.at);
    }

    fn place(&mut self, to: usize) -> Result<(), ParseError> {
        if to > self.end {
            return Err(self.short(to));
        }
        self.at = to;
        self.high = self.high.max(to);
        Ok(())
    }

    fn frame(&self) -> Self {
        let body = self.rest();
        Self {
            body,
            at: 0,
            end: body.len(),
            high: 0,
            base: self.position(),
            origin: self.origin.saturating_add(self.at),
            least: 0,
            field: "",
            stated: self.stated,
        }
    }

    fn window(
        &mut self,
        n: usize,
        least: usize,
        field: &'static str,
        stated: Option<(&'static str, usize)>,
    ) -> Result<Window<'a>, ParseError> {
        let base = self.position();
        let body = self.take(n)?;
        let inner = Self { body, at: 0, end: n, high: 0, base, origin: 0, least, field, stated };
        Ok(Window(core::mem::replace(self, inner)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_reports_where_it_is_in_the_outermost_bytes() {
        let mut r = Reader::new(&[9, 9, 1, 2, 3, 9]);
        r.skip(2).unwrap();
        let window = r.open(3, "body").unwrap();
        assert_eq!(r.take(4), Err(ParseError::Short { need_bytes: 4, got_bytes: 3, at: 2 }));
        r.skip(2).unwrap();
        assert_eq!(r.malformed("x"), ParseError::Malformed { field: "x", at: 4 });
        assert_eq!(r.clone().close(window), Err(ParseError::Malformed { field: "body", at: 2 }));
    }

    #[test]
    fn a_read_past_a_stated_window_blames_the_length() {
        let mut r = Reader::new(&[0, 1, 2, 3]);
        r.skip(1).unwrap();
        let window = r.open_stated(2, "len").unwrap();
        assert_eq!(r.take(3), Err(ParseError::Malformed { field: "len", at: 1 }));
        r.skip(2).unwrap();
        r.close(window).unwrap();
        assert_eq!((r.at(), r.high()), (3, 3));
    }

    #[test]
    fn a_padded_window_ends_on_the_multiple_and_may_stop_short_of_it() {
        let mut r = Reader::new(&[1, 2, 3, 0, 5]);
        let window = r.open_padded(3, 4, "len").unwrap();
        r.skip(3).unwrap();
        r.close(window).unwrap();
        assert_eq!(r.at(), 4);
    }

    #[test]
    fn a_tail_is_read_from_the_end_and_the_rest_ends_where_it_starts() {
        let mut r = Reader::new(&[1, 2, 3, 4, 5]);
        r.skip(1).unwrap();
        let head = r.at();
        let from = r.tail(head, 2).unwrap();
        assert_eq!(r.take(2), Ok(&[4, 5][..]));
        r.tail_end(from, "crc").unwrap();
        r.resume(head);
        assert_eq!(r.rest(), &[2, 3]);
        assert_eq!(r.finish("crc"), Err(ParseError::Malformed { field: "crc", at: 1 }));
        assert_eq!(r.high(), 5);
        assert_eq!(r.tail(head, 3), Err(ParseError::Short { need_bytes: 4, got_bytes: 3, at: 1 }));
    }

    #[test]
    fn a_seek_counts_from_the_message_or_from_the_stream() {
        let bytes = [0u8; 8];
        let mut outer = Reader::new(&bytes);
        outer.skip(2).unwrap();
        let mut r = outer.frame();
        r.seek(3, "at").unwrap();
        assert_eq!(r.at(), 3);
        r.seek_stream(3, "at").unwrap();
        assert_eq!(r.at(), 1);
        assert_eq!(r.seek_stream(1, "at"), Err(ParseError::Malformed { field: "at", at: 3 }));
        assert_eq!(r.seek(-1, "at"), Err(ParseError::Malformed { field: "at", at: 3 }));
        assert_eq!(r.seek(7, "at"), Err(ParseError::Short { need_bytes: 7, got_bytes: 6, at: 3 }));
        assert_eq!(r.high(), 3);
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn text_reports_the_byte_its_codec_refuses_under_the_fields_name() {
        use crate::text::Utf8;

        let mut r = Reader::new(&[9, b'o', b'k', 0, 0, b'o', 0xFF, 0]);
        r.skip(1).unwrap();
        assert_eq!(r.text_padded::<Utf8>(4, "name").as_deref(), Ok("ok"));
        let refused = ParseError::Malformed { field: "name", at: 6 };
        assert_eq!(r.clone().text::<Utf8>(2, "name"), Err(refused));
        assert_eq!(r.text_until::<Utf8>(0, "name"), Err(refused));
    }
}
