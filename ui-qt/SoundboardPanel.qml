import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import FerrousShell

// Self-contained Soundboard dock panel.
//
// Layout follows the egui Soundboard (app.rs:4456-4793): a responsive pad grid
// that scrolls, a header toolbar (add / edit mode / stop-all) and the selected
// pad's inline editor. It has no engine dependency: the shell binds the
// `padTriggered` / `padReleased` / `stopAllRequested` signals to the audio
// backend and keeps `playing` in sync with `setPadPlaying()`.
Rectangle {
    id: root

    // 0 columns = fit as many pads as `padMinWidth` allows. The default 4 is
    // reduced automatically in a narrow dock so a 340 px float still works.
    property int columns: 4
    // 0 rows = pad height from width only. Otherwise the cell height is sized
    // so this many rows fit the viewport, clamped to the egui 44-64 px range.
    property int rows: 4
    property real padMinWidth: 96
    property real padMinHeight: 44
    property real padMaxHeight: 64
    property real padGap: 6
    property string defaultHoldMode: "latch"

    property bool editMode: false
    property string selectedPadId: ""
    property bool editorOpen: false
    property int playingCount: 0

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
        root.rovingIndex = to;
        const pad = padRepeater.itemAt(to);
        if (pad === null)
            return;
        pad.forceActiveFocus(Qt.TabFocusReason);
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
    readonly property real cellHeight: Math.max(padMinHeight, Math.min(padMaxHeight, Math.min(cellWidth * 0.62, rowFitHeight)))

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

    function handleTriggered(padId, holdMode) {
        root.setPadPlaying(padId, true);
        const pad = root.padById(padId);
        if (pad)
            root.padTriggered(pad);
    }

    function handleReleased(padId) {
        root.setPadPlaying(padId, false);
        root.padReleased(padId);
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
        root.setPadPlaying(padId, true);
        root.padTriggered(pad);
        previewTimer.restart();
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

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft
    focus: true

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 1
        radius: parent.radius
        color: Qt.rgba(1, 1, 1, 0.05)
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3

        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: 22
            spacing: Theme.space2

            Text {
                text: "SOUNDBOARD"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            Text {
                text: root.padCount
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                Layout.leftMargin: 2
            }

            Text {
                text: root.effectiveColumns + " × " + (root.rows > 0 ? root.rows : "auto")
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                Layout.leftMargin: 2
            }

            Item {
                Layout.fillWidth: true
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "+"
                compact: true
                onClicked: root.addPad()
                ToolTip.visible: hovered
                ToolTip.text: "Add a pad"
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "✎"
                compact: true
                selected: root.editMode
                onClicked: root.editMode = !root.editMode
                ToolTip.visible: hovered
                ToolTip.text: root.editMode ? "Edit mode: click a pad to edit" : "Editing is off: click a pad to play"
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "■"
                compact: true
                enabled: root.playingCount > 0
                onClicked: root.stopAll()
                ToolTip.visible: hovered
                ToolTip.text: "Stop all sounds"
            }
        }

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
                }

                Rectangle {
                    visible: root.padCount === 0
                    width: parent.width
                    height: 86
                    radius: Theme.radiusSm
                    color: Theme.panel
                    border.width: 1
                    border.color: Theme.lineSoft

                    Column {
                        anchors.centerIn: parent
                        spacing: Theme.space2

                        Text {
                            anchors.horizontalCenter: parent.horizontalCenter
                            text: "No sounds yet"
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontBody
                            font.weight: Font.DemiBold
                        }

                        Text {
                            anchors.horizontalCenter: parent.horizontalCenter
                            text: "Use + above to add a pad."
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                        }
                    }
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

        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: 12
            spacing: Theme.space2

            Text {
                text: root.padCount + " pads · " + root.playingCount + " playing"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }

            Item {
                Layout.fillWidth: true
            }

            Text {
                text: root.editMode ? "Edit mode · click a pad to edit" : "Click to play · right-click to edit"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }
    }

    Menu {
        id: padContext
        property string padId: ""

        function popupAt(x, y) {
            popup(x, y);
        }

        MenuItem {
            text: "✏  Edit"
            onTriggered: root.openEditor(padContext.padId)
        }
        MenuItem {
            text: "▶  Preview"
            onTriggered: root.previewPad(padContext.padId)
        }
        MenuSeparator {}
        MenuItem {
            text: "🗑  Remove"
            onTriggered: root.removePad(padContext.padId)
        }
    }

    Timer {
        id: previewTimer
        interval: 1400
        repeat: false
        onTriggered: {
            if (root.previewPadId !== "") {
                root.setPadPlaying(root.previewPadId, false);
                root.padReleased(root.previewPadId);
                root.previewPadId = "";
            }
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
            root.movePadFocus(root.rovingIndex, event.key)
            event.accepted = true
            return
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

    Component.onCompleted: {
        if (root.seedDemoPads)
            root.loadDemoPads();
        else
            root.recountPlaying();
    }
}
