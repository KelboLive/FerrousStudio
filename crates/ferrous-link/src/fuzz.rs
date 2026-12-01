//! Entry points for the cargo-fuzz targets in `fuzz/`.
//!
//! This module is compiled only with the `fuzzing` feature; it is not part of the normal API. Each
//! function takes untrusted bytes and must return without panicking (a panic is a fuzz finding).

use std::io::Cursor;
use std::sync::atomic::AtomicBool;

/// Length-prefixed framing, both the plain and the interruptible reader.
pub fn read_raw(data: &[u8]) {
    let _ =
        crate::protocol::read_raw_limited(&mut Cursor::new(data), crate::protocol::MAX_HANDSHAKE);
    let _ = crate::protocol::read_raw_interruptible(
        &mut Cursor::new(data),
        crate::protocol::MAX_HANDSHAKE,
        &AtomicBool::new(false),
        None,
    );
}

/// The sender's `Hello` JSON.
pub fn hello(data: &[u8]) {
    let _ = serde_json::from_slice::<crate::protocol::Hello>(data);
}

/// A discovery beacon.
pub fn announcement(data: &[u8]) {
    let _ = serde_json::from_slice::<crate::discovery::Announcement>(data);
}

/// The AEAD open path with a fixed key: arbitrary ciphertext and tags.
pub fn cipher_open(data: &[u8]) {
    let mut cipher = crate::protocol::Cipher::new(Some([0x42; 32]), 0);
    let _ = cipher.open(data.to_vec());
}

/// The JPEG/stream frame header parser.
pub fn codec_header(data: &[u8]) {
    let _ = crate::codec::parse_header(data);
}

/// A PAKE share or confirmation arriving from the peer.
pub fn pake(data: &[u8]) {
    if let Ok((_, state)) = crate::pake::start_sender("1234", b"ferrous-link-fuzz") {
        let _ = crate::pake::finish_sender(state, data);
    }
    if let Ok((_, state)) = crate::pake::start_receiver("1234", b"ferrous-link-fuzz") {
        let _ = crate::pake::finish_receiver(state, data);
    }
}
