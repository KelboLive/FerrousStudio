# Remote requests: the Qt half (not written)

**Status:** the crate half is **merged** (`5427ad5`, `feat/remote-requests` → `ui/modern-shell`).
The Qt shell has **no** code for the thirteen new host operations yet, and it does not need any to
stay correct: against today's bridge every new read answers **205** (not reported) and every new
write **205** (refused), which `crates/ferrous-remote-dispatch` tests with a fake old bridge. So a
Stream Deck continues to work exactly as before; it simply cannot use the new surface.

Read with [REMOTE-PROTOCOL.md](REMOTE-PROTOCOL.md) (the request list is now generated from
`REQUESTS` and checked by a test), [QT-ENGINE-ABI.md](QT-ENGINE-ABI.md) and
[PLAN-STUDIO-MODE.md](PLAN-STUDIO-MODE.md) (the three studio requests still answer 506).

## 1. What the crate half added

- **One new FFI export:** `ferrous_transition_set_json(handle, json)` in
  `crates/ferrous-ffi/src/transition.rs`, header regenerated, ABI-covered (valid write reaches the
  collection and leaves `scenes`/`current` alone; bad JSON, unknown kind, negative duration, missing
  kind and 600001 ms are refused with the transition unchanged; nulls invalid).
- `ItemPatch` accepts `transform` (`x,y,scale_x,scale_y,rotation,crop,opacity`) and
  `video_filters`/`audio_filters`/`audio_*` for host ops, with validation.
- **A data bug fixed on the way:** `SetSourceFilterSettings` used to accept an unknown field
  silently (serde ignores a field the variant lacks), store it in the collection, persist it, and
  do nothing. It is now a 400 naming the field, checked against the kind's own re-serialisation.
- The documented request list in `REMOTE-PROTOCOL.md` §2.5 now matches `REQUESTS` in order (it had
  `GetHotkeyList, TriggerHotkeyByName` the wrong way round), enforced by a test that parses the doc.

## 2. The Qt work, with real anchors

The line numbers below were checked against the tree at `5427ad5`, not taken from the earlier plan
(which was off by hundreds of lines).

### 2.1 `EngineBridge`: the transition setter

`enginebridge.h` / `.cpp`:

- `Q_INVOKABLE bool setTransitionJson(const QString &transitionJson);`
- `using TransitionSetFn = qint32 (*)(FerrousEngine *, const char *);` + a member,
- `m_library->resolve("ferrous_transition_set_json")` next to the source-update resolver at
  **`enginebridge.cpp:816`**,
- `{"ferrous_transition_set_json", m_transitionSet != nullptr, false},` next to the presence table at
  **`:938`**,
- the body modelled exactly on `updateSourceJson` (**`:3364`**), with
  `"ferrous_ffi.dll has no transition export; rebuild"` when unresolved.

### 2.2 `RemoteBridge::handleHostOp`: five operations

Inside `remotebridge.cpp` `handleHostOp`, immediately before the final
`return hostError(... "unknown host operation '%1'" ...)` at **`:1449`**:

```cpp
    if (op == QLatin1String("current_transition")) {
        const QJsonValue transition = collection().value(QStringLiteral("transition"));
        return respond(transition.isObject() ? transition : QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("set_scene_item_transform") || op == QLatin1String("set_item_audio")
        || op == QLatin1String("set_item_filters")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        const QString scene = args.value(QStringLiteral("scene")).toString();
        const qulonglong id = args.value(QStringLiteral("item_id")).toVariant().toULongLong();
        if (!findSceneItem(scene, id, nullptr))
            return hostError(QStringLiteral("scene item %1 was not found in scene '%2'").arg(id).arg(scene));
        QJsonObject patch;
        if (op == QLatin1String("set_scene_item_transform"))
            patch.insert(QStringLiteral("transform"), args.value(QStringLiteral("transform")));
        else if (op == QLatin1String("set_item_audio"))
            patch = args.value(QStringLiteral("audio")).toObject();
        else
            patch.insert(args.value(QStringLiteral("chain")).toString() + QStringLiteral("_filters"),
                         args.value(QStringLiteral("filters")));
        if (!m_engine->updateSourceJson(
                id, QString::fromUtf8(QJsonDocument(patch).toJson(QJsonDocument::Compact)))) {
            const QString why = m_engine->lastError();
            return hostError(why.isEmpty() ? QStringLiteral("the engine refused the item change") : why);
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("set_transition")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        const QJsonObject transition = args.value(QStringLiteral("transition")).toObject();
        const QString text = QString::fromUtf8(QJsonDocument(transition).toJson(QJsonDocument::Compact));
        if (!m_engine->setTransitionJson(text)) {
            const QString why = m_engine->lastError();
            return hostError(why.isEmpty() ? QStringLiteral("the engine refused the transition") : why);
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("stop_all_sounds")) {
        emit stopAllSoundsRequested();
        return respond(QJsonValue(QJsonValue::Null));
    }
```

### 2.3 `RemoteBridge::scenesJson`: the item detail

In `scenesJson()`, after `row.insert("source", source);` (**`:1021`**) — copy the collection's detail
keys and add the per-tick cached size:

```cpp
            for (const char *key : { "transform", "audio_volume", "audio_muted", "audio_tracks",
                                     "video_filters", "audio_filters" }) {
                const QJsonValue value = item.value(QLatin1String(key));
                if (!value.isUndefined())
                    row.insert(QLatin1String(key), value);
            }
            if (m_sourceSizes.contains(item.value(QStringLiteral("id")).toVariant().toULongLong()))
                row.insert(QStringLiteral("source_size"),
                           m_sourceSizes.value(item.value(QStringLiteral("id")).toVariant().toULongLong()));
```

with `QHash<qulonglong, QJsonArray> m_sourceSizes;` filled **once per tick** (never per request) from
`sourceInfo(id)` (`{id,ok,code,width,height}`), skipping `ok == false`.

### 2.4 `stop_all_sounds`

`remotebridge.h`: add `void stopAllSoundsRequested();` to the signals. In `Main.qml`, next to the
`hotkeysBridge` `Connections` (**~`:6165`**):

```qml
    Connections {
        target: remoteBridge
        function onStopAllSoundsRequested() { soundboardPanel.stopAll() }
    }
```

Reuse the existing soundboard path; do not add a second audio route.

## 3. Verify cases (none run: no Qt code exists)

1. `current_transition` reports the collection's transition; `set_transition` changes it, keeps the
   duration when only the kind is named, and returns the engine's refusal text (not a generic one)
   for an unknown kind or a negative duration.
2. `set_scene_item_transform` moves a source, and its reply is followed by a `scenes` read that shows
   the new transform.
3. `set_item_audio` and `set_item_filters` write only the named chain; a bad filter setting is
   refused **and the collection is unchanged** (the data bug above).
4. A transform of a source that never started reports `source_size` zeros, not an error.
5. `stop_all_sounds` stops the soundboard (assert through the soundboard's own state).
6. With the bridge pretending to be a shipped host, every new op answers 205 and the original 36
   behave exactly as before.

## 4. Two known limits

- **64 KiB host buffer.** `FERROUS_DISPATCH_HOST_BUFFER` is 64 KiB and the extended `scenes` op is
  roughly +200 B per item, so a very large collection could cross it. Qt fails the write when it
  does not fit, so the op answers 205 and a following read reports "not reported" rather than
  corrupting anything — but the constant is an ABI contract and raising it (a one-liner to 256 KiB,
  which Qt already honours through the `capacity` argument) needs a packaged-build measurement.
- **Sequencing.** Not written yet because the shell's `enginebridge.*`, `Main.qml` and
  `remotebridge.*` are being edited by the OBS plugin UI, dock-migration and accessibility lanes.
  This is the first `ui-qt` task after they land.
