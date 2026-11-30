# Ferrous Link protocol v4: PAKE handshake design

Status: **design, not implemented.** This is the plan for removing the offline PIN-guessing weakness
described in [`LINK_THREAT_MODEL.md`](LINK_THREAT_MODEL.md) (L-1). The current protocol (v3) stays
until a v4 release; both PCs will need the same version.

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

Recommendation: **SPAKE2 or CPace**, decided after reviewing the Rust implementation. Do not
hand-roll the group or the key schedule. Evaluate `pakery-spake2` 0.6.2 (claims RFC 9382) and
`pake-cpace` 0.1.7, check their licences, audit status and dependency tree, pin the chosen one, and
add it to `deny.toml` deliberately. Avoid the pre-release `spake2 0.5.0-pre.0` unless it has been
reviewed.

Group and hash: use the implementation's recommended group (ristretto255 or P-256) and SHA-256; the
PAKE output goes through HKDF-SHA256, not directly into the AEAD.

## Handshake

```
sender (listening)                                  receiver (connecting)
  HelloV4 { proto, suite, role, sid, name, size,      |
            codec, audio, encrypted }  ─────────────▶ |
                                                     |  both run PAKE(code, transcript)
  PAKE message A  ◀──────────────────────────────────▶  PAKE message B
  derive prk = PAKE output
  k_s2r, k_r2s, k_confirm = HKDF-SHA256(prk, transcript)
  AUTH = AEAD(k_confirm, transcript_hash)  ◀────────▶  AUTH
  (verify both ways, then start frames)
```

1. The receiver connects as today. The sender sends `HelloV4` in the clear; it contains no verifier
   and no PIN.
2. Both run the PAKE with the code and a transcript that includes `HelloV4` (canonical encoding),
   both roles and the protocol version. The PAKE messages are length-prefixed and capped at a few
   kilobytes.
3. HKDF-SHA256 derives a per-direction record key and a confirmation key. The confirmation is an
   AEAD-sealed hash of the transcript, sent by each side and verified before any video/audio.
4. The record layer is unchanged: ChaCha20-Poly1305, a 12-byte nonce made of a direction byte and a
   64-bit counter, fresh keys per connection. Frames and REPEAT/PING/PONG messages keep their
   current format.
5. No-PIN links skip the PAKE and use the plaintext path, with `encrypted: false`.

The current v3 `Hello`/`AUTH`/`salt` fields are removed in v4. Bump `PROTO_VERSION` to 4; the
receiver's existing version check gives the "install the same build on both PCs" message.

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

## Implementation plan

1. Add the chosen PAKE crate (pin, licence, `deny.toml`), behind a small `pake` module that exposes
   `start(role, code, transcript) -> (message, state)` and `finish(state, peer_message) -> keys`.
2. Add `HelloV4` and the PAKE/confirmation messages to `protocol.rs`; cap them with
   `MAX_HANDSHAKE`.
3. Rewrite the sender/receiver handshakes to run PAKE when `encrypted`, derive the record keys, and
   verify confirmation both ways. Keep the no-PIN path.
4. Tests:
   - PAKE test vectors from the RFC/implementation, if available.
   - Correct code connects; wrong code fails both directions.
   - A tampered `Hello` field fails confirmation.
   - A simulated MITM (two PAKE runs with different peers) fails.
   - Malformed PAKE messages and random bytes never panic.
   - Existing exact-pixel lossless/JPEG Link tests still pass.
5. Release as protocol v4 (minor version); 1.0.x peers get the existing "different version" message.
   No v3 fallback for PIN links: falling back would reintroduce L-1.

## Open decisions

- SPAKE2 vs CPace after a crate review; group choice.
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
