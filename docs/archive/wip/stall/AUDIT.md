# AUDIT — the keyed-mutex / fence handshake and the 95.8 % "stalled preview" run

**Scope:** the retry/spin behaviour around `AcquireSync`/`ReleaseSync`, the engine shared-fence lease,
the stall watchdog, and the re-import of the 1920×1080 BGRA8 texture.
Files read in full: `ui-qt/textureitem.cpp`, `ui-qt/enginepreviewsource.cpp`, `ui-qt/videoproducer.cpp`,
`ui-qt/sharedpreviewcontroller.cpp` (plus `previewcontroller.cpp`, `d3drenderer.cpp`,
`enginebridge.cpp` preview section, `crates/ferrous-ffi/src/preview.rs`,
`crates/ferrous-engine/src/lib.rs:2170-2253`, `crates/ferrous-render/src/{shared,gpu}.rs`).
**Mode:** read-only; no `cargo`, `cmake`, `git`, no `ferrous_qt.exe` (a measurement run owns the
instance). Branch `ui/modern-shell`, 2026-12-05.

---

## 0. Verdict

**No.** There is no spin loop and no per-frame re-import in the shell. Every retry in the four files is
rate-limited by a timer or by a bounded attempt counter, and the only loop that runs at frame rate runs
at **60 Hz, one iteration per Qt frame**, not in a spin:

| Loop | Where | Rate | Bounded? |
|---|---|---|---|
| local keyed-mutex acquire | `textureitem.cpp:263` | 1 per Qt frame | yes, 16 ms timeout, no retry inside the frame |
| local keyed-mutex publish | `videoproducer.cpp:544`, `:562` | 1 per 16.7 ms (`sleep_until`) | yes, 20 ms timeout + 2 ms sleep on failure |
| engine lease acquire | `textureitem.cpp:984` | 1 per Qt frame | yes, E_AGAIN, no retry inside the frame |
| stall watchdog | `enginepreviewsource.cpp:364-384` | 2 attempts total, ≥ 5 s apart | **yes, hard cap `m_reenableAttempts < 2`** |
| gpu-epoch re-open | `enginepreviewsource.cpp:141-207` | ≤ 1 per 250 ms tick | yes, 120 attempts |
| re-probe | `enginepreviewsource.cpp:357-358` | 1 per 250 ms tick | yes, only while `!supported && !unsupported` |
| forced repaint | `textureitem.cpp:826-841` | 1 per 16 ms tick | yes, and only while the pane is on screen |

The two things that *do* show up as unbounded cost in that run are neither of them a spin:

1. **The 16 ms tick keeps the whole window repainting at panel rate for a preview that is frozen**
   (`textureitem.cpp:826-841`) — a self-driving repaint loop *by design*, ~60 samples/s, which also
   means ~60 `previewSharedAcquire` FFI calls/s against a ring that answers `E_AGAIN`.
2. **The ring stays *requested* while nothing displays it**, so the engine keeps composing
   (`docs/archive/wip/gpu/DIAGNOSIS.md` §0, `crates/ferrous-engine/src/lib.rs:4403-4417`).

And the headline correction to the premise: **`fps=0.00 frames=24 active=1` is not a stalled local
producer, it is a *paused* one.** `TextureItem::onTick` pauses the local producer the moment the item is
not visible (`textureitem.cpp:815-822`) and the controller then still reports `active=1`, because
`m_active = m_enabled && m_local->frames() > 0` (`sharedpreviewcontroller.cpp:427`) never goes false
again once 24 frames exist. A hidden Preview pane produces exactly the log signature that was read as a
stall. See §5.

---

## 1. `ui-qt/TextureItem.cpp`, line by line

### 1.1 The hooks

Two direct connections created once per window, on the scene-graph render thread
(`textureitem.cpp:929-944`):

```cpp
connect(w, &QQuickWindow::beforeRendering, this, [this, w] {
    if (m_node && m_node->window() == w) {
        m_node->acquireForRender();      // :932  local keyed mutex
        m_node->waitEngineFrame();       // :933  engine shared fence
    }
}, Qt::DirectConnection);
connect(w, &QQuickWindow::afterFrameEnd, this, [this, w] {
    if (m_node && m_node->window() == w) {
        m_node->releaseAfterFrame();     // :940  local key
        m_node->finishEngineFrame();     // :941  engine fence signal + CPU lease release
    }
}, Qt::DirectConnection);
```

So per frame the order is `updatePaintNode` (sync) → `beforeRendering` (acquire) → render → `afterFrameEnd`
(release). Note the acquire is **after** the node update: `adoptLocal` runs without the key held; the key
only covers the sampling window.

### 1.2 `updatePaintNode` (`:890-1102`)

- window mismatch → new node (`:899-903`); `producerToken` change → `node->reset()` (`:918-922`). The QML
  binding is `producer: sharedPreview.localProducer` (`PreviewPanel.qml:125`), a `CONSTANT` property
  (`sharedpreviewcontroller.h:62`), so **this reset never fires at runtime** — the `m_enginePath` switch
  in the controller does not touch the item's producer. Good: no per-switch resource churn from here.
- engine branch is entered whenever `enabled() && !luidMismatch()` (`:963-964`), *independent* of whether
  the controller considers the ring the active path.
- `previewSharedAcquire` (`:984`). On `E_AGAIN`/error: `noteAcquireFailure(code)` (`:987`), then
  **`if (node->engineFresh(freshWindow)) return node;`** (`:990-991`) — keeps the last engine texture for
  1500 ms (`:970`), 5000 ms while recovering.
- on success with a valid generation/handles/LUID: `ensureEngineSlot` (`:1002`), `beginEngineFrame`
  (`:1011`), `noteEngineFrame()` (`:1012`), `noteFrame(...)` (`:1013`), `return node` (`:1030`).
- fall-through to the local gradient (`:1037-1101`) only when the engine branch did not `return`.

The local branch has the per-frame guard that rules out per-frame import:

```cpp
const quint64 serial = m_producer->frameSerial();
if (serial == node->localSerial())   // :1042
    return node;
```
`frameSerial()` is `m_generation` (`videoproducer.h:63`), bumped **only** in `publishTexture`
(`videoproducer.cpp:470`), i.e. only when the producer recreates its shared texture. The producer redraws
in place every frame and does **not** bump it. So the local import happens once per producer *recreation*,
not once per frame.

### 1.3 Every `AcquireSync` / `ReleaseSync` and the timeout

```cpp
void TextureNode::acquireForRender()                      // :247
{
    if (m_kind != Kind::Local || !m_mutex) return;        // :249
    if (m_acquired) { m_mutex->ReleaseSync(0); m_acquired = false; }   // :252-257 (lost afterFrameEnd)
    const HRESULT hr = m_mutex->AcquireSync(1, 16);       // :263   <-- 16 ms, the only retry knob
    if (hr == S_OK || hr == WAIT_ABANDONED) {
        m_acquired = true;                                // :265
    } else if ((++m_acquireTimeouts % 120) == 1) {        // :266
        qWarning() << "[texture] consumer AcquireSync(1) timed out; timeouts=" << ...;
    }
}
```

```cpp
void TextureNode::releaseAfterFrame()                     // :273
{
    if (m_kind != Kind::Local) return;                    // :275
    if (m_mutex && m_acquired) { m_mutex->ReleaseSync(0); m_acquired = false; }  // :277-280
}
```

**What happens on timeout:**

- **No retry in the same frame.** The function returns with `m_acquired == false`; the node still draws
  the texture it was last set to (`setTexture` was done in `updatePaintNode`), so one frame is sampled
  while the producer may be writing it — the documented trade ("One frame of possible tearing is
  preferable to a one-second stall", `:259-262`).
- **`releaseAfterFrame` then does nothing** (`m_acquired` false) — it never releases a key it does not
  hold, so a timeout cannot deadlock the producer.
- **The next attempt is the next Qt frame** — driven by the 16 ms tick, not by a retry here.
- Both `reset()` (`:162-165`) and `clear()` (`:616-620`) drop `m_mutex`/`m_native` and set
  `m_acquired = false` *without* a `ReleaseSync(0)`. That is safe only because the only caller path is
  the producer-token change / scene-graph teardown, which (as shown above) does not happen at runtime;
  and the producer reclaims key 1 by itself (`videoproducer.cpp:549-552`). Worth knowing, not a live bug.

### 1.4 Does a failed acquire still call `update()`? — **Yes, unconditionally.**

```cpp
void TextureItem::onTick()                                 // :808
{
    ...
    if (!visible) return;                                  // :820-822   (paused producer set at :818-819)
    ...
    const bool engineLive = m_engineSource && m_engineSource->enabled();   // :832
    if (serial != m_lastSerial || engineLive) {            // :833
        m_lastSerial = serial;
        update();                                          // :835
    }
    // Qt Quick's render loop can drop into a low-power cadence when the scene
    // has no QML animations. A live preview must keep producing frames, so
    // drive the window explicitly at the producer cadence.
    w->update();                                           // :841
```

`engineLive` is just `enabled()` — it is true for the whole run on the shared-texture path, so `update()`
and `w->update()` run every 16 ms **whether or not the last acquire succeeded**. That is the "self-driving
repaint loop" the suspicion described: it exists, it is gated by the timer at 16 ms
(`m_tick.setInterval(16)`, `Qt::PreciseTimer`, `:674-676`), and it does not stop when the preview freezes
or when the engine stops answering. It also stops completely while the pane is hidden (`:820-822`), which
is the state the 95.8 % run was in.

### 1.5 The engine side of the handshake (no timeout anywhere)

```cpp
void TextureNode::waitEngineFrame()                        // :442
{
    if (m_kind != Kind::Engine || m_engineWaited || !m_enginePendingFence) return;
    m_engineWaited = true;
    if (!m_context4) return;
    const HRESULT hr = m_context4->Wait(m_enginePendingFence.Get(), m_engineSignal);  // :449-450
```

No timeout parameter exists (`ID3D11DeviceContext4::Wait` has none). It is a *queued* GPU wait, but the
API blocks the caller when the command queue is full. This is the one place in the four files where a
late engine fence can hold the **render thread**, and the render thread is what the GUI thread
rendezvouses with every frame — the plausible mechanism for `uiMaxGap = 101.5 ms` (see §7.2).

`finishEngineFrame` (`:460-517`) signals `free_value` on the slot's fence (`:489`), flushes (`:495`),
releases the CPU lease (`:500-503`) and ages the retired generations once per frame (`:507-516`).
`releasePendingLease` (`:519-536`) covers teardown. I checked the "engine waits for a `free_value` the
shell never signals" hypothesis: every path that takes a lease ends in a `Signal` — `finishEngineFrame`
signals even when the slot lookup fails (`:488`, `!slot` branch), and `releasePendingLease` signals unless
`m_context4` is null, which cannot happen after a successful `ensureEngineDevice`. **Ruled out.**

---

## 2. `ui-qt/EnginePreviewSource.cpp`

### 2.1 `poll()` cadence

`m_pollTimer.setInterval(250)` (`:39-41`). `poll()` also runs once from `setEnabled(true)` (`:93-94`).

### 2.2 The stall detector

```cpp
if (m_supported && m_enableRequested && !m_recovering) {              // :364
    const qint64 now = nowMs();
    const qint64 last = m_lastFrameMs.load();
    const qint64 reference = qMax(m_enableRequestedAtMs, last);
    const bool stalled = reference > 0 && (now - reference) > 4000;   // :368
    if (stalled && m_reenableAttempts < 2                              // :369
        && (m_lastReenableMs == 0 || (now - m_lastReenableMs) > 5000)) {
        ++m_reenableAttempts;
        m_lastReenableMs = now;
        m_bridge->previewSharedDisable();                              // :373
        const qint32 rc = m_bridge->previewSharedEnable(0, 0, FERROUS_PREVIEW_FORMAT_BGRA8);
        qInfo() << "[engine-preview] shared ring stalled; re-requested (attempt"
                << m_reenableAttempts << ") ->" << codeText(rc);       // :376-378
```

**How often:** 4 s without a frame → attempt 1; then ≥ 5 s later → attempt 2; then never again for that
enable (`m_reenableAttempts < 2`, `:369`). The only thing that re-arms the counter is a successful
`probeAndEnable()` (`m_reenableAttempts = 0`, `:261`), which only runs while `!m_supported`
(`:357-358`).

**Does a re-request create a new generation and re-import the texture?** Yes, both:

- `previewSharedDisable()` → `Engine::set_shared_target(Program, None)` clears the publication
  (`crates/ferrous-engine/src/lib.rs:2177-2179`); the render thread then `disable_shared_target`
  (`gpu.rs:984-996`, `shared_last = None`).
- `previewSharedEnable` → `enable_shared_target_for` → **`SHARED_PREVIEW_GENERATION.fetch_add(1)`**
  (`gpu.rs:956`) and a brand-new `SharedCanvasRing` of `RING_SIZE = 3` textures (`shared.rs:272`); the old
  ring goes to `shared_retired` (`gpu.rs:964-966`).
- On the consumer side the re-import is **lazy, on the first acquire of each slot**, not at re-request
  time: `ensureEngineSlot` sees `preview.generation != m_engineGeneration` (`textureitem.cpp:357`),
  `OpenSharedResource1` + `OpenSharedFence` + `makeRhiTexture` per slot (`:371-394`), retires the previous
  generation for 8 frames (`:396-406`, `:507-516`). While the pane is hidden `updatePaintNode` is not
  called at all, so **nothing is re-imported** — the re-import only happens if a window is actually drawing.

**What resets the counters:** `noteFrame()` (`:472-494`) — per successful acquire: `serial`, `frames++`,
`lastFrameMs`, `width/height/slot/generation`, `lastAcquireCode = OK`, `deviceError = 0`. Plus
`m_reenableAttempts`/`m_lastReenableMs` in `probeAndEnable` (`:261-262`) and `setEnabled(false)`
(`:76-77`); the whole block (`serial`, `frames`, `fpsSerial`, epochs) in `poll()` on engine-epoch change
(`:289-309`). The fps window is `m_fpsClock`/`m_fpsSerial` over ≥ 1000 ms (`:386-397`).

### 2.3 `active()` — the threshold that makes a frozen picture read as "stalled"

```cpp
bool EnginePreviewSource::active() const                   // :49
{
    if (!m_enabled || !m_supported) return false;
    if (m_luidMismatchFlag.load()) return false;
    if (m_serial.load() == 0) return false;
    const qint64 last = m_lastFrameMs.load();
    return last > 0 && (nowMs() - last) < 3000;             // :58
}
```
Exactly 3 s after the last leased frame the source flips to inactive; `updateStatus` then prints
`engine shared stalled` (`:432-433`) and the controller's `pathText()` prints
`local gradient … engine shared stalled` (`sharedpreviewcontroller.cpp:448`). No retry is caused by that
transition — it is a label.

---

## 3. `ui-qt/VideoProducer.cpp`

**Pacing: a sleep, not vsync.** The producer owns its own D3D11 device/thread; it renders a gradient and
paces itself:

```cpp
nextFrame += std::chrono::microseconds(16667);             // :636
if (nextFrame > now) std::this_thread::sleep_until(nextFrame);   // :637-638
else if (now - nextFrame > std::chrono::milliseconds(100)) nextFrame = now;  // :639-641
```
60 Hz target, deliberately decoupled from Qt's vsync (`:634-635`). Paused → `sleep_for(15ms)` (`:516-523`).

**Keyed mutex on the producer side** (`:544-564`):

```cpp
HRESULT acquire = current->mutex->AcquireSync(0, 20);      // :544
if (acquire == WAIT_TIMEOUT) {
    if (current->mutex->AcquireSync(1, 0) == S_OK) {        // :549  reclaim key 1 if the consumer died
        current->mutex->ReleaseSync(0);
        acquire = current->mutex->AcquireSync(0, 20);
    }
}
if (acquire != S_OK) { ++m_skippedFrames; ...; std::this_thread::sleep_for(2ms); continue; }  // :554-563
```
draw → `ReleaseSync(1)` (`:594`). So a starved producer sleeps ~22 ms per iteration; it does not spin. The
`skipped=` warning is rate-limited to 1st and every 120th (`:556`).

**"producer recreated shared texture"** (`:534-536`) is emitted from the size/format-change branch
(`:528-542`) *before* `createTextureSet` publishes: a **new** `ID3D11Texture2D`, a new keyed mutex, a new
NT handle, a new generation (`:470`), a new duplicate handle for the consumer (`:460-487`). For the
consumer's imported `QSGTexture` (`TextureNode::m_qsg` from `adoptLocal`, `textureitem.cpp:226-230`) this
means: the old wrapper is deleted (`:229-230`), the old native texture+mutex are pushed to `m_retired`
(`:234-236`) so the GPU can still sample them, and the next `updatePaintNode` re-opens the new handle and
imports a **new** `QSGTexture` — **once per recreation**, i.e. on a resize/format change, not per frame.
`m_localSerial` is set to the new generation at `:240`, which is what makes the per-frame guard at `:1042`
skip the import until the next recreation.

---

## 4. `ui-qt/SharedPreviewController.cpp`

- `m_statsTimer.setInterval(250)` (`:37-39`) → `onStatsTick` (`:397`) at 4 Hz.
- The path switch (`:415-417`):
  ```cpp
  const bool engineActive = m_enabled && m_engine && m_engine->active();
  const bool pathChanged = engineActive != m_enginePath;
  m_enginePath = engineActive;
  ```
  It drives `pathText()`, `fps()`, `width/height`, `formatName()`, `generation()` and the
  `[shared-preview-stats]` line only. It does **not** change what `TextureItem` draws: the item's
  `producer` is permanently `localProducer` (`PreviewPanel.qml:125`), and the engine ring is tried first
  inside the item regardless of `m_enginePath` (`textureitem.cpp:963-1035`).
- **Does a stalled engine path keep the local gradient running and repainting?** No, and this is the
  important part:
  - `m_enginePath` false → `producer()` returns `m_local` (`:50-54`) and `formatName()` reports the local
    format (`:44-46`), i.e. the *labels* switch to the gradient.
  - The local producer runs only if the *pane* is visible: `setPaneVisible` starts/unpauses it
    (`:160-171`), `setEnabled` unpauses it (`:123-131`), and `TextureItem::onTick` pauses it whenever the
    item is not visible (`textureitem.cpp:818-819`).
  - `m_active = m_enabled && m_local->frames() > 0` (`:427`) — **sticky**: it stays 1 after the producer is
    paused, which is why the log reads `fps=0.00 frames=24 active=1`. A paused producer is not a stall.
  - The repaint loop `(textureitem.cpp:826-841)` is inside `onTick` after the visibility return, so a
    hidden pane does not repaint either.
- `[shared-preview-stats]` (`:478-489`) prints `path`, `fps`, `frames`, `size`, `format`, `gen`, `active`;
  under `path=engine shared texture`, `frames` is `m_engine->serial()` — **a real per-acquire counter**.
  Under `path=local gradient`, `frames`/`gen` are the producer's drawn-frame count and publish generation.

---

## 5. So what did the 95.8 % run's log actually show?

Reconstructing from the lines quoted in the task, all four log lines are consistent with **"the Preview
dock was not on screen"**, with no stall and no retry storm:

| Line | What it means | Code |
|---|---|---|
| `path=local gradient (engine shared starting) fps=0.00 frames=24 … gen=2 active=1` | local producer **paused** (24 frames from before the pane was hidden, gen 2 = one resize republish), engine serial 0 (never leased), sticky `active` | `sharedpreviewcontroller.cpp:427`, `:445-446`, `textureitem.cpp:818-822` |
| `path=engine shared texture fps=0.00 frames=6 … 1920x1080` | 6 engine leases total, then no more (pane hidden → no `updatePaintNode` → no acquire) | `textureitem.cpp:984`, `:1013` |
| `[engine-preview] shared ring stalled` / `engine shared stalled` | 4 s watchdog fired once (twice at most); status `!active()` after 3 s | `enginepreviewsource.cpp:368-378`, `:432-433` |
| `[texture] consumer AcquireSync(1) timed out; timeouts= 1` | **the local keyed mutex**, not the engine path: 1–120 timeouts across the run; the counter logs only at 1, 121, 241 … | `textureitem.cpp:263-270` |
| `[preview-stats] childFPS=0.00 frames=0 uiMaxGap=101.5ms` | the **native child-HWND** preview renderer never started/presented (`frames=0`), and the GUI thread's 16 ms heartbeat missed by ~100 ms | `previewcontroller.cpp:391-401`, `:403-424` |

Two conclusions follow. First, `childFPS=0.00 frames=0` is not the shared-texture path at all — it is
`PreviewController`/`D3DRenderer` (`d3drenderer.cpp:349-435`), which was never started in that run, so it
cannot be the 95.8 % either. Second, the `uiMaxGap` counter is the only evidence of a 100 ms hole, and it
does not say *what* blocked the GUI thread; nothing in these four files blocks the GUI thread for 100 ms
(the only blocking calls are on the render thread, §1.5).

---

## 6. Is a new 1920×1080 `QSGTexture` imported per frame or per stall? (Q5)

**Per frame: no.** Three guards, all quoted above:

- local: `if (serial == node->localSerial()) return node;` (`textureitem.cpp:1042`), and `serial` only
  moves on a producer recreation (`videoproducer.cpp:470`);
- engine: slots are cached per `(generation, slot)` and the fast path returns the cached slot
  (`textureitem.cpp:357-363`), so a steady ring with 3 slots imports **3 wrappers per generation**;
- and the per-frame engine log line is generation-gated (`:1019-1028`, `static loggedGeneration`), not
  per-frame.

**Per stall / per re-request: yes, bounded.** Each `disable+enable` (2 per enable, §2.2) creates a new
generation → 3 new opens + 3 new `QSGTexture`s, and the previous 3 live 8 more frames
(`:396-406`, `:507-516`). A "re-import per stall" is therefore ~3 wrappers per 5–9 s of a stalled ring —
not a load.

**The counter/log that would show a per-frame import:**

| Symptom | The exact line |
|---|---|
| local re-import per frame | `[texture] imported 1920x1080 BGRA8 via … gen N qtTexture 0x…` (`textureitem.cpp:1097-1100`). One line per import. At 60 Hz that would be ~60 lines/s with `gen` climbing. |
| local publish churn | `[producer] recreated shared texture` (`videoproducer.cpp:534-536`) repeating, and `[shared-preview-stats] … gen=N` (`sharedpreviewcontroller.cpp:486-487`) advancing — `gen` is the publish generation. |
| engine generation churn (new ring + re-import) | `[texture] engine preview generation -> N 1920x1080 BGRA8` (`textureitem.cpp:404-405`). Steady state must print this **once** per ring generation. |
| engine acquire rate (should be ~60/s, one per frame) | `[shared-preview-stats] … frames=N` under `path=engine shared texture` (`sharedpreviewcontroller.cpp:483`), Δ ≈ 60/s. |
| every-frame keyed-mutex timeout | `[texture] consumer AcquireSync(1) timed out; timeouts= N` (`textureitem.cpp:266-270`): the counter is printed at 1, 121, 241 … so **120 per 2 s ⇒ every frame is timing out**. |

---

## 7. Arithmetic: can a per-frame 1080p BGRA8 import be 95 % of a 4070 Ti SUPER? (Q6)

**No — by about three orders of magnitude.**

Surface size, 1920×1080 BGRA8:

```
1920 × 1080               = 2,073,600 px
2,073,600 × 4 B/px        = 8,294,400 B   = 8.29 MB (7.91 MiB)
```

One full-surface copy = read + write = **16.59 MB** of DRAM traffic. At 60 Hz:

```
8.29 MB × 60              =  497.7 MB/s  one way
16.59 MB × 60             =  995.3 MB/s  read+write
```

RTX 4070 Ti SUPER: 16 GB GDDR6X, 256-bit @ 21 Gbps = **672 GB/s** peak.

```
497.7 MB/s / 672,000 MB/s = 0.074 %   (one way)
995.3 MB/s / 672,000 MB/s = 0.148 %   (copy)
per copy at 672 GB/s      = 24.7 µs   → 24.7 µs / 16,667 µs = 0.15 % of a 60 Hz frame
```

Even at a pessimistic 300 GB/s effective copy bandwidth (33 µs/copy, 3 copies/frame = 0.6 %) this is a
fraction of one percent. To *reach* 95 %:

```
0.95 × 672 GB/s            = 638 GB/s
638 GB/s / 16.59 MB        = 38,500 copies/s
38,500 / 60 fps            = 641 copies per frame
```

**You would need ~640 re-imports of a 1080p surface per 60 Hz frame to reach 95 %.** And at 4K
(3840×2160×4 = 33.2 MB, 66 MB/copy) it would still take ~160 copies per frame.

Two further points that make the real cost even lower than the estimate:

1. `QRhiTexture::createFrom({native, 0})` (`textureitem.cpp:33-44`) **adopts** the native `ID3D11Texture2D`
   (`QtQuick/qsgtexture_platform.h` + RHI D3D11 backend); no texture is allocated and no texels are copied.
   The per-import cost is a driver SRV + object creation (µs of CPU), not a surface copy — which also means
   a per-frame import loop would show as **CPU**, and this run sits at 0.2 % CPU.
2. Cross-adapter copies are excluded before the import even happens: the LUID is checked and a mismatch
   refuses the slot instead of re-opening it (`textureitem.cpp:996-999`).

So the "re-import the texture often" hypothesis cannot produce 95.8 % 3D from this process, regardless of
whether it is per frame or per stall.

---

## 8. Fix sketch

Nothing here is a correctness emergency; the first two items remove unbounded *cost* and the last two make
the next live run self-explaining.

### 8.1 Stop repainting a frozen preview at 60 Hz (`TextureItem::onTick`)

Today `update()` and `w->update()` run every 16 ms whenever the engine path is merely *enabled*
(`textureitem.cpp:832-841`), including after the ring has stopped answering. Keep the frame cadence while
the ring is delivering, and slow to a keepalive once it is stale:

```diff
@@ TextureItem::onTick  (textureitem.cpp:826-841)
     const bool engineLive = m_engineSource && m_engineSource->enabled();
-    if (serial != m_lastSerial || engineLive) {
+    // A frozen ring does not need 60 Hz of full-window presentation or 60 FFI acquires/s.
+    // engineFresh() is set by an actual acquire (textureitem.cpp:1012), so this cannot
+    // deadlock the cold start: the 250 ms keepalive below is the first-paint driver.
+    const bool wantFrame = engineLive && (!m_engineSource || m_engineSource->fresh());
+    if (serial != m_lastSerial || wantFrame) {
         m_lastSerial = serial;
         update();
     }
-    w->update();
+    if (wantFrame || serial != m_lastSerial || ++m_idleTicks >= 15) {   // 15 × 16 ms ≈ 250 ms
+        m_idleTicks = 0;
+        w->update();
+    }
```

`EnginePreviewSource` already has the freshness signal (`active()` is 3 s; add a `fresh()` at
`enginepreviewsource.cpp:49` with a 1500 ms window, matching `TextureNode::engineFresh`,
`textureitem.cpp:172-176`). Keep the 250 ms keepalive so a ring that recovers is picked up within 250 ms.
This is a GPU-budget *improvement*, not a risk: a visible, healthy ring keeps 60 Hz unchanged.

### 8.2 Instrument the one unbounded block (`waitEngineFrame`)

```diff
@@ TextureNode::waitEngineFrame  (textureitem.cpp:449-450)
+    const qint64 t0 = steadyNowMs();
     const HRESULT hr = m_context4->Wait(m_enginePendingFence.Get(), m_engineSignal);
+    const qint64 waited = steadyNowMs() - t0;
+    if (waited > 5)
+        qWarning().noquote() << "[texture] engine fence wait" << waited
+                             << "ms gen" << m_enginePendingGeneration
+                             << "signal" << m_engineSignal;
```

That single line decides whether the `uiMaxGap = 101.5 ms` holes are the render thread parked on a fence
(this is the only unbounded wait in the file), or something outside these four files. It is also the
number to put next to `GPU per pass` when the 95.8 % is reproduced.

### 8.3 Make the stats line tell "idle" from "broken"

```diff
@@ SharedPreviewController::onStatsTick  (sharedpreviewcontroller.cpp:427, :478-489)
-        m_active = m_enabled && m_local->frames() > 0;
+        m_active = m_enabled && m_local->isRunning() && !m_local->isPaused()
+                   && m_local->frames() > 0;
@@ [shared-preview-stats]
-        << "format=%6 gen=%7 active=%8"
+        << "format=%6 gen=%7 active=%8 pane=%9 local_paused=%10"
```

`pane=` is `m_paneVisible`, `local_paused=` is `m_local->isPaused()` (`videoproducer.h:68`). With that,
`fps=0.00 frames=24` can never again be read as a stall: it will say
`pane=0 local_paused=1 active=0`.

### 8.4 Log a stalled acquire once a second instead of never

`noteAcquireFailure` (`enginepreviewsource.cpp:496-499`) stores the code and says nothing. When
`updatePaintNode` returns early on `E_AGAIN` while the ring is enabled, add a 1 Hz line from the node:

```
[texture] engine acquire E_AGAIN for 4210 ms; gen=12 last_frame=1207 ms ago fresh=0
```

That is the missing half of the `[engine-preview] shared ring stalled` story: the watchdog line says the
*request* is stale, this one says whether a window was even asking.

### 8.5 Not recommended

- Do not shorten the 16 ms `AcquireSync` timeout or add a retry inside the frame: the timeout is already a
  deliberate tearing trade-off (`textureitem.cpp:258-262`) and a retry would turn one frame into an
  unbounded render-thread block.
- Do not remove the `m_reenableAttempts < 2` cap; it is the only thing that keeps a broken ring from
  rebuilding a 3-texture generation every 5 s forever.
- Do not gate `onTick` on `m_engineSource->active()` (fine) *or* on `m_enginePath` (the controller's
  3 s view) — `docs/archive/wip/gpu/DIAGNOSIS.md` §9 F3 explains the cold-start deadlock that creates.

---

## 9. The exact line that would prove a live loop

Two candidates, one per loop type; both are already in the code, so no rebuild is needed to look for them.

1. **A keyed-mutex retry loop** — `[texture] consumer AcquireSync(1) timed out; timeouts= N`
   (`textureitem.cpp:266-270`). The counter prints at 1, 121, 241, …, so at 60 fps it prints **every 2 s
   with N advancing by 120** iff every frame is timing out. One print for a whole run (as in the 95.8 %
   log: `timeouts= 1`) is *not* a loop.
2. **A per-frame re-import loop** — `[texture] imported 1920x1080 BGRA8 via createFrom(BGRA8) gen N
   qtTexture 0x…` (`textureitem.cpp:1097-1100`) repeating at ~60 Hz with `gen` climbing, or the engine
   equivalent `[texture] engine preview generation -> N 1920x1080 BGRA8` (`:404-405`) repeating more than
   twice per enable. In a healthy run both appear a handful of times and then stop.

For the *engine* lease the per-acquire counter is `[shared-preview-stats] … frames=N` under
`path=engine shared texture`; Δ ≈ 60/s is normal (one acquire per Qt frame), Δ = 0 means the pane is not
being drawn, and Δ ≫ 60 would be the only evidence of extra acquires.

---

## 10. What this audit does **not** explain

The 95.8 % 3D figure itself. Nothing in these four files reaches that number, and the run's own evidence
argues against the preview being the load at all (`frames=6`, `frames=24`, `childFPS=0.00`,
`GPU per pass 0.02 ms`). The remaining candidates, in the order the existing evidence supports them:

1. **The engine composing and BGRA-reading a full canvas for a ring nobody holds** —
   `docs/archive/wip/gpu/DIAGNOSIS.md` §0/§4, `lib.rs:4403-4417`, `main canvas rendered` + `readbacks (bgra)`.
   This is the only candidate that is *known* to be running in that state.
2. **A per-frame GPU pass that is not in `GPU per pass`** (the read-back, the tone-map, the present path),
   which `tools/gpu-probe.ps1 -Launch` attributes per engine (3D / Copy / VideoEncode) — `GPU-BUDGET.md` §1.
3. **The Qt present path** at 60 Hz (up to 240 presents/s on this panel) — bounded here at a few percent by
   the arithmetic in §7 for a 1080p-class surface, so only a *full-window* cost at 4K would move it, and
   the window is not 4K.

Per the brief's rule, none of this is a reason to change the handshake: it is correct, bounded, and (as
traced in §1.5) it never loses a `free_value`. The measurement that settles it is the pair
`main canvas rendered {:.0}% … kept on by:` next to `GPU per pass:` in the same second, with
`[texture] engine fence wait N ms` (§8.2) from the shell side.

---

# 11. The engine half: why an *unconsumed* ring costs 13× the consumed one

New evidence (2026-12-05, per-engine `Get-Counter` for this pid, same build):

| Run | Ring | Consumer | 3D avg / max | engine still says |
|---|---|---|---|---|
| A | requested | Preview pane visible, leasing | **6.1 % / 10.8 %** | `main canvas rendered 100 % … program ring request 100 %`, `compose 1.00`, `GPU per pass 0.02 ms`, `work 0.19 ms`, 60.0 fps |
| B | requested | pane hidden (binding bug), **no lease** | **79.6 % / 105.1 %** | identical: 60.0 fps, `work 0.19 ms`, `compose 1.00`, `GPU per pass 0.02 ms`, `gpu wait 0.00 ms`, `missed 0` |
| C | withdrawn | — | **0.0 %** | `main canvas rendered 0 %`, `compose 0.00` |
| D | requested | encoder running (zero-copy NVENC) | **12.1–12.6 %** | (recording baseline) |

**The only difference between A and B is whether a device is leasing and sampling the three ring
slots.** Same compose, same rate, same per-pass GPU time. That is a 13× change in engine cost produced
by *not* reading a texture.

## 11.1 What the ring does per frame

`GpuCompositor::record` calls `begin_shared_frame(Program)` whenever `shared_live == Some(Program)`
(`gpu.rs:4776-4780`), which is set from `shared_on` (`lib.rs:4573-4576`) — **and `shared_on` has no
held term**: it is `program_ring_due && applied_shared.is_some() && supported`. So B keeps composing
and publishing 60 times a second into a ring no window holds.

```rust
// shared.rs:655-695
pub fn prepare(&mut self, queue: &wgpu::Queue) -> Result<usize> {
    let mut signals = [0u64; RING_SIZE];
    let mut held = [false; RING_SIZE];
    for (i, slot) in self.slots.iter().enumerate() {
        signals[i] = slot.signal;
        held[i] = slot.held();                       // shared.rs:518-520
    }
    let choice = choose_slot(&signals, &held, self.next);   // :662, :234-247
    self.next = (choice.index + 1) % self.slots.len();
    {
        let slot = &mut self.slots[choice.index];
        if choice.wait {                              // :667  only when ALL THREE slots are held
            let free = slot.free;
            if free > 0 {
                for k in 0..slot.fences.len() {
                    if slot.holds(k) {
                        slot.fences[k].stage_wait(queue, free)?;   // :675  GPU-side
                    }
                }
            }
        }
        let base = slot.signal.max(slot.free);        // :682
        let signal = base.saturating_add(1);          // :683
        for fence in &slot.fences { fence.stage_signal(queue, signal)?; }  // :685
        slot.signal = signal;
        slot.free = signal.saturating_add(1);         // :688  free = signal + 1
    }
    Ok(choice.index)
}
```

The per-slot protocol is the documented odd/even pair: the producer signals `signal` (1, 3, 5, …) after
the submit that wrote the slot; the consumer must signal `free = signal + 1` (2, 4, 6, …) after it has
submitted its sampling (`shared.rs:13-20`, `:504-509`). `SharedSlot::holds(k)` is

```rust
self.acquired[k].load(Acquire) >= self.signal && self.fences[k].completed() < self.free   // :513-516
```

i.e. "consumer *k* was handed this exact frame ('`acquired`' is `fetch_max`ed on acquire,
`lib.rs:2228-2229`) and has not yet signalled its free value". `held()` = `signal != 0 && any holds`
(`:518-520`).

**Trace with no consumer at all** (ring created, nobody ever acquires): `signal` starts 0 → `held` is
false (`signal != 0` fails) → `choose_slot` returns `wait:false`; after the first publish `signal = 1`,
`acquired = 0` → `holds` is false (`0 >= 1` fails) → still `wait:false`. **A ring that nobody ever
acquired stages no fences at all** — one `Signal` per frame, no `Wait`. So B's 80 % is not a
steady-state no-consumer hang; it needs a *stale hold* (see 11.3).

**`publish()`** (`:698-722`) only builds metadata (slot, handles, `signal_value`, `free_value`,
`lifetime`, `slot_acquired`) — no GPU work. `consumers()` (`:635-637`) is the *configured* count
(`1` for the shell), not a live count; `is_held()` (`:641-643`) is `lifetime.consumers() > 0`, the
FFI lease count, and the engine's own publication hold does **not** count (`:83-85`, `gpu.rs:1083-1084`).

## 11.2 The GPU-side wait, and why it is the one thing the CPU cannot see

`stage_wait` → `wgpu::hal::dx12::Queue::add_wait_fence` → in `submit`, wgpu-hal drains it into a real
queue wait **before** it executes any command list, and drains the staged signals **after** its own
Signal:

```rust
// wgpu-hal-30.0.2/src/dx12/mod.rs:1786-1798
// Drain caller-staged waits before ExecuteCommandLists so the
// GPU queue blocks on each foreign signal before running our command lists.
for (fence, value) in waits.drain(..) {
    self.raw.Wait(&fence, value)          // ID3D12CommandQueue::Wait
}
self.raw.ExecuteCommandLists(&temp_lists);
self.raw.Signal(&signal_fence.raw, signal_value);
for (fence, value) in signals.drain(..) {
    self.raw.Signal(&fence, value)        // our free/signal fences
}
```

That ordering is the whole problem: `prepare()` stages both a `Wait(free)` **and** a `Signal(signal+2)`
for the same fence in the **same** submit, and the signal is queued *behind* the wait. D3D12 queue
commands are FIFO, so **the producer can never satisfy its own wait** — only the consumer's device can.
If the consumer is gone, the queue parks at that wait for good, and every later submit (composites,
`Signal`s, read-backs) queues behind it.

Why every CPU-side number stays flat when that happens:
- `perf: … work avg 0.19 ms, missed 0` — the render loop only measures *recording*; `submit` does not
  block on GPU completion.
- `gpu wait avg 0.00 ms` — `last_wait_ms` (`gpu.rs:3193-3196`) is set only in `collect`, i.e. the
  **read-back** join (`wait_slot`, `gpu.rs:5616-5640`), and it is sampled when a *pipeline* slot is
  recycled three frames later; it is not a measure of queue residency.
- `GPU per pass: main canvas 0.02 ms` — the last **resolved** timestamp pair; a parked queue resolves
  nothing new, so the number just stops moving (`gpu.rs:3094-3102`).
- Task Manager, meanwhile, sees the 3D engine scheduled and spinning on the semaphore: 79.6 % with a
  105.1 % peak — over 100 % means the counter is summing more than one engine instance for this pid,
  which is what a parked 3D queue plus a second queue looks like.

So **yes**: there is a GPU-side wait in the ring path, it is the only construct in the engine that can
burn engine time without producing work, and it is invisible to `work`, `missed`, `gpu wait` and
`GPU per pass`. It is also the exact mechanism a consumer that dies mid-lease re-enters.

## 11.3 When the wait is staged — and why one staging is permanent

`choice.wait` requires **all three slots held** (`shared.rs:234-247`, `:667`). A slot is held only by a
consumer that acquired that exact frame and did not signal `free`. So the trigger is always the same
shape: **a lease that was taken and never signalled free.** Three ways to get there in this tree:

| # | Path | Where |
|---|---|---|
| a | The shell's `TextureNode` acquired and its `Signal(free_value)` never executed: Qt device lost / recreated (the `gpu epoch` path), the node torn down before `afterFrameEnd`, or `m_context4` was null so `releasePendingLease` released the CPU lease but not the fence (`textureitem.cpp:519-536`). | `shared.rs:513-516` + shell |
| b | A CPU lease leaks (`acquire_shared_target` succeeds, `previewSharedRelease` never runs). `for_consumer(taken)` refuses the *second* lease on a `consumers = 1` ring (`lib.rs:2217-2239`, `shared/preview.rs`), so the shell then gets `E_AGAIN` forever and **`frames` freezes** — which is exactly the measured `[shared-preview-stats] … frames=6` freeze. | `lib.rs:2225`, `ferrous-ffi/src/preview.rs:495-500` |
| c | A foreign consumer (a future projector, a second shell) dies between `acquire` and `signal`. | same |

Once (a)/(b)/(c) has left **one** slot held, that alone is *benign*: `choose_slot` always prefers a
free slot (`shared.rs:234-247`), so the ring simply runs on the remaining two and never touches the
orphan again. The queue only parks when **all three** slots are orphaned at the same time (three lost
free signals, e.g. a device loss with three frames in flight, or a consumer that acquired three frames
and signalled none). That is a narrow window, but the consequence is permanent: the first `prepare`
that sees all three held stages `Wait(free)`; the queue parks; the fence values the producer would have
signalled never execute; **so the other two slots become "held" forever too** (`completed() < free`
stays true) and the deadlock is self-sustaining even though `holds()` would later have decayed. Nothing
in the engine can break it: `disable_shared_target` drops the ring and its fences
(`gpu.rs:984-996`) — that is the only recovery today, which is why withdrawing the request in run C
returns the process to 0 %.

**Which is why run B is more likely the other branch of §11.4 than a wait.** A single leaked lease is
enough to explain `frames=6` freezing (`for_consumer(taken)` refuses a second lease on a `consumers = 1`
ring, `lib.rs:2217-2239`), and a frozen `frames` means the shell stops sampling while the engine keeps
writing the slots — but a frozen `frames` alone stages no wait, and a parked queue would wedge the
pane's next `ID3D11DeviceContext4::Wait` (no timeout, `textureitem.cpp:449-450`) and trip the 3 s
read-back abandon (`gpu.rs:5600-5602`, `:5380-5389`, "the GPU didn't finish a frame within 3 s"). Run B
kept 60 fps, 0.19 ms of work and 0 missed frames, so either that abandon line is in its log (→ 11.2 is
the answer), or it is not (→ no wait was pending: the 78 pp is real GPU time on a shared allocation
nobody opens). §11.7 is the one-run test that tells them apart.

## 11.4 Why the arithmetic rules out "the ring's own pixels"

Everything the ring adds per frame is one full-surface write into the rotating slot:
`blit_canvas_to` when the tile path keeps the persistent canvas (`gpu.rs:4856-4869`, counted as
`canvas copies`), or the slot view as the composite target (`gpu.rs:4801-4804`). Both are 1920×1080
BGRA8 = 8.29 MB, one pass, ~25 µs at 672 GB/s (§7). 13 ms is **~520 surfaces per frame**, i.e. ~50–100
full-screen passes, or ~6 500 full-screen draws. The ring does one. Therefore:

> run B's extra ~13 ms/frame cannot be the ring's pixel or bandwidth work. It is either a parked
> GPU wait (11.2 — engine time with no progress) or a per-frame *synchronisation* the driver performs
> on a `D3D12_HEAP_FLAG_SHARED` + `ALLOW_SIMULTANEOUS_ACCESS` allocation that no other device has ever
> opened, and whose implicit COMMON→RENDER_TARGET→COMMON promote/decay (`shared.rs:26-29`) is therefore
> not amortised against a reader. Both cost the engine ~a frame and neither appears in a timestamp.

## 11.5 Why an encoder in the same state is only 12 %

`feed_encoders` copies the canvas into the encoder's BGRA slot only for groups with
`has_consumers()` (`gpu.rs:1600-1604`), signals the group's `ready` fence on the same queue
(`:1636-1640`), and the NVENC worker waits on that value (`ferrous-nvenc/src/fabric.rs:986-989`).
Two consequences:

1. **The queue is joined every frame.** A per-frame CPU wait that can only complete after the current
   frame's work turns "submit-and-forget" into "submit-then-join", so a parked/late queue shows up as
   `skipped`/`dropped`/`missed` instead of as silent engine time.
2. **The ring stops being the only sink for the frame.** With `encode_pts` set, `target_needed` is
   true (`gpu.rs:4774-4775`), so the private canvas is always current and takes one of two shapes:
   the canvas is the compose target and is blitted into the slot (`:4856-4869`), or the slot is the
   compose target and the picture is copied back into the canvas plus a `shared canvas restore` pass
   (`:4875-4910`). Either way the same frame is also copied canvas→encoder slot (`:1609-1629`) and
   that copy is read by the NVENC worker. The pixel nobody reads is then *one of two* outputs of the
   frame, not the only one — which is a materially different GPU-share/cache situation from run B,
   where the ring slot is the *only* sink and is written 60 times a second for nobody.

For run D, check one thing before trusting the comparison: `kept on by:` must contain
`program ring request` (i.e. `shared_on` was true). If the encoder run had the ring withdrawn, D is
just the 12.2 % recording baseline (`docs/archive/wip/gpu/DIAGNOSIS.md` §2) and says nothing about B.

## 11.6 The defensive engine fix (ring slot/fence handling only, no `main_reasons` change)

**Rule: a ring slot is only written, and its fences only staged, while a consumer holds the
generation — with a two-frame grace so a per-frame lease cannot starve the pane.** That is the Preview
target's stateless rule (`held || !published`, `lib.rs:3799-3807`) applied to the *slot write*, not to
the compose decision. `main_reasons`, `main_idle`, `shared_on`, `force_base` and the compose itself are
untouched: an unheld ring still composes (into the private canvas, where it belongs), it just stops
writing a surface nobody reads and stops staging fences nobody can signal.

```diff
@@ shared.rs  SharedCanvasRing
     consumers: usize,
     lifetime: SharedPreviewLifetime,
+    /// Compositions since a consumer last held this ring. A lease that is gone and does not come
+    /// back must not keep costing a slot write and a fence pair per frame (a crashed/vanished
+    /// window, a leaked lease); two frames of grace keeps a per-frame lease from starving a pane.
+    frames_unheld: u32,
+    /// Slot writes skipped because nobody holds the ring (diagnostics; see PipelineCounters).
+    writes_skipped: u64,
@@ impl SharedCanvasRing {
+    /// Whether this frame should write a slot at all.
+    ///
+    /// `!wrote_a_slot_this_generation` is the "publish one frame per generation" half of
+    /// `preview_target_due`: a fresh generation must always get one frame so a consumer can
+    /// acquire, which is what stops this from latching. The grace is what makes it a *liveness*
+    /// test rather than a per-frame sampling of a transient lease.
+    pub fn slot_write_due(&mut self, wrote_this_generation: bool) -> bool {
+        if self.is_held() {
+            self.frames_unheld = 0;
+            return true;
+        }
+        self.frames_unheld = self.frames_unheld.saturating_add(1);
+        if self.frames_unheld <= UNHELD_GRACE_FRAMES || !wrote_this_generation {
+            return true;
+        }
+        self.writes_skipped += 1;
+        false
+    }
@@ prepare()
     if choice.wait {
+        // Never queue a wait for a value only a *live* lease can produce. If nobody holds the
+        // generation the slot is orphaned: absorb the stale pair instead of parking the queue
+        // (a parked wait is ahead of this frame's own Signal on the same fence: unsolvable).
+        if self.lifetime.consumers() == 0 {
+            self.reclaims += 1;
+            slot.signal = slot.signal.max(slot.free);   // jump past the stale free
+        } else
         if free > 0 { …stage_wait… }
     }
```

```diff
@@ gpu.rs  record()  (near :4776)
-        let shared_slot = if self.shared_live == Some(CanvasTarget::Program) {
-            self.begin_shared_frame(CanvasTarget::Program)
-        } else {
-            None
-        };
+        // A reported frame per generation, then only while somebody holds it: an unheld ring is a
+        // surface written for nobody (and, being a shared simultaneous-access allocation, the
+        // expensive write). With no slot the composite falls through to `self.target_view` below,
+        // so the canvas stays current and tile mode keeps working.
+        let shared_slot = if self.shared_live == Some(CanvasTarget::Program) {
+            let wrote = self.shared_last[CanvasTarget::Program.index()].is_some();
+            let due = self.shared_rings[CanvasTarget::Program.index()]
+                .as_mut()
+                .is_some_and(|r| r.ring.slot_write_due(wrote));
+            due.then(|| self.begin_shared_frame(CanvasTarget::Program)).flatten()
+        } else {
+            None
+        };
```

Plus the two counters in the same pipe line as `slot copies` (`gpu.rs:307-330`):
`ring writes skipped {:.2}` and `ring slot reclaims`.

Costs nothing for the live case (A stays 6 %, D stays 12 %): held → identical path. Removes B's 80 %
because after two frames of no lease there is no slot write, no fence pair and no wait.

## 11.7 The one counter that separates "queue stuck" from "real work"

**`ts resolves` vs `ts reads`** — both already printed in the `pipe:` line (`gpu.rs:309-332`), fed by
`gpu.rs:4998-5013` and `:5542`:

- **Queue stuck on a fence:** `ts resolves 1.00` (the resolve + copy are recorded every frame) but
  **`ts reads 0.00`** (the mapped buffer callback never fires, so `collect` never reads it),
  `GPU per pass` frozen at its last value, and after 3 s the engine logs
  `the GPU didn't finish a frame within 3 s (N in a row); the frame is dropped` (`gpu.rs:5380-5389`).
- **Real work:** `ts resolves 1.00` **and** `ts reads 1.00`, with `GPU per pass` moving.

If it is "real work", the next question is which pass, and the only ring-attributable one is
**`canvas copies`** (`gpu.rs:98`, incremented at `:4867`) — note that **`slot copies` is the *encoder*
slot copy** (`encoder_slot_copies`, `gpu.rs:156-160`), not the preview ring; the two names are easy to
confuse in this output. The ring's own `waits` counter exists but is **`#[cfg(test)]` only**
(`shared.rs:545`, `:690-693`), which is why no live run can answer 11.2 today — the fix above should
promote it (`ring waits` / `ring reclaims` / `ring writes skipped`).

## 11.8 Report line

> Same 60 fps, same 0.02 ms compose, 6 % with a consumer and 80 % without: the ring is composed and
> published every frame while `shared_on` (`lib.rs:4573-4576`) has no "is anyone holding it" term, and
> the only engine construct in that path that can burn engine time without work is
> `SharedCanvasRing::prepare`'s slot-reuse `ID3D12CommandQueue::Wait` (`shared.rs:667-679`) — staged
> before the frame's own `Signal` on the same fence (wgpu-hal `dx12/mod.rs:1786-1816`), no timeout, no
> liveness test, so a consumer that dies mid-lease (or a leaked CPU lease, which also freezes
> `frames`) parks the queue permanently and invisibly to `work`/`missed`/`gpu wait`.
>
> Fix: bound the ring's *slot work* by liveness, not the compose — write/refresh a slot only while the
> generation is leased (two-frame grace, plus one frame per generation so it cannot latch), reclaim an
> orphaned slot instead of waiting on it, and print `ring writes skipped`/`ring reclaims` next to
> `slot copies`. `main_reasons` and `shared_on` stay as they are.
