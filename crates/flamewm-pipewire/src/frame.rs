//! The 16-byte header that precedes every native-protocol message body.
//!
//! Layout (host byte order): `u32 id` (destination object), `u32 opcode<<24 | size`
//! (body length in the low 24 bits), `u32 seq`, `u32 n_fds` (file descriptors that
//! travel with this message as `SCM_RIGHTS` ancillary data, in order).

/// Bytes in a message header.
pub const HEADER_LEN: usize = 16;
/// Largest body the 24-bit size field can describe.
pub const MAX_BODY_LEN: usize = 0x00FF_FFFF;

/// Errors from header encoding and decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// The body is longer than [`MAX_BODY_LEN`].
    BodyTooLarge(usize),
    /// Fewer than [`HEADER_LEN`] bytes were supplied to [`Header::decode`].
    Truncated,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BodyTooLarge(n) => write!(f, "message body of {n} bytes exceeds 24-bit size"),
            Self::Truncated => write!(f, "message header truncated"),
        }
    }
}

impl std::error::Error for FrameError {}

/// A decoded message header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub id: u32,
    pub opcode: u8,
    pub size: u32,
    pub seq: u32,
    pub n_fds: u32,
}

impl Header {
    pub fn encode(&self) -> Result<[u8; HEADER_LEN], FrameError> {
        if self.size as usize > MAX_BODY_LEN {
            return Err(FrameError::BodyTooLarge(self.size as usize));
        }
        let p2 = self.size | (u32::from(self.opcode) << 24);
        let mut out = [0u8; HEADER_LEN];
        out[0..4].copy_from_slice(&self.id.to_ne_bytes());
        out[4..8].copy_from_slice(&p2.to_ne_bytes());
        out[8..12].copy_from_slice(&self.seq.to_ne_bytes());
        out[12..16].copy_from_slice(&self.n_fds.to_ne_bytes());
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, FrameError> {
        let b = bytes.get(..HEADER_LEN).ok_or(FrameError::Truncated)?;
        let word = |off: usize| {
            let mut w = [0u8; 4];
            w.copy_from_slice(&b[off..off + 4]);
            u32::from_ne_bytes(w)
        };
        let p2 = word(4);
        Ok(Self {
            id: word(0),
            opcode: (p2 >> 24) as u8,
            size: p2 & 0x00FF_FFFF,
            seq: word(8),
            n_fds: word(12),
        })
    }
}

/// Builds a complete message: header followed by `body`.
pub fn encode_message(
    id: u32,
    opcode: u8,
    seq: u32,
    body: &[u8],
    n_fds: u32,
) -> Result<Vec<u8>, FrameError> {
    let mut out = Vec::new();
    encode_message_into(&mut out, id, opcode, seq, body, n_fds)?;
    Ok(out)
}

/// Encodes a complete message into `out`, reusing its allocation.
///
/// `out` is cleared and refilled; its capacity is retained across calls. On
/// error (an oversized body) `out` is left untouched.
pub fn encode_message_into(
    out: &mut Vec<u8>,
    id: u32,
    opcode: u8,
    seq: u32,
    body: &[u8],
    n_fds: u32,
) -> Result<(), FrameError> {
    let header = Header {
        id,
        opcode,
        size: u32::try_from(body.len()).map_err(|_| FrameError::BodyTooLarge(body.len()))?,
        seq,
        n_fds,
    }
    .encode()?;
    out.clear();
    out.reserve(HEADER_LEN + body.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(body);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip_keeps_opcode_and_size_separate() {
        let h = Header {
            id: 7,
            opcode: 0x2A,
            size: 0x00AB_CDEF,
            seq: 99,
            n_fds: 2,
        };
        let bytes = h.encode().expect("encode");
        assert_eq!(Header::decode(&bytes), Ok(h));
    }

    #[test]
    fn opcode_lands_in_high_byte_of_second_word() {
        let bytes = Header {
            id: 0,
            opcode: 3,
            size: 16,
            seq: 0,
            n_fds: 0,
        }
        .encode()
        .expect("encode");
        let p2 = u32::from_ne_bytes(bytes[4..8].try_into().expect("word"));
        assert_eq!(p2, (3 << 24) | 16);
    }

    #[test]
    fn oversized_body_is_refused() {
        let h = Header {
            id: 0,
            opcode: 0,
            size: 0x0100_0000,
            seq: 0,
            n_fds: 0,
        };
        assert_eq!(h.encode(), Err(FrameError::BodyTooLarge(0x0100_0000)));
    }

    #[test]
    fn short_header_is_truncated() {
        assert_eq!(Header::decode(&[0u8; 15]), Err(FrameError::Truncated));
    }

    #[test]
    fn encode_message_appends_body_after_header() {
        let msg = encode_message(4, 1, 5, &[9, 8, 7, 6], 1).expect("message");
        assert_eq!(msg.len(), HEADER_LEN + 4);
        let h = Header::decode(&msg).expect("decode");
        assert_eq!((h.id, h.opcode, h.size, h.seq, h.n_fds), (4, 1, 4, 5, 1));
        assert_eq!(&msg[HEADER_LEN..], &[9, 8, 7, 6]);
    }

    #[test]
    fn encode_message_into_matches_allocating_encoding() {
        let long_body: Vec<u8> = (0..=255).collect();
        let cases: [(u32, u8, u32, &[u8], u32); 3] = [
            (0, 0, 0, &[], 0),
            (4, 1, 5, &[9, 8, 7, 6], 1),
            (u32::MAX, 0xFF, u32::MAX, &long_body[..], 7),
        ];
        let mut buf = Vec::new();
        for (id, opcode, seq, body, n_fds) in cases {
            encode_message_into(&mut buf, id, opcode, seq, body, n_fds).expect("into");
            assert_eq!(
                buf,
                encode_message(id, opcode, seq, body, n_fds).expect("message"),
                "encodings differ for id={id} opcode={opcode} len={}",
                body.len()
            );
        }
    }

    #[test]
    fn encode_message_into_reuses_allocation_and_overwrites() {
        let mut buf = Vec::with_capacity(64);
        let capacity = buf.capacity();
        encode_message_into(&mut buf, 1, 2, 3, &[4, 5], 0).expect("first");
        assert_eq!(buf, encode_message(1, 2, 3, &[4, 5], 0).expect("message"));
        encode_message_into(&mut buf, 1, 2, 3, &[4, 5], 0).expect("second");
        assert_eq!(buf, encode_message(1, 2, 3, &[4, 5], 0).expect("message"));
        assert_eq!(buf.capacity(), capacity, "buffer was reallocated");
    }
}
