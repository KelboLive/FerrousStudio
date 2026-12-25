# SUPERSEDED: the 2026-12-08 link-soak artifacts before the static-rate rework

The archived runs in this directory predate two working-tree fixes and must not be quoted as the
current static-encode evidence. They are kept as history; nothing here was deleted.

## What changed

1. **The harness was measuring itself.** `link_soak.rs` pushed a fresh static redraw once a second
   and then went back to the older `static_base` frame. Those are two different `Arc` identities, so
   the JPEG dispatcher encoded **twice** per second even though the docs define a still picture as
   **one real encode/s** (`docs/archive/wip/link-soak/REPORT.md:80` and `:170`;
   `CHECKLIST.md:75`; `AUDIT-LINK.md:522`). The harness now keeps one `static_current` frame and
   replaces it once a second, which is what its own comment always claimed.
2. **The gate compared the observed 2/s with a 2/s ceiling.** The old rule was
   `mean <= MaxStaticEncodesPerSec` (2.0). The current rule uses the documented target of **1/s** and
   asserts per window (`frames <= ceil(target x seconds) + 1`) and over the run
   (`frames <= target x seconds + 1`); the 2/s ceiling is still enforced separately. See
   `tools/soak-link.ps1` `Get-StaticRateVerdict`.

## Why each archived number is no longer comparable

| archived file | still valid | no longer comparable |
|---|---|---|
| `dev-120s-report.txt` / `.json` | connect/reconnect/stale-frame/latency/memory/audio/queue/shed/quality gates; `receiver end state` `live` at 119.04 s | `static encode rate 2.00/s` is the doubled harness value. Its `state flips on a dead transport` is **UNMEASURED** because the old script indexed `$recvLines` before the post-run analysis built it - the 60 s run is the "after" for that fix |
| `dev-final-60s-report.txt` / `.json` | `state flips on a dead transport` PASS at 0.01 s and every non-static gate | `static encode rate 2.00/s` is doubled; its per-sent-picture byte average includes the extra static encodes |
| `plane-source-bgra-report.txt` / `.json` | `encode plane source` PASS, 0 YCbCr / 1575 BGRA - the negative control | `static encode rate 2.00/s` is doubled; the **378,285** average bytes/picture was measured with that doubled static mix. The plane-path result is the 0/1575 split, not the average |
| `plane-source-nv12-report.txt` / `.json` | `encode plane source` PASS, 1577 YCbCr / 0 BGRA; every other enforced gate passes | `RESULT=FAIL` came **only** from the pre-rework static rule (`mean 2.00/s`, `max 2.002/s` against a 2.00/s ceiling). It is not an NV12 failure. Its **378,703** average bytes/picture also includes the doubled static mix |

The **+418 bytes/picture (+0.11 %)** NV12-vs-BGRA delta from the pair above was a same-mix A/B and
still says the plane path does not save wire bytes; L3's saving is CPU/read-back. Do not compare the
absolute averages (`378,285` / `378,703`) with a post-fix run.

## The replacement PASS

`nv12-postfix-60s-report.txt` / `.json` is the first run under the current harness and gate:

- 60 s, 1920x1080@60, `jpeg85`, `--nv12`, open loopback link.
- `static encode rate`: **mean 1.00/s**, 11 frames over 11.00 s (target 1/s => <= 12), no window over
  target + one frame, hard ceiling 2/s - **PASS**.
- `encode plane source`: **1546 YCbCr / 0 BGRA** - **PASS**.
- `RESULT=PASS` (exit 0).

This is the artifact `docs/archive/REBUILD-PROGRESS.md`'s static-rate row now cites. The earlier four files
remain the record of the pre-fix state; use them for the state-flip "before/after" and the
plane-source counter split, not for the static rate or the absolute bytes/picture average.
