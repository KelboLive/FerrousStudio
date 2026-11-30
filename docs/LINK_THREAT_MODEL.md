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
  │                      │  ◀──────── TCP + Hello/AUTH ────────────▶ │ sender               │
  └──────────────────────┘                                           └──────────────────────┘
```

- The sender listens on a TCP port (47778 by default) and multicasts a discovery beacon every second
  on UDP 47777 (group `239.255.77.77`).
- The receiver connects to an address it typed, or to one learned from discovery or from a previous
  session.
- The receiver drives the handshake: it connects, reads the sender's `Hello`, and answers with an
  `AUTH` message. The sender starts sending frames after that.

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
  rate, codec, audio flag, `encrypted`, and a 16-byte random **salt**.
- If a PIN is set, both sides derive a key with
  `SHA-256("ferrous-link-v1|" + pin + "|" + salt)` and use **ChaCha20-Poly1305** with a 12-byte nonce
  made of a direction byte and a 64-bit counter. The counter restarts at zero for each connection;
  the salt is fresh for each connection, so keys are per-connection.
- The receiver answers with an `AUTH` message (the constant plaintext `[1, '{', '}']`) sealed under
  the key. The sender proves the PIN by decrypting it. The receiver proves the PIN to itself by
  decrypting the first frame.
- With no PIN, the messages are plaintext and anyone who can reach the port can watch.

## Findings

| ID | Severity | Finding | Status |
|---|---|---|---|
| L-1 | **High** | A 4-digit PIN can be guessed offline from one captured handshake. | Open; PIN length warning and generator added; needs a PAKE or a long random code. |
| L-2 | **High** | A PIN-protected receiver accepted a sender that announced `encrypted: false`. | **Fixed**: the receiver now requires the sender's encryption to match its PIN. |
| L-3 | **High** | If the OS random generator failed, the salt became all zeroes and every connection reused a key and nonce sequence. | **Fixed**: salt generation fails closed. |
| L-4 | **Medium** | A stranger could make a handshake allocate up to 64 MB before authenticating. | **Fixed**: handshake messages are capped at 64 KB. No per-IP rate limit yet. |
| L-5 | **Medium** | Discovery is unauthenticated: a beacon can claim any name, port and size, and reveal metadata. | Open; documented; the PIN still protects content once connected. |
| L-6 | **Medium** | No rate limiting on handshakes: an attacker can repeatedly connect and disconnect. | Open; at most 8 handshakes run at once, but new ones are accepted immediately. |
| L-7 | **Medium** | The PIN field accepted one character; a weak PIN is easy to guess. | Mitigated: shorter than 8 characters is flagged, and **Generate** creates a 12-character code. |
| L-8 | Low | A captured session can be decrypted later if the PIN is learned: no forward secrecy beyond the per-connection salt. | Accepted; document it. |
| L-9 | Low | Anyone who knows the PIN can impersonate the sender; there is no identity beyond the shared PIN. | Accepted for a two-PC LAN tool. |
| L-10 | Low | Discovery and the `Hello` metadata are not authenticated; an attacker can change the announced name or size before the handshake. | Accepted; size and frame rate are validated, and the picture is authenticated once connected. |
| L-11 | Low | The discovery `last_known` map grows with every new name and is never pruned. | Open; cap it. |

### L-1: offline PIN guessing

The `AUTH` message is a **known plaintext** sealed under a key derived only from the PIN and the
public salt. Anyone who captures one handshake — or who can make the receiver connect to them by
spoofing a discovery beacon — can try every PIN locally and check the tag. A 4-digit PIN is 10,000
SHA-256 operations: effectively instant. A short PIN therefore protects against a casual observer,
not against anyone who can capture traffic.

A slow KDF (Argon2id) raises the cost per guess but does not remove the offline oracle. The proper
fix is a password-authenticated key exchange (for example SPAKE2 or OPAQUE) so that no offline
verifier is sent, plus a longer code. Until then:

- use **Generate** (12 random hex characters, 48 bits) or a passphrase of 8+ characters;
- treat a 4-digit PIN as a speed bump, not a secret;
- do not expose the sender's TCP port to the internet.

### L-2: encryption downgrade

The receiver used to accept `encrypted: false` when it had a PIN configured. An attacker who could
get the receiver to connect to them (for example by spoofing a discovery beacon) could serve a
plaintext picture that looked like the sender's. The receiver now refuses the mismatch, and a
receiver without a PIN refuses an encrypted sender rather than silently downgrading.

### L-3: random salt failure

`random_hex` ignored the result of `getrandom::fill`. On failure the salt was all zeroes, so the same
PIN produced the same key on every connection and the counter nonces restarted at zero: a nonce
reuse, which breaks ChaCha20-Poly1305's guarantees. It now returns an error and the connection is
not started.

### L-4 and L-6: denial of service

The TCP listener accepts at most 8 concurrent handshakes, but a stranger can still make the sender
allocate a handshake buffer, parse JSON and spawn a thread, then disconnect. The handshake read is
now limited to 64 KB and each handshake has a 5-second read/write timeout. A per-IP failure delay and
a token bucket are still recommended. The discovery map should also be capped so a beacon flood
cannot grow memory without bound.

### L-5: discovery spoofing

Discovery is a convenience, not an identity. A beacon is an unauthenticated UDP packet; any device on
the LAN can claim to be “Gaming PC” and point at its own address. If a PIN is used and the user
verifies the sender, the content is still protected (after L-1 is addressed); without a PIN there is
no protection at all. Connecting by an explicit address avoids the spoofing surface for the address
itself, but the PIN still does the authentication.

## What is protected

- With a strong PIN: confidentiality and integrity of the video and audio between the two PCs, and
  the knowledge that the other side knows the same PIN.
- With any PIN: an attacker cannot silently modify a frame; the AEAD tag fails.
- Per-connection keys prevent one captured connection's ciphertext from being replayed as another
  connection (the new salt changes the key), and TCP ordering plus the counter nonce reject
  reordering within a connection.

## What is not protected

- The fact that a Link exists, the sender's and computer's names, resolution, frame rate and codec.
- Availability against a LAN attacker who can flood UDP or TCP.
- Identity: the PIN is the only credential; anyone with it is treated as the peer.
- Past traffic if the PIN is later learned (no forward secrecy).
- The LAN itself; use a trusted network or a VPN for untrusted networks.

## Recommended next steps

1. Replace the PIN/SHA-256 handshake with a PAKE (SPAKE2 or OPAQUE) and bump the protocol version;
   keep ChaCha20-Poly1305 for the record layer.
2. If a PAKE is too large a change, switch to Argon2id with a memory cost that makes 10,000 guesses
   expensive, and require a minimum of 8 characters (ideally a generated code).
3. Bind the whole `Hello` transcript (names, size, codec, version) into the key derivation or the
   AEAD associated data, so the plaintext metadata cannot be changed without detection.
4. Add a per-IP failure delay and a token bucket to the handshake accept loop, and cap the discovery
   maps.
5. Cap the `last_known` and `seen` maps, and ignore beacons with implausible names, sizes or ports.
6. Fuzz the `Hello` JSON parser, the length-prefixed reader and the codec header parser. The codec
   already has hostile-input tests; extend them to the handshake.

## Verification

- Unit tests in `crates/ferrous-link/src/protocol.rs` cover the bounded handshake read and the
  non-zero random salt.
- Unit tests in `crates/ferrous-link/src/receiver.rs` cover the PIN/encryption matrix.
- `crates/ferrous-link/tests/link_e2e.rs` covers a wrong PIN, a missing PIN, and (new) a
  PIN-protected receiver refusing an unencrypted sender.
- Manual checks: wrong PIN on both ends, one end without a PIN, discovery on a busy LAN, and a
  firewall blocking the port.

## Reporting

Report a vulnerability privately through
[GitHub security advisories](https://github.com/KelboLive/FerrousStudio/security/advisories/new), as
described in [`SECURITY.md`](../SECURITY.md).
