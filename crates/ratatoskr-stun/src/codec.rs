//! STUN Binding messages (RFC 8489), IPv4 only.
//!
//! Only what a Binding client needs: the request, and the mapped address,
//! alternate address and error code of the response. Classic RFC 3489
//! servers answer with MAPPED-ADDRESS only, and a few old ones use the
//! pre-standard XOR-MAPPED-ADDRESS type 0x8020; both are accepted.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddrV4};

pub const HEADER_LEN: usize = 20;
pub const MAGIC_COOKIE: u32 = 0x2112_A442;
/// Largest response accepted; Binding responses are far smaller.
pub const MAX_MESSAGE: usize = 1024;

const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const BINDING_ERROR: u16 = 0x0111;

const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_CHANGE_REQUEST: u16 = 0x0003;
const ATTR_ERROR_CODE: u16 = 0x0009;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
const ATTR_XOR_MAPPED_ADDRESS_OLD: u16 = 0x8020;
const ATTR_OTHER_ADDRESS: u16 = 0x802C;
const ATTR_CHANGED_ADDRESS: u16 = 0x0005;

const FAMILY_IPV4: u8 = 0x01;

pub type TransactionId = [u8; 12];

/// Why a datagram or stream chunk is not the expected Binding response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    Short,
    NotStun,
    TooLong,
    /// A valid STUN message for another transaction or of another type.
    Unrelated,
    /// The server answered with an error response.
    ServerError(u16),
    NoMappedAddress,
    /// The mapped address is not IPv4.
    NotIpv4,
    /// The mapped address cannot be a public endpoint: port 0, `0.0.0.0`,
    /// broadcast or multicast.
    Unusable,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("truncated STUN message"),
            Self::NotStun => f.write_str("not a STUN message"),
            Self::TooLong => f.write_str("STUN message too long"),
            Self::Unrelated => f.write_str("unrelated STUN message"),
            Self::ServerError(code) => write!(f, "STUN error response {code}"),
            Self::NoMappedAddress => f.write_str("response has no mapped address"),
            Self::NotIpv4 => f.write_str("mapped address is not IPv4"),
            Self::Unusable => f.write_str("mapped address is unusable"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// RFC 5780 CHANGE-REQUEST flags, for the filtering diagnostic.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangeRequest {
    pub ip: bool,
    pub port: bool,
}

/// Encodes a Binding request, with CHANGE-REQUEST when any flag is set.
#[must_use]
pub fn binding_request(id: &TransactionId, change: ChangeRequest) -> Vec<u8> {
    let with_change = change.ip || change.port;
    let body_len: u16 = if with_change { 8 } else { 0 };
    let mut out = Vec::with_capacity(HEADER_LEN + usize::from(body_len));
    out.extend_from_slice(&BINDING_REQUEST.to_be_bytes());
    out.extend_from_slice(&body_len.to_be_bytes());
    out.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
    out.extend_from_slice(id);
    if with_change {
        let flags: u32 = (u32::from(change.ip) << 2) | (u32::from(change.port) << 1);
        out.extend_from_slice(&ATTR_CHANGE_REQUEST.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&flags.to_be_bytes());
    }
    out
}

/// The parts of a Binding success response a client uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindingResponse {
    pub mapped: SocketAddrV4,
    /// RFC 5780 OTHER-ADDRESS (or RFC 3489 CHANGED-ADDRESS), when present.
    pub other: Option<SocketAddrV4>,
}

/// Total length (header + body) announced by a header, for stream framing.
///
/// # Errors
/// The header is short, not STUN, or announces more than [`MAX_MESSAGE`].
pub fn message_len(header: &[u8]) -> Result<usize, DecodeError> {
    if header.len() < HEADER_LEN {
        return Err(DecodeError::Short);
    }
    // The two top bits of every STUN message are zero.
    if header[0] & 0xC0 != 0 {
        return Err(DecodeError::NotStun);
    }
    let body = usize::from(u16::from_be_bytes([header[2], header[3]]));
    if body % 4 != 0 {
        return Err(DecodeError::NotStun);
    }
    let total = HEADER_LEN + body;
    if total > MAX_MESSAGE {
        return Err(DecodeError::TooLong);
    }
    Ok(total)
}

/// Decodes the Binding response to transaction `id`.
///
/// # Errors
/// See [`DecodeError`]. `Unrelated` means: keep waiting for the right one.
pub fn decode_response(msg: &[u8], id: &TransactionId) -> Result<BindingResponse, DecodeError> {
    let total = message_len(msg)?;
    if msg.len() < total {
        return Err(DecodeError::Short);
    }
    let kind = u16::from_be_bytes([msg[0], msg[1]]);
    let cookie = u32::from_be_bytes([msg[4], msg[5], msg[6], msg[7]]);
    let classic = cookie != MAGIC_COOKIE;
    // A classic server echoes the whole 16-byte ID: cookie bytes + ours.
    if msg[8..20] != id[..] {
        return Err(DecodeError::Unrelated);
    }
    let mut mapped = None;
    let mut xor_mapped = None;
    let mut other = None;
    let mut error = None;
    let mut rest = &msg[HEADER_LEN..total];
    while rest.len() >= 4 {
        let attr = u16::from_be_bytes([rest[0], rest[1]]);
        let len = usize::from(u16::from_be_bytes([rest[2], rest[3]]));
        let padded = (len + 3) & !3;
        if rest.len() < 4 + len {
            return Err(DecodeError::Short);
        }
        let value = &rest[4..4 + len];
        match attr {
            ATTR_MAPPED_ADDRESS => mapped = Some(plain_address(value)),
            ATTR_XOR_MAPPED_ADDRESS | ATTR_XOR_MAPPED_ADDRESS_OLD if !classic => {
                xor_mapped = Some(xor_address(value));
            }
            ATTR_OTHER_ADDRESS | ATTR_CHANGED_ADDRESS => other = plain_address(value).ok(),
            ATTR_ERROR_CODE if value.len() >= 4 => {
                error = Some(u16::from(value[2] & 0x07) * 100 + u16::from(value[3]));
            }
            _ => {}
        }
        rest = rest.get(4 + padded..).unwrap_or(&[]);
    }
    match kind {
        BINDING_SUCCESS => {}
        BINDING_ERROR => return Err(DecodeError::ServerError(error.unwrap_or(0))),
        _ => return Err(DecodeError::Unrelated),
    }
    let mapped = match (xor_mapped, mapped) {
        (Some(addr), _) | (None, Some(addr)) => addr?,
        (None, None) => return Err(DecodeError::NoMappedAddress),
    };
    if !usable(mapped) {
        return Err(DecodeError::Unusable);
    }
    Ok(BindingResponse { mapped, other })
}

/// A mapped address that could be our public endpoint.
#[must_use]
pub fn usable(addr: SocketAddrV4) -> bool {
    let ip = addr.ip();
    addr.port() != 0 && !ip.is_unspecified() && !ip.is_broadcast() && !ip.is_multicast()
}

fn plain_address(value: &[u8]) -> Result<SocketAddrV4, DecodeError> {
    if value.len() < 8 {
        return Err(DecodeError::Short);
    }
    if value[1] != FAMILY_IPV4 {
        return Err(DecodeError::NotIpv4);
    }
    let port = u16::from_be_bytes([value[2], value[3]]);
    let ip = Ipv4Addr::new(value[4], value[5], value[6], value[7]);
    Ok(SocketAddrV4::new(ip, port))
}

fn xor_address(value: &[u8]) -> Result<SocketAddrV4, DecodeError> {
    let plain = plain_address(value)?;
    let cookie = MAGIC_COOKIE.to_be_bytes();
    let port = plain.port() ^ u16::from_be_bytes([cookie[0], cookie[1]]);
    let ip = u32::from(*plain.ip()) ^ MAGIC_COOKIE;
    Ok(SocketAddrV4::new(Ipv4Addr::from(ip), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: TransactionId = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];

    fn response(kind: u16, cookie: u32, attrs: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (attr, value) in attrs {
            body.extend_from_slice(&attr.to_be_bytes());
            body.extend_from_slice(&u16::try_from(value.len()).unwrap().to_be_bytes());
            body.extend_from_slice(value);
            while body.len() % 4 != 0 {
                body.push(0);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&u16::try_from(body.len()).unwrap().to_be_bytes());
        out.extend_from_slice(&cookie.to_be_bytes());
        out.extend_from_slice(&ID);
        out.extend_from_slice(&body);
        out
    }

    fn addr_value(addr: SocketAddrV4, xor: bool) -> Vec<u8> {
        let (mut port, mut ip) = (addr.port(), u32::from(*addr.ip()));
        if xor {
            port ^= 0x2112;
            ip ^= MAGIC_COOKIE;
        }
        let mut v = vec![0, FAMILY_IPV4];
        v.extend_from_slice(&port.to_be_bytes());
        v.extend_from_slice(&ip.to_be_bytes());
        v
    }

    #[test]
    fn request_layout() {
        let req = binding_request(&ID, ChangeRequest::default());
        assert_eq!(req.len(), 20);
        assert_eq!(&req[..4], &[0, 1, 0, 0]);
        assert_eq!(&req[4..8], &MAGIC_COOKIE.to_be_bytes());
        let req = binding_request(&ID, ChangeRequest { ip: true, port: true });
        assert_eq!(req.len(), 28);
        assert_eq!(&req[20..], &[0, 3, 0, 4, 0, 0, 0, 6]);
    }

    #[test]
    fn xor_mapped_wins_over_mapped() {
        let real = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 40001);
        let decoy = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 1), 1);
        let msg = response(
            BINDING_SUCCESS,
            MAGIC_COOKIE,
            &[
                (ATTR_MAPPED_ADDRESS, addr_value(decoy, false)),
                (ATTR_XOR_MAPPED_ADDRESS, addr_value(real, true)),
            ],
        );
        assert_eq!(decode_response(&msg, &ID).unwrap().mapped, real);
    }

    #[test]
    fn classic_server_mapped_address_and_changed_address() {
        let real = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 9), 5000);
        let other = SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 2), 3479);
        let msg = response(
            BINDING_SUCCESS,
            0xDEAD_BEEF,
            &[
                (ATTR_MAPPED_ADDRESS, addr_value(real, false)),
                (ATTR_CHANGED_ADDRESS, addr_value(other, false)),
            ],
        );
        let r = decode_response(&msg, &ID).unwrap();
        assert_eq!((r.mapped, r.other), (real, Some(other)));
    }

    #[test]
    fn errors() {
        let msg = response(BINDING_ERROR, MAGIC_COOKIE, &[(ATTR_ERROR_CODE, vec![0, 0, 4, 20])]);
        assert_eq!(decode_response(&msg, &ID), Err(DecodeError::ServerError(420)));
        let msg = response(BINDING_SUCCESS, MAGIC_COOKIE, &[]);
        assert_eq!(decode_response(&msg, &ID), Err(DecodeError::NoMappedAddress));
        let mut other = ID;
        other[0] = 99;
        let msg = response(BINDING_SUCCESS, MAGIC_COOKIE, &[]);
        assert_eq!(decode_response(&msg, &other), Err(DecodeError::Unrelated));
        assert_eq!(decode_response(&msg[..10], &ID), Err(DecodeError::Short));
        assert_eq!(
            decode_response(b"GET / HTTP/1.1\r\n\r\nabcd", &ID),
            Err(DecodeError::NotStun)
        );
        let mut v6 = vec![0, 2, 0, 1];
        v6.extend_from_slice(&[0; 16]);
        let msg = response(BINDING_SUCCESS, MAGIC_COOKIE, &[(ATTR_XOR_MAPPED_ADDRESS, v6)]);
        assert_eq!(decode_response(&msg, &ID), Err(DecodeError::NotIpv4));
    }

    #[test]
    fn zero_port_and_unspecified_addresses_are_rejected() {
        let bad = [
            SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 0),
            SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 40001),
            SocketAddrV4::new(Ipv4Addr::BROADCAST, 40001),
        ];
        for addr in bad {
            for (attr, xor, cookie) in [
                (ATTR_XOR_MAPPED_ADDRESS, true, MAGIC_COOKIE),
                (ATTR_MAPPED_ADDRESS, false, MAGIC_COOKIE),
                (ATTR_MAPPED_ADDRESS, false, 0xDEAD_BEEF),
            ] {
                let msg = response(BINDING_SUCCESS, cookie, &[(attr, addr_value(addr, xor))]);
                assert_eq!(
                    decode_response(&msg, &ID),
                    Err(DecodeError::Unusable),
                    "{addr} {attr:#x}"
                );
            }
        }
    }

    #[test]
    fn truncated_attribute() {
        let real = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 1);
        let mut msg = response(
            BINDING_SUCCESS,
            MAGIC_COOKIE,
            &[(ATTR_XOR_MAPPED_ADDRESS, addr_value(real, true))],
        );
        // Claim a longer attribute than the body holds.
        msg[23] = 40;
        assert_eq!(decode_response(&msg, &ID), Err(DecodeError::Short));
    }
}
