//! SPAKE2 (RFC 9382 construction) for the Ferrous Link pairing code.
//!
//! This uses `pakery-spake2`'s ristretto255 suite. The crate notes that ristretto255 is its own
//! suite (the RFC 9382 test vectors cover P-256), so it is not intended to pair with another
//! implementation; both ends of a Link run the same build. The construction is the vetted crate's,
//! not hand-rolled.
//!
//! The code is a low-entropy secret shared out of band. SPAKE2 turns it into a strong session key
//! without sending an offline-verifiable value; the per-connection ephemeral secrets give forward
//! secrecy. The `Hello` bytes are the associated data, so changing the announced name, size or
//! codec fails the confirmation.

use pakery_core::crypto::{CpaceGroup, Hash};
use pakery_crypto::{
    HkdfSha512, HmacSha512, Ristretto255Group, Sha512Hash, SPAKE2_M_COMPRESSED, SPAKE2_N_COMPRESSED,
};
use pakery_spake2::{PartyA, PartyAState, PartyB, PartyBState, Spake2Ciphersuite, Spake2Output};

/// Sender identity for the SPAKE2 handshake.
pub const ID_A: &[u8] = b"ferrous-sender";
/// Receiver identity for the SPAKE2 handshake.
pub const ID_B: &[u8] = b"ferrous-receiver";

/// Pinned suite for protocol v4. It mirrors `pakery_crypto::Spake2Ristretto255`: defining it here
/// means a future crate release cannot silently change the group or hash under a shipped protocol.
struct LinkSuite;

impl Spake2Ciphersuite for LinkSuite {
    type Group = Ristretto255Group;
    type Hash = Sha512Hash;
    type Kdf = HkdfSha512;
    type Mac = HmacSha512;
    const NH: usize = 64;
    const M_BYTES: &'static [u8] = &SPAKE2_M_COMPRESSED;
    const N_BYTES: &'static [u8] = &SPAKE2_N_COMPRESSED;
}

/// Sender-side SPAKE2 state.
pub struct SenderState(PartyAState<LinkSuite>);
/// Receiver-side SPAKE2 state.
pub struct ReceiverState(PartyBState<LinkSuite>);

/// The shared result. `confirmation` is this side's MAC; `verify_peer` checks the other side's.
pub struct Output {
    inner: Spake2Output,
    pub session_key: Vec<u8>,
    pub confirmation: Vec<u8>,
}

impl Output {
    /// Verifies the peer's confirmation MAC.
    pub fn verify_peer(&self, mac: &[u8]) -> anyhow::Result<()> {
        self.inner
            .verify_peer_confirmation(mac)
            .map_err(|e| anyhow::anyhow!("pairing confirmation failed: {e}"))
    }
}

fn password_scalar(pin: &str) -> anyhow::Result<<Ristretto255Group as CpaceGroup>::Scalar> {
    let hash = Sha512Hash::digest(pin.as_bytes());
    Ristretto255Group::scalar_from_wide_bytes(&hash)
        .map_err(|e| anyhow::anyhow!("pairing code could not be used: {e:?}"))
}

fn rng() -> rand_core::UnwrapErr<getrandom::SysRng> {
    rand_core::UnwrapErr(getrandom::SysRng)
}

fn output(inner: Spake2Output) -> Output {
    Output {
        session_key: inner.session_key.as_bytes().to_vec(),
        confirmation: inner.confirmation_mac.clone(),
        inner,
    }
}

/// Sender side: returns the message to send and the state to finish with the receiver's message.
pub fn start_sender(pin: &str, aad: &[u8]) -> anyhow::Result<(Vec<u8>, SenderState)> {
    let w = password_scalar(pin)?;
    let (packet, state) = PartyA::<LinkSuite>::start(&w, ID_A, ID_B, aad, &mut rng())?;
    Ok((packet, SenderState(state)))
}

/// Receiver side: returns the message to send and the state to finish with the sender's message.
pub fn start_receiver(pin: &str, aad: &[u8]) -> anyhow::Result<(Vec<u8>, ReceiverState)> {
    let w = password_scalar(pin)?;
    let (packet, state) = PartyB::<LinkSuite>::start(&w, ID_A, ID_B, aad, &mut rng())?;
    Ok((packet, ReceiverState(state)))
}

/// Finishes the sender side of the handshake.
pub fn finish_sender(state: SenderState, peer: &[u8]) -> anyhow::Result<Output> {
    Ok(output(state.0.finish(peer)?))
}

/// Finishes the receiver side of the handshake.
pub fn finish_receiver(state: ReceiverState, peer: &[u8]) -> anyhow::Result<Output> {
    Ok(output(state.0.finish(peer)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_codes_agree_and_wrong_codes_fail() {
        let aad = b"hello-transcript";
        let (pa, a) = start_sender("1234", aad).expect("sender start");
        let (pb, b) = start_receiver("1234", aad).expect("receiver start");
        let a = finish_sender(a, &pb).expect("sender finish");
        let b = finish_receiver(b, &pa).expect("receiver finish");
        assert_eq!(a.session_key, b.session_key);
        a.verify_peer(&b.confirmation).expect("receiver confirms");
        b.verify_peer(&a.confirmation).expect("sender confirms");

        let (pa, a) = start_sender("1234", aad).expect("sender start");
        let (pb, b) = start_receiver("9999", aad).expect("receiver start");
        let a = finish_sender(a, &pb).expect("sender finish");
        let b = finish_receiver(b, &pa).expect("receiver finish");
        assert_ne!(a.session_key, b.session_key);
        assert!(a.verify_peer(&b.confirmation).is_err());
        assert!(b.verify_peer(&a.confirmation).is_err());
    }

    /// The transcript is the whole `Hello`; an on-path attacker that changes one field must not
    /// just get a different key, but a confirmation the other side rejects. (SPAKE2 binds the aad
    /// into the confirmation MAC, which is verified before any traffic; the raw session key itself
    /// is not transcript-bound.)
    #[test]
    fn a_tampered_transcript_fails_confirmation() {
        let (pa, a) =
            start_sender("1234", br#"{"name":"Gaming PC","width":1920}"#).expect("sender start");
        let (pb, b) =
            start_receiver("1234", br#"{"name":"Tampered","width":1920}"#).expect("receiver start");
        let a = finish_sender(a, &pb).expect("sender finish");
        let b = finish_receiver(b, &pa).expect("receiver finish");
        assert!(a.verify_peer(&b.confirmation).is_err());
        assert!(b.verify_peer(&a.confirmation).is_err());
    }

    /// A middle party runs one PAKE with each real side and splices the shares. Without the code
    /// its guessed confirmations fail on both sessions, so no traffic is accepted.
    #[test]
    fn a_relayed_mitm_cannot_confirm() {
        let aad = b"ferrous-link/v4/hello";
        let (pa, a_state) = start_sender("1234", aad).expect("sender start");
        let (pb, b_state) = start_receiver("1234", aad).expect("receiver start");
        // The attacker's two halves, both using a guessed code.
        let (px, x_state) = start_sender("0000", aad).expect("attacker sender start");
        let (py, y_state) = start_receiver("0000", aad).expect("attacker receiver start");
        let a = finish_sender(a_state, &py).expect("sender finish");
        let b = finish_receiver(b_state, &px).expect("receiver finish");
        let x = finish_sender(x_state, &pb).expect("attacker sender finish");
        let y = finish_receiver(y_state, &pa).expect("attacker receiver finish");
        assert!(
            a.verify_peer(&y.confirmation).is_err(),
            "sender accepted the attacker"
        );
        assert!(y.verify_peer(&a.confirmation).is_err());
        assert!(
            b.verify_peer(&x.confirmation).is_err(),
            "receiver accepted the attacker"
        );
        assert!(x.verify_peer(&b.confirmation).is_err());
    }
}
