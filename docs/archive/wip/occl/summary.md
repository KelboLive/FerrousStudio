# The occlusion cull: passes, draws and ms it removes

Evidence for the occlusion half of the layer cull (`crates/ferrous-render/src/lib.rs`, the same pass
that carries `port/layer-cull`'s "cannot paint" predicate). Raw rows: `runs.txt`, one JSON per row
next to this file.

## Shape

`render_bench` scene `occl`, **dev** profile, 5 s measured after a 4 s warm-up, **sequential**, one
process at a time, RTX 4070 Ti SUPER / Dx12, 60 fps loop. A 1920x1080 canvas composed at
**1280x720** (preview only, no encoder). Bottom-up: `N` full-canvas 1920x1080 TestPattern layers, each
with the three-step chain (colour correction + chroma key + LUT, fused to one pass), so each is one
filter pass every frame; one **provably opaque full-canvas cover** above them; one filtered 320x180
TestPattern overlay above the cover, which keeps the frame a full compose (a filtered layer is not
damage-tile safe), so `layer draws` stays one draw per layer and the composite's whole cost is paid.

`FERROUS_BENCH_OCCLUDED_LAYERS` = N, `FERROUS_BENCH_OCCLUDER` = `color` (one still opaque frame),
`pattern` (a live opaque frame - a new buffer every tick), `none`, `half`, `alpha`, `multiply`.
`FERROUS_NO_LAYER_CULL=1` is the "before" build on the same binary.

## Passes per frame (cull on vs off, same binary)

| N | cover | filter passes/frame | layer draws | compose GPU ms/frame |
|---:|---|---|---|---|
| 1 | color | **2.00 -> 1.00** | **3.00 -> 2.00** | 0.04 -> 0.01 |
| 3 | color | **4.00 -> 1.00** | **5.00 -> 2.00** | 0.07 -> 0.01 |
| 6 | color | **7.00 -> 1.00** | **8.00 -> 2.00** | 0.10 -> 0.01 |
| 1 | pattern | 2.00 -> 1.00 | 3.00 -> 2.00 | 0.04 -> 0.02 |
| 3 | pattern | 4.00 -> 1.00 | 5.00 -> 2.00 | 0.07 -> 0.02 |
| 6 | pattern | 7.00 -> 1.00 | 8.00 -> 2.00 | 0.10 -> 0.02 |
| 6 | none (control) | 7.00 -> 7.00 | 7.00 -> 7.00 | 0.12 / 0.09 |

One filter pass and two draws remain in every culled row: the cover and the visible filtered overlay.
The control row (no cover) is counter-identical with the cull on and off, i.e. nothing is removed when
there is nothing to prove.

Every row above: frame-interval `sd <= 0.21 ms`, renderer `GPU: RTX 4070 Ti SUPER (Dx12)` (no CPU
fallback). A first batch was taken while another lane's bench was still draining: its frame-interval
`sd` was 1.6-31.7 ms and its `work mean` swung 40 % with the counters unchanged, so none of it is
quoted - it was re-run above (`runs.txt` keeps both, the retries marked).

## Exclusions, live (cull ON, N=3, `sd <= 0.21`)

| cover | filter passes | layer draws | verdict |
|---|---:|---:|---|
| none | 4.00 | 4.00 | nothing to cull |
| half (covers the top-left quarter) | 4.00 | 5.00 | not covered, kept |
| alpha 254 (one byte below opaque) | 4.00 | 5.00 | not provable, kept |
| multiply (still) | 4.00 | 5.00 | mixes with what is under it, kept |
| pattern-multiply (live) | 4.00 | 5.00 | same, live |

## The passes' GPU cost (in-process, ignored test)

`cargo test -p ferrous-render --lib -- --ignored --nocapture occlusion_cull_pass_cost` - `G` fused
1080p chain passes in one frame (two layers never fuse), 200 timed frames after 20 warm-up, median of
three runs:

```
0 filtered 1080p layer(s) in one frame: 0.008 ms/frame
1 filtered 1080p layer(s) in one frame: 0.081 ms/frame   (0.076-0.082 across runs)
3 filtered 1080p layer(s) in one frame: 0.114 ms/frame   (0.103-0.121)
6 filtered 1080p layer(s) in one frame: 0.173 ms/frame   (0.169-0.173)
```

So removing `G` passes saves **0.073 ms/frame at G=1, 0.106 at G=3, 0.165 at G=6**; each further
layer is ~0.017 ms (independent passes overlap on the GPU; a second pass *inside* one chain costs
~0.028, `PERF-3D-ENGINE.md` 1).

## What that adds up to

3D GPU per frame, measured terms only (filter passes above + the composite delta in the row):

| G covered filtered layers | filter passes | composite draw | total | at 60 fps |
|---:|---:|---:|---:|---:|
| 1 | 0.073 | 0.03 | **0.10 ms/frame** | **6.2 ms/s** |
| 3 | 0.106 | 0.06 | **0.17 ms/frame** | **10.0 ms/s** |
| 6 | 0.165 | 0.09 | **0.26 ms/frame** | **15.3 ms/s** |

The same rows also stop the upload: at N=6 with a still cover the pipe line reads sources **56 -> 8
MB**, texture cache **48 -> 4 MB**, VRAM **110 -> 19 MB**, `layer bind groups created` **2121 -> 302**,
and the frame's whole CPU stage (`work mean`, which includes the bench's own six full-canvas
TestPattern sources) **12.12 -> 9.22 ms**.

## The proof's own cost

`cargo test -p ferrous-render --lib -- --ignored --nocapture occluded_cover_proof_cost`:

```
1080p cover alpha proof: cold 0.201 ms/picture (median 0.160), cached 0.0047 ms/picture
```

- a **still** cover is scanned once per buffer and then hits `OpaqueMemo`: 0.005 ms/frame, i.e. free;
- a **live** cover (a new 8 MB buffer every frame - a CPU capture path) pays the scan every frame:
  0.16-0.20 ms, which is the 8 MB read at memory bandwidth on 8 rayon threads. The rows show the net:
  at N=6 `work mean` 12.27 -> 10.47 ms (the uploads and filter plans the cull removes are worth more
  than the scan), and at N=1 on 5.15/5.65 vs off 4.87/5.38 ms - inside the spread, i.e. not resolved
  either way;
- a **shared GPU texture** cover (the zero-copy DXGI/WGC path) is never proved and never scanned.

Nothing is scanned at all unless a cover's box already provably contains a layer's whole box: the
transform tests run first (`occludes`).
