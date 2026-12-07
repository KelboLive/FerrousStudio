import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Properties dock for the source selected in SourcesPanel. The Source tab is generated from the
// catalog (SourceEditor): every kind the engine describes is editable without a QML change. The
// Transform tab keeps the four transform fields and their 140 ms debounce. Native size and error
// come from ferrous_source_info; the Source tab also surfaces the engine's error with a Re-pick.
Rectangle {
    id: root

    property real selectedSourceId: -1
    property real tx: 0
    property real ty: 0
    property real tscale: 1
    property real topacity: 1
    property string infoText: ""
    // 0 = Source, 1 = Transform.
    property int tab: 0
    // The engine's text for the last refused edit of this source (a group's non-uniform scale, a
    // rejected opacity...). Shown inline; the row snaps back to what the engine holds, visibly.
    property string refusal: ""
    readonly property bool isGroup: root.sourceData.valid && root.sourceData.isGroup === true

    // The reasons a group's controls are disabled: the engine's own validation text for each
    // refused field (crates/ferrous-core/src/groups.rs, group_restrictions).
    readonly property string groupOpacityReason:
        qsTr("transform.opacity: a group has no picture to fade; set opacity on its members")
    readonly property string groupFiltersReason:
        qsTr("video_filters: a group has no picture to filter; filter its members")
    // A pick-first kind staged by Add Source: the Source tab opens in create mode.
    property string createKind: ""
    // --verify drives the generated editor through this alias.
    property alias sourceEditor: sourceEditor

    // "Filters…" switches the Properties group to the Filters tab (KDDW).
    signal filtersRequested()
    // Empty-state "Add source" jumps to the Sources dock's add menu.
    signal addSourceRequested()
    // A staged pick-first source was created; the shell selects the new row.
    signal sourceCreated()

    // Dock chrome: the KDDW title bar is this dock's single 30 px header
    // (mockup `.dockh`); Float/Close are its own keys. The rail's kind/name
    // fact is dropped and the dock registers no header actions, so there is no
    // second row. `dockActive` stays the current-tab marker.
    property bool dockActive: false
    signal dockCommand(string command)

    readonly property var sourceData: {
        const list = engineBridge.sources
        for (let i = 0; i < list.length; ++i) {
            if (Number(list[i].id) === Number(root.selectedSourceId)) {
                const item = list[i]
                return {
                    valid: true,
                    id: item.id,
                    name: item.name,
                    kind: item.kind,
                    kindLabel: item.kindLabel,
                    visible: item.visible,
                    locked: item.locked,
                    isGroup: item.isGroup === true,
                    childCount: item.childCount !== undefined ? Number(item.childCount) : 0,
                    audioVolume: item.audioVolume !== undefined ? Number(item.audioVolume) : 1,
                    audioMuted: item.audioMuted === true,
                    x: item.x,
                    y: item.y,
                    scaleX: item.scaleX,
                    scaleY: item.scaleY,
                    opacity: item.opacity
                }
            }
        }
        return { valid: false }
    }

    function syncFromSource() {
        const source = root.sourceData
        if (!source.valid)
            return
        root.tx = Number(source.x)
        root.ty = Number(source.y)
        root.tscale = Number(source.scaleX)
        root.topacity = Number(source.opacity)
        const info = JSON.parse(engineBridge.sourceInfo(Number(source.id)))
        if (info.width > 0 && info.height > 0)
            root.infoText = "native " + info.width + " × " + info.height
        else if (info.error !== undefined && info.error !== "")
            root.infoText = "source error: " + info.error
        else
            root.infoText = "native size not reported yet"
    }

    function commitTransform() {
        const source = root.sourceData
        if (!source.valid)
            return
        // A group keeps its opacity at 1 (the engine refuses anything else).
        const ok = engineBridge.setSourceTransform(Number(source.id), root.tx, root.ty,
                                                   root.tscale,
                                                   root.isGroup ? 1 : root.topacity)
        root.refusal = ok ? "" : engineBridge.lastError
        if (!ok)
            root.syncFromSource()
    }

    // Group audio: volume and mute multiply down to the members; nothing else about audio applies.
    function setGroupAudio(volume, muted) {
        const source = root.sourceData
        if (!source.valid || !root.isGroup)
            return
        const ok = engineBridge.updateSourceJson(Number(source.id),
                                                 JSON.stringify({ audio_volume: volume,
                                                                  audio_muted: muted }))
        root.refusal = ok ? "" : engineBridge.lastError
    }

    // Used by --verify and by the Reset button.
    function setTransform(x, y, scale, opacity) {
        root.tx = x
        root.ty = y
        root.tscale = scale
        root.topacity = opacity
        root.commitTransform()
    }

    // Add Source asked for a pick-first kind: stage it and show the Source tab.
    function beginCreate(kind) {
        root.createKind = kind
        root.tab = 0
        sourceEditor.beginCreate(kind)
    }

    function toggleVisibility() {
        const source = root.sourceData
        if (source.valid)
            engineBridge.setSourceVisible(Number(source.id), !source.visible)
    }

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0

    // The group whose Transform tab was already opened for it (-1: none), so choosing the Source
    // tab by hand on a group is not undone by the next refresh.
    property real groupTabFor: -1

    onSelectedSourceIdChanged: root.refusal = ""

    onSourceDataChanged: {
        // A group has no fields of its own: its position and scale are the whole editor.
        if (root.sourceData.valid && root.sourceData.isGroup === true) {
            if (root.groupTabFor !== Number(root.selectedSourceId)) {
                root.groupTabFor = Number(root.selectedSourceId)
                root.tab = 1
            }
        } else {
            root.groupTabFor = -1
        }
        if (root.sourceData.valid)
            root.syncFromSource()
        else
            root.infoText = ""
        if (root.selectedSourceId > 0)
            root.createKind = ""
    }

    // Volume scrubbing: write once the value settles, not on every pixel.
    Timer {
        id: groupVolumeDebounce
        property real pending: 1
        interval: 140
        repeat: false
        onTriggered: root.setGroupAudio(pending, root.sourceData.audioMuted)
    }

    Timer {
        id: commitDebounce
        interval: 140
        repeat: false
        onTriggered: root.commitTransform()
    }

    Component.onCompleted: if (root.sourceData.valid) root.syncFromSource()

    // One section header for the whole panel (C10): 12/600 label, 1 px rule,
    // 12 px inset. Sections replaced the undivided stack the audit found.
    component SectionHeader: ColumnLayout {
        id: section

        property string title: ""

        Layout.fillWidth: true
        spacing: Theme.space2

        Text {
            text: section.title
            color: Theme.text
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            font.weight: Font.DemiBold
        }

        Rectangle {
            Layout.fillWidth: true
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // Empty state (C07): title, body and an action instead of one 11 px line.
        FerrousEmptyState {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: !root.sourceData.valid && root.createKind === ""
            glyph: "\uE8B7"          // MDL2 Folder; FerrousEmptyState maps it to "folder"
            title: qsTr("Nothing selected")
            body: qsTr("Select a source to edit its transform, or add one.")
            primaryText: qsTr("Add source")
            onPrimaryClicked: root.addSourceRequested()
        }

        // The mockup's `.dh`: the source identity and its three keys sit above
        // both tabs, not only inside Transform.
        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.preferredHeight: Theme.rowDock
            visible: root.sourceData.valid || root.createKind !== ""
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                Layout.maximumWidth: 120
                text: root.sourceData.valid ? root.sourceData.name : ""
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
                font.weight: Font.DemiBold
                elide: Text.ElideRight
            }

            Rectangle {
                implicitWidth: kindHeaderText.implicitWidth + Theme.space3
                implicitHeight: 20
                visible: root.sourceData.valid && root.sourceData.kindLabel !== ""
                radius: Theme.radiusBadge
                color: Theme.surface
                border.width: Theme.borderWidth
                border.color: Theme.border

                Text {
                    id: kindHeaderText
                    anchors.centerIn: parent
                    text: root.sourceData.valid ? root.sourceData.kindLabel : ""
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                }
            }

            Text {
                text: root.sourceData.valid && root.sourceData.locked
                      ? qsTr("locked") : ""
                visible: text !== ""
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
            }

            Item { Layout.fillWidth: true }

            FerrousButton {
                // The mockup's eye key: the visibility state is the open/crossed
                // eye, not a second label in a 30 px row. The action, the checked
                // binding and the accessible name are the ones the text button
                // had; the words moved into the tooltip/description.
                iconName: root.sourceData.valid && root.sourceData.visible
                          ? "eye" : "eye-off"
                iconOnly: true
                compact: true
                checkable: true
                checked: root.sourceData.valid ? root.sourceData.visible : false
                Accessible.name: qsTr("Source visibility")
                Accessible.description: root.sourceData.valid && root.sourceData.visible
                                        ? qsTr("Visible — activate to hide")
                                        : qsTr("Hidden — activate to show")
                onClicked: root.toggleVisibility()

                FerrousToolTip {
                    text: root.sourceData.valid && root.sourceData.visible
                          ? qsTr("Visible — click to hide") : qsTr("Hidden — click to show")
                    shown: parent.hovered
                }
            }

            Item {
                implicitWidth: headerFilters.implicitWidth
                implicitHeight: headerFilters.implicitHeight

                FerrousButton {
                    id: headerFilters
                    anchors.fill: parent
                    text: qsTr("Filters…")
                    compact: true
                    enabled: root.sourceData.valid && !root.isGroup
                    onClicked: root.filtersRequested()
                }

                HoverHandler { id: headerFiltersHover }
                FerrousToolTip {
                    text: root.isGroup ? root.groupFiltersReason
                                               : qsTr("Edit this source's video and audio filter chains")
                    shown: headerFiltersHover.hovered
                }
            }
        }

        // Source / Transform tabs. The Source body is generated from the catalog.
        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            visible: root.sourceData.valid || root.createKind !== ""
            spacing: Theme.space2

            FerrousButton {
                Layout.fillWidth: true
                text: qsTr("Source")
                compact: true
                checkable: true
                checked: root.tab === 0
                onClicked: root.tab = 0
            }

            FerrousButton {
                Layout.fillWidth: true
                text: qsTr("Transform")
                compact: true
                checkable: true
                checked: root.tab === 1
                onClicked: root.tab = 1
            }
        }

        SourceEditor {
            id: sourceEditor
            Layout.fillWidth: true
            Layout.fillHeight: true
            // SourceEditor owns the mockup's 12/8 body inset; adding it here
            // doubled the left gap and pushed the content 12 px off the tabs.
            visible: root.tab === 0 && (root.sourceData.valid || root.createKind !== "")
            sourceId: root.selectedSourceId
            onCreated: {
                root.createKind = ""
                root.sourceCreated()
            }
            onCancelled: root.createKind = ""
        }

        ScrollView {
            id: propsScroll
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: root.tab === 1 && root.sourceData.valid
            clip: true
            ScrollBar.vertical.policy: ScrollBar.AsNeeded

            ColumnLayout {
                width: propsScroll.availableWidth
                spacing: Theme.space4

                // The identity/visibility keys live in the shared header above
                // the tabs; the body keeps the kind · resolution fact.
                Text {
                    Layout.fillWidth: true
                    text: root.sourceData.valid
                          ? (root.sourceData.kind + " · " + root.infoText)
                          : ""
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    elide: Text.ElideRight
                }

                SectionHeader { title: qsTr("Transform") }

                // A group with no members is legal; say so.
                Text {
                    Layout.fillWidth: true
                    visible: root.isGroup && root.sourceData.childCount === 0
                    text: qsTr("Empty group. Drag sources onto it, or select sources and use Group selected.")
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingMeta
                    lineHeightMode: Text.FixedHeight
                }

                Text {
                    Layout.fillWidth: true
                    visible: root.isGroup
                    text: qsTr("Position and uniform scale only. Rotation, crop, blend, opacity, filters and audio channels belong to the members.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingMeta
                    lineHeightMode: Text.FixedHeight
                }

                TransformRow {
                    Layout.fillWidth: true
                    label: "X"
                    from: -1920
                    to: 1920
                    step: 1
                    decimals: 0
                    suffix: " px"
                    value: root.tx
                    onValueEdited: function (v) {
                        root.tx = v
                        commitDebounce.restart()
                    }
                    onCommitted: root.commitTransform()
                }

                TransformRow {
                    Layout.fillWidth: true
                    label: "Y"
                    from: -1080
                    to: 1080
                    step: 1
                    decimals: 0
                    suffix: " px"
                    value: root.ty
                    onValueEdited: function (v) {
                        root.ty = v
                        commitDebounce.restart()
                    }
                    onCommitted: root.commitTransform()
                }

                TransformRow {
                    Layout.fillWidth: true
                    label: "Scale"
                    from: 0.05
                    to: 3
                    step: 0.01
                    decimals: 2
                    value: root.tscale
                    onValueEdited: function (v) {
                        root.tscale = v
                        commitDebounce.restart()
                    }
                    onCommitted: root.commitTransform()
                }

                TransformRow {
                    Layout.fillWidth: true
                    label: "Opacity"
                    disabledReason: root.isGroup ? root.groupOpacityReason : ""
                    from: 0
                    to: 1
                    step: 0.01
                    decimals: 2
                    value: root.topacity
                    onValueEdited: function (v) {
                        root.topacity = v
                        commitDebounce.restart()
                    }
                    onCommitted: root.commitTransform()
                }

                // Group audio: the one audio control a group has. Volume and mute apply to every
                // member (they multiply down the chain); balance, tracks, monitor and sync do not
                // exist for a group.
                SectionHeader {
                    title: qsTr("Audio (applies to members)")
                    visible: root.isGroup
                }

                TransformRow {
                    Layout.fillWidth: true
                    visible: root.isGroup
                    label: qsTr("Volume")
                    from: 0
                    to: 2
                    step: 0.01
                    decimals: 2
                    value: root.sourceData.valid ? root.sourceData.audioVolume : 1
                    onCommitted: root.setGroupAudio(value, root.sourceData.audioMuted)
                    onValueEdited: function (v) { groupVolumeDebounce.pending = v; groupVolumeDebounce.restart() }
                }

                FerrousCheck {
                    Layout.fillWidth: true
                    visible: root.isGroup
                    text: qsTr("Mute group")
                    checked: root.sourceData.valid && root.sourceData.audioMuted
                    onToggled: root.setGroupAudio(root.sourceData.audioVolume, checked)
                }

                Item { Layout.fillHeight: true }
            }
        }

        // Footer (C10): a 1 px rule and a 56 px action bar; Apply is the single
        // accent fill in the panel, Reset is secondary.
        Rectangle {
            Layout.fillWidth: true
            visible: root.sourceData.valid && root.tab === 1
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space3
            visible: root.sourceData.valid && root.tab === 1
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: root.refusal !== "" ? root.refusal : engineBridge.lastError
                visible: text !== ""
                wrapMode: Text.WordWrap
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
                maximumLineCount: 3
                Accessible.role: Accessible.AlertMessage
                Accessible.name: text
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
            }

            FerrousButton {
                text: qsTr("Reset")
                implicitHeight: Theme.controlMd
                onClicked: root.setTransform(0, 0, 1, 1)
            }

            FerrousButton {
                text: qsTr("Apply")
                implicitHeight: Theme.controlMd
                accent: true
                onClicked: root.commitTransform()
            }
        }
    }
}
