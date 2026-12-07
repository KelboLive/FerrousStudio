import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import FerrousShell

// Self-contained Soundboard dock panel (docs/mockups/ui-editing-docks.html §3).
//
// Layout follows the egui Soundboard (app.rs:4456-4793) and the wave-3 dock
// convention: a 28 px action row (state chip, master meter well, add / edit
// mode), a responsive pad grid that scrolls with the inline editor under it,
// and a master row at the bottom (Stop all + the facts a user needs).
//
// It has no direct engine dependency: the shell binds the `padTriggered` /
// `padReleased` / `stopAllRequested` signals to `soundboardStore`, which plays
// through the engine's own soundboard and persists padAdded/padRemoved/
// padPatched. When that store is present, the `playing` lamps come from its
// 4 Hz `playingIds` poll (one timer in the store, never one per pad) and a
// playback problem is shown in the master row. The standalone preview harness
// has no store, so the component keeps its own state there.
//
// The editor's Test button uses the same real playback (a one-shot preview),
// not a local timer: the engine owns the clip's lifetime and the poll clears
// the lamp when it ends.
//
// Honesty notes (docs/mockups/README.md):
//   * the meter well is drawn with its scale and marks, and stays unlit with a
//     "—" readout: the board's level is the Mixer's SNDBRD strip, not a second
//     tap here, so no number is invented;
//   * there is no master fader here — the board is the Mixer's SNDBRD channel,
//     so its level is that strip's fader (the mockup's own note), and a second
//     unpersisted volume would be a dead control;
//   * pads draw a documented placeholder waveform (SoundboardPad.barFactor).
Rectangle {
    id: root

    // 0 columns = fit as many pads as `padMinWidth` allows. The default 4 is
    // reduced automatically in a narrow dock so a 340 px float still works.
    property int columns: 4
    // 0 rows = pads size from width only (the mockup's square pads). A positive
    // value caps the grid to that many rows in the viewport.
    property int rows: 0
    property real padMinWidth: 96
    property real padMinHeight: 44
    property real padMaxHeight: 1000
    property real padGap: 6
    property string defaultHoldMode: "latch"

    property bool editMode: false
    property string selectedPadId: ""
    property bool editorOpen: false
    property int playingCount: 0

    // Engine-backed playback, mirrored from the shell's SoundboardStore when the
    // context property exists. Without it (the standalone qml.exe preview) the
    // component keeps its own state so the pad state machine can still be
    // exercised. `playbackStatus` is the store's reason when a press cannot
    // play (old DLL, engine down, file not found); it is shown in the master row.
    readonly property var store: (typeof soundboardStore !== "undefined") ? soundboardStore : null
    property bool playbackAvailable: true
    property string playbackStatus: ""

    // Preview/standalone use only. The real shell calls setPads().
    property bool seedDemoPads: false

    property int idCounter: 8

    readonly property int padCount: padModel.count
    readonly property int requestedColumns: columns > 0 ? columns : 999
    readonly property real gridWidth: Math.max(1, scroll.width - 8)
    readonly property int fitColumns: Math.max(1, Math.floor((gridWidth + padGap) / (padMinWidth + padGap)))
    // The pad that holds the grid's one Tab stop (roving focus); follows focus and the arrows.
    property int rovingIndex: 0

    // Arrow keys move the keyboard through the grid in reading order: Left/Right one pad,
    // Up/Down one row (Down from a short last row lands on the last pad), Home/End the ends.
    function movePadFocus(from, key) {
        const count = padRepeater.count;
        if (count <= 0)
            return;
        const columns = Math.max(1, root.effectiveColumns);
        let to = from;
        if (key === Qt.Key_Left)
            to = from - 1;
        else if (key === Qt.Key_Right)
            to = from + 1;
        else if (key === Qt.Key_Up)
            to = from - columns;
        else if (key === Qt.Key_Down)
            to = (from + columns < count) ? from + columns
                                          : ((Math.floor(from / columns) < Math.floor((count - 1) / columns)) ? count - 1 : from);
        else if (key === Qt.Key_Home)
            to = 0;
        else if (key === Qt.Key_End)
            to = count - 1;
        if (to < 0 || to >= count || to === from)
            return;
        const pad = padRepeater.itemAt(to);
        if (pad === null)
            return;
        // Focus first, then move the Tab stop. Qt refuses to clear activeFocusOnTab on the item
        // that currently holds the focus ("Cannot set activeFocusOnTab to false once item is the
        // active focus item"), so naming the new pad before moving focus would leave every pad the
        // keys had visited as an extra Tab stop — measured on 6.8.3: 2 stops after Right, 3 after
        // Down, 5 after End. With this order the grid keeps exactly one stop.
        pad.forceActiveFocus(Qt.TabFocusReason);
        root.rovingIndex = to;
        // Keep the focused pad on screen inside the scrolling grid.
        const at = pad.mapToItem(scroll.contentItem, 0, 0);
        if (at.y < scroll.contentY)
            scroll.contentY = at.y;
        else if (at.y + pad.height > scroll.contentY + scroll.height)
            scroll.contentY = at.y + pad.height - scroll.height;
        // Scrolling the grid must not take the focus from the pad it scrolled to; a floated dock's
        // content item otherwise ends up with it and the next arrow key goes nowhere.
        pad.forceActiveFocus(Qt.TabFocusReason);
    }

    readonly property int effectiveColumns: Math.max(1, Math.min(requestedColumns, fitColumns))
    readonly property real cellWidth: Math.max(padMinWidth, (gridWidth - padGap * (effectiveColumns - 1)) / effectiveColumns)
    readonly property real rowFitHeight: rows > 0 ? (scroll.height - padGap * (rows - 1)) / rows : 9999
    // `.pad{aspect-ratio:1}`: square, capped by the viewport only when a fixed
    // row count is requested.
    readonly property real cellHeight: Math.max(padMinHeight, Math.min(padMaxHeight, Math.min(cellWidth, rowFitHeight)))

    property string keyHeldPadId: ""
    property string previewPadId: ""

    signal padTriggered(var pad)
    signal padReleased(string padId)
    signal padAdded(var pad)
    signal padRemoved(string padId)
    signal padPatched(var patch)
    signal stopAllRequested
    signal browseRequested(string padId)

    readonly property var pads: padModel

    ListModel {
        id: padModel
    }

    function indexOfPad(padId) {
        for (let i = 0; i < padModel.count; ++i) {
            if (padModel.get(i).padId === padId)
                return i;
        }
        return -1;
    }

    function padById(padId) {
        const i = indexOfPad(padId);
        return i >= 0 ? padModel.get(i) : null;
    }

    function padItem(padId) {
        for (let i = 0; i < padRepeater.count; ++i) {
            const item = padRepeater.itemAt(i);
            if (item && item.padId === padId)
                return item;
        }
        return null;
    }

    function recountPlaying() {
        let n = 0;
        for (let i = 0; i < padModel.count; ++i) {
            if (padModel.get(i).playing)
                ++n;
        }
        root.playingCount = n;
    }

    function normalizePad(pad) {
        return {
            padId: pad.padId !== undefined ? ("" + pad.padId) : ("pad-" + (++root.idCounter)),
            label: pad.label !== undefined ? ("" + pad.label) : "New pad",
            soundName: pad.soundName !== undefined ? ("" + pad.soundName) : "",
            soundSlot: pad.soundSlot !== undefined ? ("" + pad.soundSlot) : "1",
            hotkey: pad.hotkey !== undefined ? ("" + pad.hotkey) : "",
            color: pad.color !== undefined ? ("" + pad.color) : "",
            holdMode: pad.holdMode !== undefined ? ("" + pad.holdMode) : root.defaultHoldMode,
            retrigger: pad.retrigger !== undefined ? ("" + pad.retrigger) : "restart",
            volume: pad.volume !== undefined ? pad.volume : 1.0,
            playing: pad.playing === true
        };
    }

    function setPads(list) {
        padModel.clear();
        const source = list || [];
        let maxNumber = 0;
        for (let i = 0; i < source.length; ++i) {
            const pad = normalizePad(source[i]);
            padModel.append(pad);
            const match = /^pad-(\d+)$/.exec(pad.padId);
            if (match)
                maxNumber = Math.max(maxNumber, parseInt(match[1], 10));
        }
        root.idCounter = Math.max(root.idCounter, maxNumber);
        if (root.selectedPadId !== "" && indexOfPad(root.selectedPadId) < 0)
            root.closeEditor();
        root.recountPlaying();
    }

    function loadDemoPads() {
        root.idCounter = 8;
        root.setPads([
            {
                padId: "pad-1",
                label: "Air Horn",
                soundName: "airhorn.wav",
                soundSlot: "1",
                hotkey: "1",
                color: "#f2c04a",
                holdMode: "momentary",
                retrigger: "restart",
                volume: 1.0
            },
            {
                padId: "pad-2",
                label: "Applause",
                soundName: "applause.ogg",
                soundSlot: "2",
                hotkey: "2",
                color: "#46c97a",
                holdMode: "latch",
                retrigger: "restart",
                volume: 1.0
            },
            {
                padId: "pad-3",
                label: "Rimshot",
                soundName: "rimshot.wav",
                soundSlot: "3",
                hotkey: "3",
                color: "#e5484d",
                holdMode: "toggle",
                retrigger: "stop",
                volume: 1.0
            },
            {
                padId: "pad-4",
                label: "Ba Dum Tss",
                soundName: "ba-dum-tss.wav",
                soundSlot: "4",
                hotkey: "4",
                color: "#6aa7ff",
                holdMode: "latch",
                retrigger: "overlap",
                volume: 1.0
            },
            {
                padId: "pad-5",
                label: "Drum Roll",
                soundName: "drum-roll.ogg",
                soundSlot: "5",
                hotkey: "5",
                color: "#a78bfa",
                holdMode: "toggle",
                retrigger: "stop",
                volume: 1.0
            },
            {
                padId: "pad-6",
                label: "Bruh",
                soundName: "bruh.mp3",
                soundSlot: "6",
                hotkey: "6",
                color: "#c084fc",
                holdMode: "latch",
                retrigger: "restart",
                volume: 1.0
            },
            {
                padId: "pad-7",
                label: "Victory",
                soundName: "victory.wav",
                soundSlot: "7",
                hotkey: "7",
                color: "#5eead4",
                holdMode: "momentary",
                retrigger: "restart",
                volume: 1.0
            },
            {
                padId: "pad-8",
                label: "Sad Trombone",
                soundName: "sad-trombone.wav",
                soundSlot: "8",
                hotkey: "8",
                color: "#ff8a3d",
                holdMode: "latch",
                retrigger: "stop",
                volume: 1.0
            }
        ]);
    }

    function addPad(extra) {
        const n = ++root.idCounter;
        const id = "pad-" + n;
        const pad = {
            padId: id,
            label: "Pad " + n,
            soundName: "",
            soundSlot: ("" + Math.min(16, n)),
            hotkey: n <= 9 ? ("" + n) : "",
            color: "",
            holdMode: root.defaultHoldMode,
            retrigger: "restart",
            volume: 1.0,
            playing: false
        };
        if (extra) {
            for (const key in extra) {
                if (extra.hasOwnProperty(key))
                    pad[key] = extra[key];
            }
        }
        padModel.append(pad);
        root.recountPlaying();
        const added = root.padById(id);
        root.openEditor(id);
        root.padAdded(added);
        return added;
    }

    function removePad(padId) {
        const i = indexOfPad(padId);
        if (i < 0)
            return;
        padModel.remove(i);
        if (root.selectedPadId === padId)
            root.closeEditor();
        root.recountPlaying();
        root.padRemoved(padId);
    }

    function applyPatch(patch) {
        if (!patch || patch.padId === undefined)
            return;
        const i = indexOfPad(patch.padId);
        if (i < 0)
            return;
        const roles = ["label", "soundName", "soundSlot", "hotkey", "color", "holdMode", "retrigger", "volume"];
        for (let r = 0; r < roles.length; ++r) {
            const key = roles[r];
            if (patch[key] !== undefined)
                padModel.setProperty(i, key, patch[key]);
        }
        root.recountPlaying();
        root.padPatched(patch);
        if (root.editorOpen && root.selectedPadId === patch.padId)
            editor.loadPad(root.padById(patch.padId));
    }

    function openEditor(padId) {
        const pad = root.padById(padId);
        if (!pad)
            return;
        root.selectedPadId = padId;
        root.editorOpen = true;
        editor.loadPad(pad);
        Qt.callLater(function () {
            if (scroll.contentHeight > scroll.height)
                scroll.contentY = Math.max(0, contentColumn.height - scroll.height);
        });
    }

    function closeEditor() {
        root.editorOpen = false;
        root.selectedPadId = "";
        editor.confirmRemove = false;
    }

    function setPadPlaying(padId, playing) {
        const i = indexOfPad(padId);
        if (i < 0)
            return;
        if (padModel.get(i).playing === playing)
            return;
        padModel.setProperty(i, "playing", playing);
        root.recountPlaying();
    }

    // The engine's playing list is the truth for the lamps. It replaces every local `playing`
    // flag in one pass, so the pad indicator cannot drift from what is actually audible.
    function applyPlayback(ids, available, status) {
        root.playbackAvailable = available === true
        root.playbackStatus = (status === undefined || status === null) ? "" : ("" + status)
        const live = {}
        const list = ids || []
        for (let i = 0; i < list.length; ++i)
            live["" + list[i]] = true
        for (let i = 0; i < padModel.count; ++i) {
            const pad = padModel.get(i)
            const on = live[pad.padId] === true
            if (pad.playing !== on)
                padModel.setProperty(i, "playing", on)
        }
        root.recountPlaying()
        if (root.previewPadId !== "" && live[root.previewPadId] !== true)
            root.previewPadId = ""
    }

    function syncPlayback() {
        if (root.store === null)
            return
        root.applyPlayback(root.store.playingIds, root.store.playbackAvailable,
                           root.store.playbackStatus)
    }

    function handleTriggered(padId, holdMode) {
        // Optimistic only when playback exists: the next playing poll confirms or clears it, so
        // the lamp does not blink while the decoder starts. With no engine the pad must not
        // pretend to sound.
        if (root.playbackAvailable)
            root.setPadPlaying(padId, true)
        const pad = root.padById(padId)
        if (pad)
            root.padTriggered(pad)
    }

    function handleReleased(padId) {
        if (root.playbackAvailable)
            root.setPadPlaying(padId, false)
        root.padReleased(padId)
    }

    function pressPad(padId) {
        const item = root.padItem(padId);
        if (item)
            item.beginPress();
    }

    function releasePad(padId) {
        const item = root.padItem(padId);
        if (item)
            item.endPress();
    }

    function triggerPad(padId) {
        root.pressPad(padId);
    }

    function stopPad(padId) {
        root.setPadPlaying(padId, false);
        root.padReleased(padId);
    }

    function previewPad(padId) {
        const pad = root.padById(padId);
        if (!pad)
            return;
        root.previewPadId = padId;
        if (root.store !== null) {
            // Real playback: a one-shot preview owned by the engine, and the playing poll clears
            // the lamp when the clip ends. No local 1.4 s fake timer.
            if (root.playbackAvailable)
                root.setPadPlaying(padId, true);
            root.store.previewPad(pad);
        } else {
            // Standalone component preview: there is no engine to own the clip's lifetime, so
            // the pad stays lit until Stop all. The shipping shell always has a store.
            root.setPadPlaying(padId, true);
        }
    }

    function stopAll() {
        for (let i = 0; i < padModel.count; ++i)
            padModel.setProperty(i, "playing", false);
        root.playingCount = 0;
        root.previewPadId = "";
        root.stopAllRequested();
    }

    function comboForEvent(event) {
        const parts = [];
        if (event.modifiers & Qt.ControlModifier)
            parts.push("ctrl");
        if (event.modifiers & Qt.AltModifier)
            parts.push("alt");
        if (event.modifiers & Qt.ShiftModifier)
            parts.push("shift");
        if (event.modifiers & Qt.MetaModifier)
            parts.push("meta");

        let key = "";
        if (event.key >= Qt.Key_A && event.key <= Qt.Key_Z)
            key = String.fromCharCode(event.key);
        else if (event.key >= Qt.Key_0 && event.key <= Qt.Key_9)
            key = String.fromCharCode(event.key);
        else if (event.key >= Qt.Key_F1 && event.key <= Qt.Key_F24)
            key = "f" + (event.key - Qt.Key_F1 + 1);
        else if (event.key === Qt.Key_Space)
            key = "space";
        else if (event.key === Qt.Key_Tab)
            key = "tab";
        else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter)
            key = "enter";
        else
            key = ("" + event.text).toLowerCase();

        parts.push(key);
        return parts.join("+");
    }

    function normalizeCombo(combo) {
        return ("" + combo).toLowerCase().replace(/control/g, "ctrl").replace(/\s+/g, "").replace(/command/g, "meta").replace(/win/g, "meta");
    }

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0
    focus: true

    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("Soundboard")

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space3
        spacing: Theme.space3

        // ---------------------------------------------------------- action row
        // KDDW owns the dock title bar, so the guest does not repeat the panel
        // name: the row carries state, the board level and the two actions.
        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.railHeight
            spacing: Theme.space2

            Rectangle {
                id: stateChip
                readonly property bool live: root.playingCount > 0

                Layout.alignment: Qt.AlignVCenter
                implicitHeight: 18
                implicitWidth: chipText.implicitWidth + Theme.space3 * 2
                radius: Theme.pill(height)
                color: stateChip.live
                       ? Qt.rgba(Theme.ok.r, Theme.ok.g, Theme.ok.b, 0.20)
                       : Theme.surface
                border.width: Theme.borderWidth
                border.color: stateChip.live
                              ? Qt.rgba(Theme.ok.r, Theme.ok.g, Theme.ok.b, 0.40)
                              : Theme.lineSoft

                Text {
                    id: chipText
                    anchors.centerIn: parent
                    text: stateChip.live ? qsTr("%1 playing").arg(root.playingCount)
                                         : qsTr("idle")
                    color: stateChip.live ? Theme.ok : Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }
            }

            // Master meter well. The scale is painted once (kit meter rule) and
            // nothing is lit: there is no level source in this panel, so the
            // readout stays at "—" rather than a made-up dBFS.
            Item {
                id: meterWell
                readonly property int innerWidth: Math.max(1, width - Theme.borderWidth * 2)
                readonly property int zone1: Math.round(innerWidth * 0.58)
                readonly property int zone2: Math.round(innerWidth * 0.24)

                visible: root.width >= 360
                Layout.alignment: Qt.AlignVCenter
                // 92 px: the mockup's meter width (ui-editing-docks.html
                // `.meter{width:92px}`), the same track the mixer uses.
                Layout.preferredWidth: 92
                Layout.preferredHeight: 6

                Rectangle {
                    anchors.fill: parent
                    radius: Theme.pill(height)
                    color: Theme.bg
                    border.width: Theme.borderWidth
                    border.color: Theme.lineSoft
                }

                Rectangle {
                    x: Theme.borderWidth
                    y: Theme.borderWidth
                    width: meterWell.zone1
                    height: meterWell.height - Theme.borderWidth * 2
                    radius: 1
                    color: Qt.rgba(Theme.ok.r, Theme.ok.g, Theme.ok.b, 0.22)
                }

                Rectangle {
                    x: Theme.borderWidth + meterWell.zone1
                    y: Theme.borderWidth
                    width: meterWell.zone2
                    height: meterWell.height - Theme.borderWidth * 2
                    color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.22)
                }

                Rectangle {
                    x: Theme.borderWidth + meterWell.zone1 + meterWell.zone2
                    y: Theme.borderWidth
                    width: Math.max(0, meterWell.innerWidth - meterWell.zone1 - meterWell.zone2)
                    height: meterWell.height - Theme.borderWidth * 2
                    radius: 1
                    color: Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.22)
                }

                // −18 dB and −6 dB marks.
                Rectangle {
                    x: Theme.borderWidth + meterWell.zone1
                    y: Theme.borderWidth
                    width: 1
                    height: meterWell.height - Theme.borderWidth * 2
                    color: Qt.rgba(Theme.bg.r, Theme.bg.g, Theme.bg.b, 0.65)
                }

                Rectangle {
                    x: Theme.borderWidth + meterWell.zone1 + meterWell.zone2
                    y: Theme.borderWidth
                    width: 1
                    height: meterWell.height - Theme.borderWidth * 2
                    color: Qt.rgba(Theme.bg.r, Theme.bg.g, Theme.bg.b, 0.65)
                }
            }

            Text {
                visible: meterWell.visible
                Layout.alignment: Qt.AlignVCenter
                text: "—"
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                Accessible.name: qsTr("Board level: no data")

                HoverHandler {
                    id: levelHover
                }

                FerrousToolTip {
                    text: qsTr("No audio engine yet, so the board level is not measured.\nThe pads' own level is the Mixer's SNDBRD strip.")
                    shown: levelHover.hovered
                }
            }

            Item {
                Layout.fillWidth: true
            }

            FerrousButton {
                iconOnly: true
                iconName: "plus"                           // sheet: Add
                onClicked: root.addPad()
                Accessible.name: qsTr("Add a pad")
                FerrousToolTip {
                    text: qsTr("Add a pad")
                    shown: parent.hovered
                }
            }

            FerrousButton {
                iconOnly: true
                iconName: "edit"                           // sheet: pencil
                selected: root.editMode
                onClicked: root.editMode = !root.editMode
                Accessible.name: qsTr("Edit pads")
                Accessible.description: root.editMode
                                        ? qsTr("On: click a pad to edit it")
                                        : qsTr("Off: click a pad to play it")
                FerrousToolTip {
                    text: root.editMode ? qsTr("Edit mode: click a pad to edit")
                                                : qsTr("Editing is off: click a pad to play")
                    shown: parent.hovered
                }
            }
        }

        // ------------------------------------------------------------- pad grid
        Flickable {
            id: scroll
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            contentWidth: width
            contentHeight: contentColumn.height
            boundsBehavior: Flickable.StopAtBounds

            ScrollBar.vertical: ScrollBar {
                id: vbar
                policy: ScrollBar.AsNeeded
                width: 8
            }

            Column {
                id: contentColumn
                width: Math.max(1, scroll.width - (vbar.visible ? 10 : 2))
                height: implicitHeight
                spacing: root.padGap

                Grid {
                    id: padGrid
                    width: parent.width
                    columns: root.effectiveColumns
                    columnSpacing: root.padGap
                    rowSpacing: root.padGap
                    visible: root.padCount > 0

                    Repeater {
                        id: padRepeater
                        model: padModel

                        SoundboardPad {
                            // One Tab stop for the whole grid; arrows move between pads.
                            tabStop: index === Math.min(root.rovingIndex, padRepeater.count - 1)
                            onActiveFocusChanged: {
                                if (activeFocus)
                                    root.rovingIndex = index;
                            }
                            onNavigate: function (key) {
                                root.movePadFocus(index, key);
                            }
                            width: root.cellWidth
                            height: root.cellHeight
                            padId: model.padId
                            label: model.label
                            soundName: model.soundName
                            soundSlot: model.soundSlot
                            hotkey: model.hotkey
                            padColor: model.color
                            hasCustomColor: model.color !== ""
                            holdMode: model.holdMode
                            retrigger: model.retrigger
                            playing: model.playing
                            selected: root.selectedPadId === model.padId
                            editMode: root.editMode
                            unavailableReason: root.playbackAvailable
                                               ? ""
                                               : (root.playbackStatus !== ""
                                                  ? root.playbackStatus
                                                  : qsTr("Audio playback is unavailable"))

                            onTriggered: function (padId, holdMode) {
                                root.handleTriggered(padId, holdMode);
                            }
                            onReleased: function (padId) {
                                root.handleReleased(padId);
                            }
                            onEditRequested: function (padId) {
                                root.openEditor(padId);
                            }
                            onContextRequested: function (padId, x, y) {
                                padContext.padId = padId;
                                const p = root.mapFromItem(null, x, y);
                                padContext.popupAt(p.x, p.y);
                            }
                        }
                    }

                    // The mockup's empty slot: one dashed cell after the last
                    // pad, "+ drop a sound". It is the affordance the board was
                    // missing — adding a pad used to need the header's icon.
                    // The kit has no dashed stroke primitive, so the frame is
                    // the 1 px hairline the rest of the kit uses.
                    Rectangle {
                        id: emptySlot

                        width: root.cellWidth
                        height: root.cellHeight
                        visible: root.padCount > 0
                        radius: Theme.radiusSm
                        color: emptyHover.hovered
                               ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.05)
                               : "transparent"
                        border.width: Theme.borderWidth
                        border.color: emptyHover.hovered ? Theme.accentDim : Theme.border

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("Add a pad")
                        Accessible.description: qsTr("Drop a sound on the board")

                        HoverHandler {
                            id: emptyHover
                            cursorShape: Qt.PointingHandCursor
                        }

                        TapHandler {
                            onTapped: root.addPad()
                        }

                        Column {
                            anchors.centerIn: parent
                            spacing: Theme.space1

                            Text {
                                anchors.horizontalCenter: parent.horizontalCenter
                                text: "+"
                                color: emptyHover.hovered ? Theme.muted : Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontHeading
                                font.weight: Font.Light
                            }

                            Text {
                                anchors.horizontalCenter: parent.horizontalCenter
                                text: qsTr("drop a sound")
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }
                    }
                }

                FerrousEmptyState {
                    width: parent.width
                    height: 150
                    visible: root.padCount === 0
                    glyph: "\uE8D6"                        // MDL2 Audio; mapped to "speaker"
                    title: qsTr("No pads yet")
                    body: qsTr("Add a pad to play a sound from the board.")
                    primaryText: qsTr("Add pad")
                    onPrimaryClicked: root.addPad()
                }

                PadEditor {
                    id: editor
                    width: parent.width
                    visible: root.editorOpen && root.selectedPadId !== ""
                    onPatchApplied: function (patch) {
                        root.applyPatch(patch);
                    }
                    onRemoveRequested: function (padId) {
                        root.removePad(padId);
                    }
                    onPreviewRequested: function (padId) {
                        root.previewPad(padId);
                    }
                    onBrowseRequested: function (padId) {
                        root.browseRequested(padId);
                    }
                    onClosed: root.closeEditor()
                }
            }
        }

        // ----------------------------------------------------------- master row
        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.controlSm
            spacing: Theme.space3

            FerrousButton {
                text: qsTr("Stop all")
                compact: true
                // Stops every voice the engine owns, not just the pads this panel lit.
                enabled: root.playingCount > 0 && root.playbackAvailable
                onClicked: root.stopAll()
                Accessible.description: root.playbackAvailable
                                        ? qsTr("Silence every playing pad")
                                        : qsTr("No audio playback: %1").arg(root.playbackStatus)
                FerrousToolTip {
                    text: root.playbackAvailable
                          ? qsTr("Stop every playing pad")
                          : (root.playbackStatus !== ""
                             ? root.playbackStatus
                             : qsTr("Audio playback is unavailable"))
                    shown: parent.hovered
                }
            }

            Text {
                Layout.alignment: Qt.AlignVCenter
                text: qsTr("%1 pads").arg(root.padCount)
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }

            Item {
                Layout.fillWidth: true
            }

            // A playback problem wins over the hint line: it is the one fact the
            // user needs when a pad press did not sound. No new row, no height
            // change; the tooltip carries the untruncated reason.
            Text {
                id: hintText
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                horizontalAlignment: Text.AlignRight
                text: root.playbackStatus !== ""
                      ? root.playbackStatus
                      : root.editMode ? qsTr("Edit mode · click a pad to edit")
                                      : root.selectedPadId !== ""
                                        ? qsTr("Space plays the selected pad · right-click to edit")
                                        : qsTr("Click to play · right-click to edit")
                color: root.playbackStatus !== "" ? Theme.warn : Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight

                HoverHandler {
                    id: hintHover
                }

                FerrousToolTip {
                    text: root.playbackStatus
                    shown: hintHover.hovered && root.playbackStatus !== ""
                }
            }
        }
    }

    FerrousMenu {
        id: padContext
        property string padId: ""

        function popupAt(x, y) {
            popup(x, y);
        }

        FerrousMenuItem {
            text: qsTr("Edit pad")
            onTriggered: root.openEditor(padContext.padId)
        }
        FerrousMenuItem {
            text: qsTr("Preview")
            onTriggered: root.previewPad(padContext.padId)
        }
        FerrousMenuRule { }
        FerrousMenuItem {
            text: qsTr("Remove pad")
            onTriggered: root.removePad(padContext.padId)
        }
    }

    Keys.onPressed: function (event) {
        if (event.isAutoRepeat)
            return;
        if (root.editorOpen && editor.hasFocus)
            return;
        // The grid is one Tab stop: arrows work from the panel too, not only from the focused pad
        // (a floated dock can hold focus on the panel while a pad is the roving target).
        if (event.key === Qt.Key_Left || event.key === Qt.Key_Right
                || event.key === Qt.Key_Up || event.key === Qt.Key_Down
                || event.key === Qt.Key_Home || event.key === Qt.Key_End) {
            root.movePadFocus(root.rovingIndex, event.key);
            event.accepted = true;
            return;
        }
        if (event.key === Qt.Key_Escape && root.editorOpen) {
            root.closeEditor();
            event.accepted = true;
            return;
        }

        // Local shortcut matching only; the real shell also registers these
        // chords globally. Pads show the hint either way.
        const combo = root.comboForEvent(event);
        for (let i = 0; i < padModel.count; ++i) {
            const pad = padModel.get(i);
            if (pad.hotkey !== "" && root.normalizeCombo(pad.hotkey) === combo) {
                root.keyHeldPadId = pad.padId;
                root.pressPad(pad.padId);
                event.accepted = true;
                return;
            }
        }

        if (event.key === Qt.Key_Space && root.selectedPadId !== "") {
            root.keyHeldPadId = root.selectedPadId;
            root.pressPad(root.selectedPadId);
            event.accepted = true;
        }
    }

    Keys.onReleased: function (event) {
        if (event.isAutoRepeat)
            return;
        if (root.keyHeldPadId !== "") {
            root.releasePad(root.keyHeldPadId);
            root.keyHeldPadId = "";
            event.accepted = true;
        }
    }

    // The store polls the engine at 4 Hz only while something is playing; this is the one
    // consumer of its playing list, so a pad's lamp cannot be fed by two sources.
    Connections {
        target: root.store

        function onPlaybackChanged() {
            root.syncPlayback();
        }
    }

    Component.onCompleted: {
        if (root.seedDemoPads)
            root.loadDemoPads();
        else
            root.recountPlaying();
        root.syncPlayback();
    }
}
