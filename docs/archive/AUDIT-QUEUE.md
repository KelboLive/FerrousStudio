# Audit rotation queue — 2026-12-08 (night)

The owner asked for the whole app combed for dead code, leaks, overhead, 3D GPU usage and
inconsistencies, with every lane rotated onto the next item as it finishes. This is the queue.
Each item is a **separate lane**, read-only unless it says otherwise, and every finding needs a
number or it does not make the list.

## In flight

| lane | scope | deliverable |
|---|---|---|
| ring clamp | `cap <= ring - 2`, zero-VRAM | code + before/after `slot_busy` |
| 3D GPU passes | every pass per frame, what requires it | `AUDIT-GPU-PASSES.md` |
| VRAM ledger | every texture/buffer/pool, lifetime | `AUDIT-VRAM.md` |
| CPU hot paths | per-frame work, the idle verdict | `AUDIT-CPU.md` |
| text scaling | dock resize distortion | `AUDIT-TEXT-SCALING.md` + fixes |
| handles / threads / IO | per cycle counts | `AUDIT-HANDLES.md` |
| capture | copies per frame per source kind | `AUDIT-CAPTURE.md` |
| encode / output | copies end to end, per-packet | `AUDIT-OUTPUT.md` |
| audio | callback allocation-free? | `AUDIT-AUDIO.md` |
| persistence / startup | save cost, cold start | `AUDIT-PERSISTENCE.md` |
| dead code | unused items, dead switches | `HUNT-DEAD-CODE.md` + safe removals |
| inconsistencies | constants, strings, units, docs | `HUNT-INCONSISTENCIES.md` + safe fixes |
| shared ring | does the classic app request a ring it never reads | `HUNT-SHARED-RING.md` |
| present / repaint | per-frame tail, what requests 42 redraws/s | `HUNT-PRESENT.md` |
| RSS composition | where 359 MB actually is | `HUNT-RSS.md` |

## Next in rotation (as each lane finishes)

1. **Panic and swallowed-error sweep** — `unwrap`/`expect`/`let _ =` on production paths, and
   `if let Ok(..)` that drops a failure. The class of thing that turns a bug into a mystery.
   Deliverable: `HUNT-PANICS.md`, with each site's reachability argued.
2. **Pipeline cache per device** — C shared the device between canvases but pipelines are still
   per renderer, so a vertical toggle still costs ~3.4 ms of compilation. Hoist the pipeline set
   onto the device; prove the second toggle creates zero.
3. **Logging in hot paths** — the log reached 1.7 MB. Find any `info!`/`warn!` with formatting on
   a per-frame or per-picture path, and what it costs.
4. **WGPU backend A/B** — the app pins DX12 (`main.rs`). `render_bench` on Vulkan vs DX12 for the
   heavy rows; a swapchain/present difference would show up in the present path.
5. **Cursor overlay per frame** — the overlay pass, its texture upload, and what a still cursor
   still costs (it is in `force_base`'s reasoning and in the static-skip triggers).
6. **Per-frame settings clones in the docks** — if `app/` clones `Settings` or the collection to
   draw a dock, that is per-frame work for a per-change event. (May be covered by the CPU audit;
   check before duplicating.)
7. **Undo/history footprint** — how many snapshots the editor keeps, their size, and whether a
   long session grows without bound. (May be covered by RSS; check first.)
8. **Test-suite cost** — the gate takes ~10 minutes; the FFI ABI suite alone is 190 s. Which
   tests are slow for no reason, and which are timing-sensitive (`accept_polls`, the idle gate
   were both fixed tonight).
9. **Binary and cold start** — 69.9 MB static-CRT build; what dominates the size, and what the
   first frame waits on.

## Rules for every lane

- **A number per finding**, or it is not a finding.
- **Report and rank**; fix only what is unambiguous and safe, and say what you proved.
- **Never edit a file another lane owns** — check `git status` first.
- Bench runs are dev-profile, short, sequential; say when the GPU was contended.
- No release build, no app launch.
