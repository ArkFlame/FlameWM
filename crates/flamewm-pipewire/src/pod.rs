//! SPA pod encoding and decoding.
//!
//! A pod is `u32 size`, `u32 type`, then `size` bytes of body, padded with zeros so the
//! next pod starts on an 8-byte boundary. Integers use host byte order, as the native
//! `PipeWire` protocol does. Compound pods (struct, object, choice) carry child pods in
//! their body; a choice stores one child header followed by bare child bodies.

/// SPA type ids (`enum spa_type`).
pub const TYPE_NONE: u32 = 0x01;
pub const TYPE_BOOL: u32 = 0x02;
pub const TYPE_ID: u32 = 0x03;
pub const TYPE_INT: u32 = 0x04;
pub const TYPE_LONG: u32 = 0x05;
pub const TYPE_STRING: u32 = 0x08;
pub const TYPE_RECTANGLE: u32 = 0x0A;
pub const TYPE_FRACTION: u32 = 0x0B;
pub const TYPE_STRUCT: u32 = 0x0E;
pub const TYPE_OBJECT: u32 = 0x0F;
pub const TYPE_FD: u32 = 0x12;
pub const TYPE_CHOICE: u32 = 0x13;

/// Choice kinds (`enum spa_choice_type`).
pub const CHOICE_NONE: u32 = 0;
pub const CHOICE_RANGE: u32 = 1;
pub const CHOICE_ENUM: u32 = 3;
pub const CHOICE_FLAGS: u32 = 4;

/// Errors from [`parse`] and [`parse_all`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PodError {
    /// The buffer ends before the pod (or its padding) is complete.
    Truncated,
    /// A fixed-size body has the wrong length for its type.
    BadBody { type_: u32 },
    /// A string body is not valid UTF-8 or lacks its terminating NUL.
    BadString,
    /// A choice has an element size of zero or a body that is not a whole number of elements.
    BadChoice,
    /// Struct, object or choice pods nest deeper than `MAX_POD_DEPTH`.
    TooDeep,
}

/// Deepest struct/object/choice nesting accepted. Real `PipeWire` pods nest a handful of levels; a
/// hostile chain of 8-byte struct headers would otherwise recurse once per header and overflow
/// the stack (an abort) long before the 16 MiB frame limit.
const MAX_POD_DEPTH: u8 = 32;

impl std::fmt::Display for PodError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => write!(f, "pod truncated"),
            Self::BadBody { type_ } => write!(f, "pod type {type_:#x} has a malformed body"),
            Self::BadString => write!(f, "pod string is not NUL-terminated UTF-8"),
            Self::BadChoice => write!(f, "pod choice has malformed elements"),
            Self::TooDeep => write!(f, "pod nesting is too deep"),
        }
    }
}

impl std::error::Error for PodError {}

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

/// Appends pods to an owned buffer. The buffer starts 8-byte aligned, so padding
/// relative to the buffer start is also absolute.
#[derive(Debug, Default, Clone)]
pub struct PodBuilder {
    buf: Vec<u8>,
}

impl PodBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    #[must_use]
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }

    fn push_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_ne_bytes());
    }

    fn pad(&mut self) {
        while self.buf.len() % 8 != 0 {
            self.buf.push(0);
        }
    }

    fn scalar(&mut self, type_: u32, body: &[u8]) {
        self.push_u32(body.len() as u32);
        self.push_u32(type_);
        self.buf.extend_from_slice(body);
        self.pad();
    }

    /// Starts a pod whose size is patched by [`Self::end`]. Returns the header offset.
    fn begin(&mut self, type_: u32) -> usize {
        let start = self.buf.len();
        self.push_u32(0);
        self.push_u32(type_);
        start
    }

    fn end(&mut self, start: usize) {
        let size = (self.buf.len() - start - 8) as u32;
        self.buf[start..start + 4].copy_from_slice(&size.to_ne_bytes());
        self.pad();
    }

    pub fn none(&mut self) {
        self.scalar(TYPE_NONE, &[]);
    }

    pub fn bool(&mut self, v: bool) {
        self.scalar(TYPE_BOOL, &i32::from(v).to_ne_bytes());
    }

    pub fn id(&mut self, v: u32) {
        self.scalar(TYPE_ID, &v.to_ne_bytes());
    }

    pub fn int(&mut self, v: i32) {
        self.scalar(TYPE_INT, &v.to_ne_bytes());
    }

    pub fn long(&mut self, v: i64) {
        self.scalar(TYPE_LONG, &v.to_ne_bytes());
    }

    pub fn rectangle(&mut self, width: u32, height: u32) {
        let mut body = [0u8; 8];
        body[..4].copy_from_slice(&width.to_ne_bytes());
        body[4..].copy_from_slice(&height.to_ne_bytes());
        self.scalar(TYPE_RECTANGLE, &body);
    }

    pub fn fraction(&mut self, num: i32, denom: i32) {
        let mut body = [0u8; 8];
        body[..4].copy_from_slice(&num.to_ne_bytes());
        body[4..].copy_from_slice(&denom.to_ne_bytes());
        self.scalar(TYPE_FRACTION, &body);
    }

    /// A file descriptor is sent as an index into the message's `SCM_RIGHTS` array.
    pub fn fd_index(&mut self, index: i64) {
        self.scalar(TYPE_FD, &index.to_ne_bytes());
    }

    pub fn string(&mut self, s: &str) {
        self.push_u32(s.len() as u32 + 1);
        self.push_u32(TYPE_STRING);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        self.pad();
    }

    pub fn structure(&mut self, f: impl FnOnce(&mut PodBuilder)) {
        let start = self.begin(TYPE_STRUCT);
        f(self);
        self.end(start);
    }

    pub fn object(&mut self, object_type: u32, object_id: u32, f: impl FnOnce(&mut PodBuilder)) {
        let start = self.begin(TYPE_OBJECT);
        self.push_u32(object_type);
        self.push_u32(object_id);
        f(self);
        self.end(start);
    }

    /// Writes an object property: key, flags, then the value pod written by `f`.
    pub fn property(&mut self, key: u32, flags: u32, f: impl FnOnce(&mut PodBuilder)) {
        self.push_u32(key);
        self.push_u32(flags);
        f(self);
    }

    /// Writes a choice whose elements are bare bodies of `child_type` and `child_size`
    /// bytes each. `bodies` must hold a whole number of such elements.
    fn choice_raw(
        &mut self,
        kind: u32,
        flags: u32,
        child_type: u32,
        child_size: u32,
        bodies: &[u8],
    ) {
        let start = self.begin(TYPE_CHOICE);
        self.push_u32(kind);
        self.push_u32(flags);
        self.push_u32(child_size);
        self.push_u32(child_type);
        self.buf.extend_from_slice(bodies);
        self.end(start);
    }

    /// Choice of longs. `first` is the default, `rest` the alternatives.
    pub fn choice_long(&mut self, kind: u32, flags: u32, first: i64, rest: &[i64]) {
        let mut bodies = Vec::with_capacity(8 * (1 + rest.len()));
        for v in std::iter::once(&first).chain(rest) {
            bodies.extend_from_slice(&v.to_ne_bytes());
        }
        self.choice_raw(kind, flags, TYPE_LONG, 8, &bodies);
    }

    /// Choice of 32-bit ids (`TYPE_ID`).
    pub fn choice_id(&mut self, kind: u32, first: u32, rest: &[u32]) {
        let mut bodies = Vec::with_capacity(4 * (1 + rest.len()));
        for v in std::iter::once(&first).chain(rest) {
            bodies.extend_from_slice(&v.to_ne_bytes());
        }
        self.choice_raw(kind, 0, TYPE_ID, 4, &bodies);
    }

    /// Choice of 32-bit ints (`TYPE_INT`), used for the data-type flags mask.
    pub fn choice_int(&mut self, kind: u32, flags: u32, first: i32, rest: &[i32]) {
        let mut bodies = Vec::with_capacity(4 * (1 + rest.len()));
        for v in std::iter::once(&first).chain(rest) {
            bodies.extend_from_slice(&v.to_ne_bytes());
        }
        self.choice_raw(kind, flags, TYPE_INT, 4, &bodies);
    }

    /// Choice of rectangles (`TYPE_RECTANGLE`). For a range, `first` is the default and
    /// `rest` holds the minimum then the maximum.
    pub fn choice_rectangle(&mut self, kind: u32, first: (u32, u32), rest: &[(u32, u32)]) {
        let mut bodies = Vec::with_capacity(8 * (1 + rest.len()));
        for (w, h) in std::iter::once(&first).chain(rest) {
            bodies.extend_from_slice(&w.to_ne_bytes());
            bodies.extend_from_slice(&h.to_ne_bytes());
        }
        self.choice_raw(kind, 0, TYPE_RECTANGLE, 8, &bodies);
    }

    /// Choice of fractions (`TYPE_FRACTION`, `(numerator, denominator)`). For a range, `first`
    /// is the default and `rest` holds the minimum then the maximum.
    pub fn choice_fraction(&mut self, kind: u32, first: (i32, i32), rest: &[(i32, i32)]) {
        let mut bodies = Vec::with_capacity(8 * (1 + rest.len()));
        for (num, denom) in std::iter::once(&first).chain(rest) {
            bodies.extend_from_slice(&num.to_ne_bytes());
            bodies.extend_from_slice(&denom.to_ne_bytes());
        }
        self.choice_raw(kind, 0, TYPE_FRACTION, 8, &bodies);
    }
}

/// A decoded pod value. Unsupported types are kept as [`Pod::Unsupported`] so a
/// message can still be walked past them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pod {
    None,
    Bool(bool),
    Id(u32),
    Int(i32),
    Long(i64),
    Rectangle(u32, u32),
    Fraction(i32, i32),
    String(String),
    FdIndex(i64),
    Struct(Vec<Pod>),
    Object {
        object_type: u32,
        object_id: u32,
        properties: Vec<Property>,
    },
    Choice {
        kind: u32,
        flags: u32,
        values: Vec<Pod>,
    },
    Unsupported {
        type_: u32,
    },
}

/// One `key, flags, value` entry of an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub key: u32,
    pub flags: u32,
    pub value: Pod,
}

fn u32_at(buf: &[u8], off: usize) -> Result<u32, PodError> {
    let bytes = buf.get(off..off + 4).ok_or(PodError::Truncated)?;
    Ok(u32::from_ne_bytes(bytes.try_into().unwrap_or([0; 4])))
}

/// Parses one pod at the start of `buf`. Returns the value and the number of bytes it
/// occupies including padding.
pub fn parse(buf: &[u8]) -> Result<(Pod, usize), PodError> {
    parse_at(buf, 0)
}

fn parse_at(buf: &[u8], depth: u8) -> Result<(Pod, usize), PodError> {
    let size = u32_at(buf, 0)? as usize;
    let type_ = u32_at(buf, 4)?;
    let end = 8usize.checked_add(size).ok_or(PodError::Truncated)?;
    let body = buf.get(8..end).ok_or(PodError::Truncated)?;
    let consumed = align8(end);
    if buf.len() < consumed {
        return Err(PodError::Truncated);
    }
    Ok((decode_body(type_, body, depth)?, consumed))
}

/// Parses consecutive pods until `buf` is exhausted.
pub fn parse_all(buf: &[u8]) -> Result<Vec<Pod>, PodError> {
    parse_all_at(buf, 0)
}

fn parse_all_at(mut buf: &[u8], depth: u8) -> Result<Vec<Pod>, PodError> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        let (pod, used) = parse_at(buf, depth)?;
        out.push(pod);
        buf = &buf[used..];
    }
    Ok(out)
}

/// Requires the body to be exactly `N` bytes. A longer body is malformed too: accepting its
/// prefix would silently drop trailing bytes and hide a size or type mismatch from the peer.
fn fixed<const N: usize>(type_: u32, body: &[u8]) -> Result<[u8; N], PodError> {
    // `<[u8; N]>::try_from(&[u8])` succeeds only when the lengths are equal.
    body.try_into().map_err(|_| PodError::BadBody { type_ })
}

fn decode_body(type_: u32, body: &[u8], depth: u8) -> Result<Pod, PodError> {
    // Only containers recurse; they, and only they, add a level.
    let inner = depth + 1;
    if matches!(type_, TYPE_STRUCT | TYPE_OBJECT | TYPE_CHOICE) && inner > MAX_POD_DEPTH {
        return Err(PodError::TooDeep);
    }
    Ok(match type_ {
        TYPE_NONE => Pod::None,
        TYPE_BOOL => Pod::Bool(i32::from_ne_bytes(fixed::<4>(type_, body)?) != 0),
        TYPE_ID => Pod::Id(u32::from_ne_bytes(fixed::<4>(type_, body)?)),
        TYPE_INT => Pod::Int(i32::from_ne_bytes(fixed::<4>(type_, body)?)),
        TYPE_LONG => Pod::Long(i64::from_ne_bytes(fixed::<8>(type_, body)?)),
        TYPE_RECTANGLE => {
            let b = fixed::<8>(type_, body)?;
            Pod::Rectangle(
                u32::from_ne_bytes(b[..4].try_into().unwrap_or([0; 4])),
                u32::from_ne_bytes(b[4..].try_into().unwrap_or([0; 4])),
            )
        }
        TYPE_FRACTION => {
            let b = fixed::<8>(type_, body)?;
            Pod::Fraction(
                i32::from_ne_bytes(b[..4].try_into().unwrap_or([0; 4])),
                i32::from_ne_bytes(b[4..].try_into().unwrap_or([0; 4])),
            )
        }
        TYPE_FD => Pod::FdIndex(i64::from_ne_bytes(fixed::<8>(type_, body)?)),
        TYPE_STRING => {
            let nul = body
                .iter()
                .position(|&b| b == 0)
                .ok_or(PodError::BadString)?;
            let s = std::str::from_utf8(&body[..nul]).map_err(|_| PodError::BadString)?;
            Pod::String(s.to_owned())
        }
        TYPE_STRUCT => Pod::Struct(parse_all_at(body, inner)?),
        TYPE_OBJECT => {
            let object_type = u32_at(body, 0)?;
            let object_id = u32_at(body, 4)?;
            let mut properties = Vec::new();
            let mut rest = body.get(8..).ok_or(PodError::BadBody { type_ })?;
            while !rest.is_empty() {
                let key = u32_at(rest, 0)?;
                let flags = u32_at(rest, 4)?;
                let (value, used) = parse_at(rest.get(8..).ok_or(PodError::Truncated)?, inner)?;
                properties.push(Property { key, flags, value });
                rest = &rest[8 + used..];
            }
            Pod::Object {
                object_type,
                object_id,
                properties,
            }
        }
        TYPE_CHOICE => {
            let kind = u32_at(body, 0)?;
            let flags = u32_at(body, 4)?;
            let child_size = u32_at(body, 8)? as usize;
            let child_type = u32_at(body, 12)?;
            let elements = body.get(16..).ok_or(PodError::BadChoice)?;
            if child_size == 0 || elements.len() % child_size != 0 {
                return Err(PodError::BadChoice);
            }
            let values = elements
                .chunks_exact(child_size)
                .map(|chunk| decode_body(child_type, chunk, inner))
                .collect::<Result<Vec<_>, _>>()?;
            Pod::Choice {
                kind,
                flags,
                values,
            }
        }
        _ => Pod::Unsupported { type_ },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_has_exact_layout_and_padding() {
        let mut b = PodBuilder::new();
        b.int(7);
        let bytes = b.finish();
        assert_eq!(bytes.len(), 16);
        assert_eq!(&bytes[0..4], &4u32.to_ne_bytes());
        assert_eq!(&bytes[4..8], &TYPE_INT.to_ne_bytes());
        assert_eq!(&bytes[8..12], &7i32.to_ne_bytes());
        assert_eq!(&bytes[12..16], &[0u8; 4]);
        assert_eq!(parse(&bytes), Ok((Pod::Int(7), 16)));
    }

    #[test]
    fn string_includes_nul_and_pads_to_eight() {
        let mut b = PodBuilder::new();
        b.string("ab");
        let bytes = b.finish();
        assert_eq!(bytes.len(), 16);
        assert_eq!(&bytes[0..4], &3u32.to_ne_bytes());
        assert_eq!(&bytes[8..11], b"ab\0");
        assert_eq!(parse(&bytes), Ok((Pod::String("ab".into()), 16)));
    }

    #[test]
    fn scalars_roundtrip() {
        let mut b = PodBuilder::new();
        b.bool(true);
        b.id(42);
        b.long(-5_000_000_000);
        b.rectangle(1920, 1080);
        b.fraction(60, 1);
        b.fd_index(3);
        b.none();
        let pods = parse_all(&b.finish()).expect("parse");
        assert_eq!(
            pods,
            vec![
                Pod::Bool(true),
                Pod::Id(42),
                Pod::Long(-5_000_000_000),
                Pod::Rectangle(1920, 1080),
                Pod::Fraction(60, 1),
                Pod::FdIndex(3),
                Pod::None,
            ]
        );
    }

    #[test]
    fn object_with_choice_roundtrips() {
        let mut b = PodBuilder::new();
        b.object(0x40003, 3, |o| {
            o.property(0x20002, 1 << 4, |v| {
                v.choice_long(
                    CHOICE_ENUM,
                    0,
                    0x0100_0000_0000_0001,
                    &[0x0100_0000_0000_0002],
                );
            });
            o.property(0x1, 0, |v| v.id(2));
        });
        let bytes = b.finish();
        assert_eq!(bytes.len() % 8, 0);
        let (pod, used) = parse(&bytes).expect("parse");
        assert_eq!(used, bytes.len());
        match pod {
            Pod::Object {
                object_type,
                object_id,
                properties,
            } => {
                assert_eq!(object_type, 0x40003);
                assert_eq!(object_id, 3);
                assert_eq!(properties.len(), 2);
                assert_eq!(properties[0].key, 0x20002);
                assert_eq!(properties[0].flags, 1 << 4);
                assert_eq!(
                    properties[0].value,
                    Pod::Choice {
                        kind: CHOICE_ENUM,
                        flags: 0,
                        values: vec![
                            Pod::Long(0x0100_0000_0000_0001),
                            Pod::Long(0x0100_0000_0000_0002),
                        ],
                    }
                );
                assert_eq!(properties[1].value, Pod::Id(2));
            }
            other => panic!("expected object, got {other:?}"),
        }
    }

    #[test]
    fn struct_nests_children() {
        let mut b = PodBuilder::new();
        b.structure(|s| {
            s.long(9);
            s.string("x");
        });
        let (pod, _) = parse(&b.finish()).expect("parse");
        assert_eq!(
            pod,
            Pod::Struct(vec![Pod::Long(9), Pod::String("x".into())])
        );
    }

    #[test]
    fn truncated_input_is_rejected() {
        let mut b = PodBuilder::new();
        b.long(1);
        let bytes = b.finish();
        assert_eq!(parse(&bytes[..10]), Err(PodError::Truncated));
        assert_eq!(parse(&bytes[..12]), Err(PodError::Truncated));
    }

    #[test]
    fn oversized_declared_length_is_rejected_without_panic() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&u32::MAX.to_ne_bytes());
        bytes.extend_from_slice(&TYPE_STRUCT.to_ne_bytes());
        assert_eq!(parse(&bytes), Err(PodError::Truncated));
    }

    #[test]
    fn wrong_fixed_body_length_is_rejected() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2u32.to_ne_bytes());
        bytes.extend_from_slice(&TYPE_INT.to_ne_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse(&bytes), Err(PodError::BadBody { type_: TYPE_INT }));
    }

    #[test]
    fn oversized_fixed_body_is_rejected_not_truncated() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&8u32.to_ne_bytes());
        bytes.extend_from_slice(&TYPE_INT.to_ne_bytes());
        bytes.extend_from_slice(&[0; 8]);
        assert_eq!(parse(&bytes), Err(PodError::BadBody { type_: TYPE_INT }));
    }

    #[test]
    fn choice_element_size_must_match_child_type() {
        // Declares 8-byte elements of TYPE_INT (whose fixed body is 4 bytes): malformed.
        let mut body = Vec::new();
        body.extend_from_slice(&CHOICE_NONE.to_ne_bytes());
        body.extend_from_slice(&0u32.to_ne_bytes());
        body.extend_from_slice(&8u32.to_ne_bytes());
        body.extend_from_slice(&TYPE_INT.to_ne_bytes());
        body.extend_from_slice(&[0; 8]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(body.len() as u32).to_ne_bytes());
        bytes.extend_from_slice(&TYPE_CHOICE.to_ne_bytes());
        bytes.extend_from_slice(&body);
        assert_eq!(parse(&bytes), Err(PodError::BadBody { type_: TYPE_INT }));
    }

    #[test]
    fn unknown_type_is_skipped_not_fatal() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&4u32.to_ne_bytes());
        bytes.extend_from_slice(&0x7fu32.to_ne_bytes());
        bytes.extend_from_slice(&[1, 2, 3, 4, 0, 0, 0, 0]);
        let mut b = PodBuilder::new();
        b.int(5);
        bytes.extend_from_slice(&b.finish());
        assert_eq!(
            parse_all(&bytes),
            Ok(vec![Pod::Unsupported { type_: 0x7f }, Pod::Int(5)])
        );
    }
}
