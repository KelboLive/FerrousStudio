# Ferrous Link protocol v4: PAKE handshake design

Status: **implemented on `main`; ships in the next release.** Protocol v4 replaces the v3
PIN/SHA-256 handshake with SPAKE2, using the ristretto255 suite of `pakery-spake2` 0.6.2. Both PCs
must run the same build; older peers get the existing "different version" message. There is
deliberately no v3 fallback for PIN links.

## Why change

In v3 the receiver answers a `Hello` with a known-plaintext `AUTH` message sealed under
`SHA-256("ferrous-link-v1|pin|salt")`. Anyone who sees that handshake — or who can make the receiver
connect to them by spoofing a discovery beacon — can try every PIN locally and check the tag. A
4-digit PIN is 10,000 SHA-256 operations. Rate limiting helps online guessing but cannot fix an
offline verifier.

A password-authenticated key exchange (PAKE) removes the verifier: the transcript reveals nothing
that can be checked offline, so each guess requires an online interaction. Combined with the
existing per-IP limit and a longer code, that makes a short pairing code meaningful.

## Requirements

- Two PCs on a LAN, one code shared out of band; no account, server or PKI.
- No offline dictionary attack; online guesses are rate-limited.
- Session confidentiality and integrity with ChaCha20-Poly1305, as today.
- Forward secrecy: learning the code later must not decrypt past sessions.
- Bind the `Hello` metadata (names, sizes, codec, roles, versions) to the handshake so it cannot be
  altered.
- Keep the no-PIN "open link" mode as a plaintext link; a PIN link is always PAKE.
- A clear error when the other PC runs an older protocol; no silent downgrade.

## PAKE choice

A **balanced PAKE** fits: both sides know the same code and neither has a stored verifier. The
candidates:

| Option | Notes |
|---|---|
| **SPAKE2** (RFC 9382) | Simple two-message balanced PAKE; good library support; no server state. |
| **CPace** (RFC 9497) | Balanced PAKE designed for low-entropy secrets; simple transcript; good fit for a LAN code. |
| OPAQUE | Augmented PAKE; needs a registration record/server role. More machinery than a two-PC link needs. |

Recommendation: **SPAKE2**, implemented with `pakery-spake2` 0.6.2 and `pakery-crypto`'s
ristretto255 group. The crate is MIT/Apache-2.0; its dependencies are covered by `deny.toml`. CPace
was the alternative. No group or key schedule is hand-rolled.

**Suite note.** The crate calls its ristretto255 configuration its own suite: the RFC 9382 test
vectors cover the P-256 suite, and ristretto255's `M`/`N` constants are derived from SHA-512 labels
with `from_uniform_bytes`, not the RFC 9380 `hash_to_curve` method. That is a statement about
cross-implementation interoperability, not about the security of the construction: the points are
still nothing-up-my-sleeve group elements with unknown discrete logs. Ferrous Link only ever pairs
two copies of the same build, so both sides use the same suite and there is no third-party peer to
interoperate with. The tests below demonstrate the security properties we rely on (fresh shares, no
offline verifier, transcript-bound confirmation). If a future version needs to pair with another
implementation, switch to the crate's P-256 suite — its wire format and `w` derivation differ, so
that would be a new protocol version.

Group and hash: ristretto255 with SHA-512 for SPAKE2, as in the crate's suite. The session key is
split with SHA-256 domain labels into the two record keys; no separate HKDF is used.

## Handshake

```
sender (listening)                                  receiver (connecting)
  HelloV4 { proto, name, size, codec, audio,          |
            encrypted }  ───────────────────────────▶ |  the exact bytes are the PAKE aad
                                                     |  sender = SPAKE2 party A, receiver = B
  PAKE_A (SPAKE2 share)  ───────────────────────────▶ |
  PAKE_B (SPAKE2 share)  ◀─────────────────────────── |
  CONFIRM_A (SPAKE2 MAC) ───────────────────────────▶ |
  CONFIRM_B (SPAKE2 MAC) ◀─────────────────────────── |
  k_s2r, k_r2s = SHA-256("ferrous-link-v4/…" | session_key)
  (verify both MACs, then start frames)
```

1. The receiver connects as today. The sender sends `HelloV4` in the clear; it contains no verifier
   and no PIN. The receiver keeps the exact bytes as the PAKE associated data.
2. The sender is SPAKE2 party A and the receiver party B. The two shares and the two confirmation
   MACs are length-prefixed and capped by `MAX_HANDSHAKE` (64 KB).
3. SPAKE2 produces a session key and a mutual confirmation MAC. Each side sends its MAC and verifies
   the other's before any video/audio. The session key is split with SHA-256 domain labels into the
   two record keys.
4. The record layer is unchanged: ChaCha20-Poly1305, a 12-byte nonce made of a direction byte and a
   64-bit counter, fresh keys per connection. Frames and REPEAT/PING/PONG messages keep their
   current format.
5. No-PIN links skip the PAKE and use the plaintext path, with `encrypted: false`.

The v3 `Hello`/`AUTH`/`salt` fields are removed in v4. `PROTO_VERSION` is 4; the receiver's version
check gives the "install the same build on both PCs" message.

## Security properties

- **No offline verifier.** A captured transcript is not testable against a candidate code; a guess
  needs a live handshake. The per-IP limit (12 per 10 s) and the 8-pending cap bound online attempts.
- **Forward secrecy.** PAKE ephemeral secrets are dropped when the handshake finishes; a later code
  compromise does not decrypt recorded sessions.
- **Metadata binding.** Names, sizes, codec and roles are in the transcript; a changed field fails
  key confirmation. The remaining metadata is still visible in the clear on the LAN (as today).
- **MITM.** An active attacker gets one online guess per handshake and no offline check. A wrong
  code fails confirmation; no partial connection.
- **DoS.** PAKE adds a small CPU cost per handshake; the existing rate limit, 64 KB handshake cap
  and pending cap remain. A malformed PAKE message is rejected before any large allocation.
- **Residual risk.** A very short code is still guessable online; use at least 8 characters or the
  **Generate** button (12 random hex characters), and keep the rate limit. No identity beyond the
  shared code; no forward secrecy for the no-PIN mode (there is no key).

## Implementation

1. `crates/ferrous-link/src/pake.rs` wraps `pakery-spake2` with start/finish helpers and
   the record-key split.
2. `Hello` v4 carries the metadata; `PROTO_VERSION` is 4. The PAKE shares and confirmation MACs are
   capped by `MAX_HANDSHAKE`.
3. The sender (party A) and receiver (party B) run the PAKE when `encrypted`; the no-PIN path stays
   plaintext. The record ciphers use the split keys.
4. Tests cover matching and mismatched codes, the session key and both MACs, the PIN/encryption
   matrix, wrong and missing PINs, a PIN receiver refusing an unencrypted sender, fresh PAKE shares
   per connection, and the exact-pixel lossless/JPEG links.
5. The transcript binding is tested twice: a unit test changes the `Hello` aad on one side and
   checks both confirmations fail, and the end-to-end test connects the receiver through a proxy
   that rewrites the sender's `Hello` (no picture, "pairing confirmation failed"). A simulated
   MITM runs one PAKE with each real side and checks that the guessed confirmations fail on both.
6. The cargo-fuzz targets in `fuzz/` exercise the framing, `Hello`, discovery, AEAD, codec-header
   and PAKE parsers every week. A P-256 suite would add RFC 9382 known-answer vectors, but it is a
   new wire format and `w` derivation, so it belongs to a future protocol version.
7. Protocol v4 has no v3 fallback for PIN links; falling back would reintroduce L-1.

## Open decisions

- Whether to require a minimum code length in the UI (currently a warning plus **Generate**) or to
  generate a code by default.
- Whether v4 keeps a plaintext no-PIN mode or requires a code for every link. Keeping it preserves
  the current convenience; the UI already says anyone on the network can watch.
- Whether to add a progressive delay on repeated failures in addition to the 12/10 s cap.

## References

- RFC 9382 — SPAKE2, a Password-Authenticated Key Exchange.
- RFC 9497 — CPace, a balanced PAKE.
- OPAQUE (augmented PAKE) for comparison; not proposed here.
- [`LINK_THREAT_MODEL.md`](LINK_THREAT_MODEL.md) — the findings this addresses.
