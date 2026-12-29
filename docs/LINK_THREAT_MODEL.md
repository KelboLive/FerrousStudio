# Ferrous Link threat model

Ferrous Link sends video and audio between two Ferrous Studio instances on a local network: usually a
gaming PC (the **sender**) to a streaming PC (the **receiver**). This document describes what it
protects, what it does not, and the attacks that were considered. It is meant to be read with
[`ARCHITECTURE.md`](ARCHITECTURE.md) and the code in `crates/ferrous-link`.

## Deployment and trust boundaries

```
  Gaming PC (sender)                         LAN                          Streaming PC (receiver)
  ┌──────────────────────┐        UDP 47777 discovery beacons        ┌──────────────────────┐
  │ Ferrous Studio       │  ───────────────────────────────────────▶ │ Ferrous Studio       │
  │ listens on TCP 47778 │                                           │ connects to the      │
  │                      │  ◀──────── TCP + SPAKE2 ────────────────▶ │ sender               │
  └──────────────────────┘                                           └──────────────────────┘
```

- The sender listens on a TCP port (47778 by default) and multicasts a discovery beacon every second
  on UDP 47777 (group `239.255.77.77`).
- The receiver connects to an address it typed, or to one learned from discovery or from a previous
  session.
- The receiver drives the handshake: it connects, reads the sender's `Hello`, and the two sides run a
  SPAKE2 exchange over the pairing code. The sender starts sending frames after that.

The LAN is treated as **untrusted**. Anyone on it can sniff broadcast traffic, send UDP packets,
open TCP connections to the sender, and see their own traffic. The internet is not a trust boundary
here: Ferrous Link does not listen on a public address by default, but a forwarded port or a flat
network (some VPNs) extends the same risks.

## Assets

| Asset | Why it matters |
|---|---|
| The video and audio stream | May contain a desktop, a game, a camera, notifications, or a microphone. |
| The pairing PIN | Protects the stream; its low entropy is the main weakness. |
| Sender and computer names, resolution, codec | Metadata that reveals what is being shared and which PC is sharing it. |
| Availability of the sender and receiver | A flood or a malformed packet must not stop a recording or stream. |
| Integrity of the picture | A receiver must not show an attacker's picture as if it were the sender's. |

## Protocol summary

- Discovery beacons are **plaintext JSON** and unauthenticated. They carry an id, the sender and
  computer names, the TCP port, codec, size, frame rate, and whether a PIN is set.
- The sender opens the connection with a **plaintext `Hello`**: protocol version, names, size, frame
  rate, codec, audio flag, `encrypted`. The whole serialized `Hello` is the associated data for the
  handshake, so changing an announced field fails the confirmation.
- If a PIN is set, both sides run **SPAKE2** (ristretto255 suite of `pakery-spake2` 0.6.2) over the
  pairing code: the sender is party A, the receiver party B, and the code is the low-entropy secret
  shared out of band. No offline-verifiable value is sent, and the per-connection ephemeral secrets
  give forward secrecy. Record keys derive from the PAKE session key with
  `SHA-256("ferrous-link-v4/" + label + "|" + session)` labels, and the records use
  **ChaCha20-Poly1305** with a 12-byte nonce made of a direction byte and a 64-bit counter. The
  counter restarts at zero for each connection; the session key is fresh for each connection, so keys
  are per-connection.
- With no PIN, the messages are plaintext and anyone who can reach the port can watch.

## Findings

| ID | Severity | Finding | Status |
|---|---|---|---|
| L-1 | **High** | A 4-digit PIN can be guessed offline from one captured handshake. | **Fixed**: protocol v4 uses SPAKE2 (ristretto255 suite); no offline verifier is sent. A short code is still online-guessable, bounded by the rate cap. |
| L-2 | **High** | A PIN-protected receiver accepted a sender that announced `encrypted: false`. | **Fixed**: the receiver now requires the sender's encryption to match its PIN. |
| L-3 | **High** | If the OS random generator failed, the salt became all zeroes and every connection reused a key and nonce sequence. | **Fixed**: randomness failures fail closed; v4 uses fresh PAKE ephemeral secrets per connection. |
| L-4 | **Medium** | A stranger could make a handshake allocate up to 64 MB before authenticating. | **Fixed**: handshake messages are capped at 64 KB; the per-IP cap bounds attempts. |
| L-5 | **Medium** | Discovery is unauthenticated: a beacon can claim any name, port and size, and reveal metadata. | Open; documented; the PIN still protects content once connected. |
| L-6 | **Medium** | No rate limiting on handshakes: an attacker can repeatedly connect and disconnect. | **Fixed**: a source IP gets 12 attempts per 10 s, on top of the 8 concurrent handshake cap. |
| L-7 | **Medium** | The PIN field accepted one character; a weak PIN is easy to guess. | Mitigated: shorter than 8 characters is flagged, and **Generate** creates a 12-character code. |
| L-8 | Low | A captured session can be decrypted later if the PIN is learned: no forward secrecy beyond the per-connection salt. | **Fixed** for PIN links: SPAKE2 ephemeral secrets give forward secrecy. The no-PIN mode has no key at all. |
| L-9 | Low | Anyone who knows the PIN can impersonate the sender; there is no identity beyond the shared PIN. | Accepted for a two-PC LAN tool. |
| L-10 | Low | Discovery and the `Hello` metadata are not authenticated; an attacker can change the announced name or size before the handshake. | Accepted; size and frame rate are validated, and the picture is authenticated once connected. |
| L-11 | Low | The discovery `last_known` map grows with every new name and is never pruned. | **Fixed**: capped at 128 names; the live-sender map at 64. |

### L-1: offline PIN guessing (fixed in protocol v4)

v3 sent a **known-plaintext** `AUTH` sealed under a key derived only from the PIN and the public
salt. Anyone who captured one handshake could try every PIN locally. A 4-digit PIN was 10,000
SHA-256 operations: effectively instant.

v4 runs **SPAKE2** (the ristretto255 suite of `pakery-spake2`) with the code and the whole `Hello`
as associated data. No offline-verifiable value is sent; a guess needs a live handshake, bounded by
the 12-per-10-seconds per-IP cap. A very short code is still guessable online, so use **Generate** or
8+ characters, and do not expose the sender's TCP port to the internet.

### L-2: encryption downgrade

The receiver used to accept `encrypted: false` when it had a PIN configured. An attacker who could
get the receiver to connect to them (for example by spoofing a discovery beacon) could serve a
plaintext picture that looked like the sender's. The receiver now refuses the mismatch, and a
receiver without a PIN refuses an encrypted sender rather than silently downgrading.

### L-3: random salt failure

`random_hex` ignored the result of `getrandom::fill`. On failure the salt was all zeroes, so the same
PIN produced the same key on every connection and the counter nonces restarted at zero: a nonce
reuse, which breaks ChaCha20-Poly1305's guarantees. It now returns an error, and the PAKE's RNG
wrapper aborts the handshake if the OS generator fails. Protocol v4 has no salt: each connection
uses fresh SPAKE2 ephemeral secrets.

### L-4 and L-6: denial of service

The TCP listener accepts at most 8 concurrent handshakes, and one source IP may start 12
handshakes in a 10-second window. The handshake read is limited to 64 KB and each handshake has a
5-second read/write timeout. A progressive delay for repeated failures and a token bucket are still
reasonable hardening. The discovery maps are capped so a beacon flood cannot grow memory without
bound.

### L-5: discovery spoofing

Discovery is a convenience, not an identity. A beacon is an unauthenticated UDP packet; any device on
the LAN can claim to be “Gaming PC” and point at its own address. If a PIN is used and the user
verifies the sender, the content is still protected (after L-1 is addressed); without a PIN there is
no protection at all. Connecting by an explicit address avoids the spoofing surface for the address
itself, but the PIN still does the authentication.

## What is protected

- With a strong PIN: confidentiality, integrity and mutual authentication of the video and audio
  between the two PCs, plus forward secrecy from the per-connection SPAKE2 ephemeral secrets.
- With any PIN: an attacker cannot silently modify a frame; the AEAD tag fails.
- Per-connection PAKE keys prevent one captured connection's ciphertext from being replayed as
  another connection, and TCP ordering plus the counter nonce reject reordering within a connection.

## What is not protected

- The fact that a Link exists, the sender's and computer's names, resolution, frame rate and codec.
- Availability against a LAN attacker who can flood UDP or TCP.
- Identity: the PIN is the only credential; anyone with it is treated as the peer.
- The LAN itself; use a trusted network or a VPN for untrusted networks.

## Recommended next steps

1. **Done:** SPAKE2 (ristretto255 suite) in protocol v4; see [`LINK_PROTOCOL_V4.md`](LINK_PROTOCOL_V4.md).
2. Keep the pairing code long (8+ characters, or **Generate**); the online rate cap remains the
   second line of defence.
3. **Done:** the whole `Hello` is the PAKE associated data, so changing a field fails confirmation.
4. Add a progressive delay or token bucket for repeated failed handshakes (a per-IP attempt cap is
   already in place).
5. Keep the discovery maps capped when adding fields; ignore beacons with implausible names, sizes or
   ports.
6. The `Hello`/length/codec/discovery parsers have bounded random-input tests; run a real fuzzer
   (cargo-fuzz) periodically for deeper coverage.

## Verification

- Unit tests in `crates/ferrous-link/src/pake.rs` cover matching codes, mismatched codes, the session
  key and both confirmation MACs, a tampered `Hello` aad (both confirmations fail) and a simulated
  MITM that runs one PAKE with each real side (the guessed confirmations fail).
- Unit tests in `crates/ferrous-link/src/protocol.rs` cover the bounded handshake read, the record-key
  split and the cipher round trip.
- Bounded random-input tests feed malformed bytes to the length reader, the `Hello` JSON parser, the
  AEAD open path, the codec header parser and the discovery beacon parser; none may panic.
- The `fuzz/` cargo-fuzz targets run the same entry points (plus the PAKE share/confirmation
  parser) under libFuzzer in a weekly workflow, so a longer search than the unit tests is kept
  running.
- Unit tests in `crates/ferrous-link/src/receiver.rs` cover the PIN/encryption matrix.
- `crates/ferrous-link/src/sender.rs` tests the per-IP handshake limiter and its window reset.
- `crates/ferrous-link/tests/link_e2e.rs` covers a wrong PIN, a missing PIN, a PIN receiver refusing
  an unencrypted sender, a proxy that rewrites the sender's `Hello` (pairing is refused), fresh PAKE
  shares per connection and the exact-pixel lossless link.
- Manual checks: wrong PIN on both ends, one end without a PIN, discovery on a busy LAN, and a
  firewall blocking the port.

## Reporting

Report a vulnerability privately through
[GitHub security advisories](https://github.com/KelboLive/FerrousStudio/security/advisories/new), as
described in [`SECURITY.md`](../SECURITY.md).
