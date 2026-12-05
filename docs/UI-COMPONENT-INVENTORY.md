# UI component inventory (Qt shell)

Definition of done for the component migration (UI-REFRESH §10). Every stock Qt Quick Controls `ComboBox`, `TextField`, `TextArea`, `CheckBox` and `Slider` that lived outside the shared `Ferrous*` components at base `733aa24` is listed below, with the control it replaced it with. There were no stock `SpinBox`, `Switch`, `RadioButton` or `Button` sites left at base.

**Result: 70 sites at base -> 0 stock controls.** The runtime audit (`VerifyAudit.qml`, verify case 381) walks every dock and dialog and asserts `stock == 0`; per-panel cases 349-380 assert the same for each panel in the migration order and capture all three themes (`mig-NN-<panel>-{graphite,glass,broadcast}.png`).

Patch groups: **1** Hotkeys, Multiview, PadEditor; **2** Preview, Vertical, Vst3; **3** Controls, Filters; **4** every other panel that still carried a stock control (listed under "Remaining").

| Group | Panel / file | Line (base) | Was | Id / role | Hint (binding it carries) | Now |
|---|---|---|---|---|---|---|
| 1 Hotkeys | HotkeyListField.qml | 436 | TextField | padField | text: card.modelData.pad !== undefined ? card.modelData.pad  | FerrousField |
| 1 Hotkeys | HotkeyListField.qml | 454 | ComboBox | (anonymous) | model: root.padChoices() | FerrousCombo |
| 1 Hotkeys | HotkeyListField.qml | 657 | ComboBox | actionCombo | model: { | FerrousCombo |
| 1 Hotkeys | HotkeyListField.qml | 697 | TextField | paramField | text: addPopup.params[modelData.name] !== undefined | FerrousField |
| 1 Hotkeys | HotkeyListField.qml | 717 | ComboBox | (anonymous) | model: root.choicesFor(modelData.kind) | FerrousCombo |
| 1 Multiview | MultiviewPanel.qml | 519 | ComboBox | labelPositionBox | model: ["top-left", "top-right", "bottom-left", "bottom-righ | FerrousCombo |
| 1 Multiview | MultiviewPanel.qml | 617 | ComboBox | tileSceneBox | model: root.sceneNames() | FerrousCombo |
| 1 Multiview | MultiviewPanel.qml | 639 | ComboBox | tileFitBox | model: ["contain", "cover", "stretch"] | FerrousCombo |
| 1 Multiview | MultiviewPanel.qml | 672 | TextField | tileLabelField | text: modelData.labelOverride | FerrousField |
| 1 Multiview | MultiviewPanel.qml | 769 | TextField | projectorIdField | text: modelData.id | FerrousField |
| 1 Multiview | MultiviewPanel.qml | 793 | ComboBox | targetBox | model: ["scene", "program", "multiview"] | FerrousCombo |
| 1 Multiview | MultiviewPanel.qml | 816 | ComboBox | (anonymous) | model: root.sceneNames() | FerrousCombo |
| 1 Multiview | MultiviewPanel.qml | 845 | TextField | displayField | text: modelData.display | FerrousField |
| 1 PadEditor | PadEditor.qml | 200 | TextField | labelField | placeholderText: "Pad label" | FerrousField |
| 1 PadEditor | PadEditor.qml | 235 | TextField | soundField | placeholderText: "e.g. applause.ogg" | FerrousField |
| 1 PadEditor | PadEditor.qml | 274 | TextField | hotkeyField | placeholderText: "Ctrl+Shift+1" | FerrousField |
| 1 PadEditor | PadEditor.qml | 305 | ComboBox | slotBox | model: ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", " | FerrousCombo |
| 1 PadEditor | PadEditor.qml | 399 | ComboBox | retriggerBox | model: ["Restarts it", "Plays another copy", "Stops it"] | FerrousCombo |
| 1 PadEditor | PadEditor.qml | 452 | Slider | volumeSlider | value: 1 | FerrousSlider |
| 1 PadEditor | PadEditor.qml | 534 | TextField | colorField | text: root.padColor | FerrousField |
| 2 Preview | PreviewPanel.qml | 229 | ComboBox | overlayCombo | model: [ | FerrousCombo |
| 2 Vertical | VerticalPanel.qml | 409 | ComboBox | presetBox | model: verticalBridge.canvasPresets | FerrousCombo |
| 2 Vertical | VerticalPanel.qml | 429 | ComboBox | modeBox | model: ["fit", "fill", "stretch", "centre"] | FerrousCombo |
| 2 Vst3 | Vst3Panel.qml | 113 | ComboBox | picker | model: vst3Bridge.plugins | FerrousCombo |
| 2 Vst3 | Vst3Panel.qml | 251 | ComboBox | (anonymous) | model: vst3Bridge.programs | FerrousCombo |
| 2 Vst3 | Vst3Panel.qml | 407 | Slider | (anonymous) | value: paramRow.value | FerrousSlider |
| 3 Controls | ControlsPanel.qml | 271 | ComboBox | sessionCombo | model: ["Saved stream settings", "Custom server + key"] | FerrousCombo |
| 3 Controls | ControlsPanel.qml | 299 | TextField | serverField | placeholderText: "rtmp://ingest.example/live" | FerrousField |
| 3 Controls | ControlsPanel.qml | 317 | TextField | keyField | placeholderText: "Stream key (masked)" | FerrousField |
| 3 Filters | FilterParamRow.qml | 199 | TextField | textField | placeholderText: root.param.nonEmpty === true ? "required" : | FerrousField |
| 3 Filters | FilterParamRow.qml | 247 | CheckBox | boolCheck | text: checked ? "On" : "Off" | FerrousCheck |
| 3 Filters | FilterParamRow.qml | 262 | ComboBox | enumCombo | model: root.param.options | FerrousCombo |
| 3 Filters | FilterParamRow.qml | 308 | TextField | redField |  | FerrousField |
| 3 Filters | FilterParamRow.qml | 345 | TextField | greenField |  | FerrousField |
| 3 Filters | FilterParamRow.qml | 382 | TextField | blueField |  | FerrousField |
| 3 Filters | FiltersPanel.qml | 561 | ComboBox | presetCombo | model: filtersBridge.presets | FerrousCombo |
| 3 Filters | FiltersPanel.qml | 607 | TextField | presetNameField | placeholderText: "Preset name" | FerrousField |
| 4 Remaining | AddSourceMenu.qml | 188 | TextField | searchField | placeholderText: "Search source kinds…" | FerrousField |
| 4 Remaining | BrowserPanel.qml | 59 | TextField | urlField | text: "" | FerrousField |
| 4 Remaining | ChannelStrip.qml | 123 | Slider | fader | value: root.volumeDb | FerrousSlider |
| 4 Remaining | DiagnosticsDialog.qml | 403 | TextArea | notesArea | text: diagnosticsBridge.notes | FerrousArea |
| 4 Remaining | Main.qml | 707 | TextArea | (anonymous) | text: { | FerrousArea |
| 4 Remaining | MixerPanel.qml | 263 | Slider | masterFader | value: mixerBridge.masterVolumeDb | FerrousSlider |
| 4 Remaining | ObsPropertyForm.qml | 432 | CheckBox | (anonymous) | checked: row.fieldValue === true | FerrousCheck |
| 4 Remaining | ObsPropertyForm.qml | 479 | TextField | (anonymous) | text: row.fieldValue === undefined \|\| row.fieldValue === nul | FerrousField |
| 4 Remaining | ObsPropertyForm.qml | 511 | TextField | (anonymous) | text: row.fieldValue === undefined \|\| row.fieldValue === nul | FerrousField |
| 4 Remaining | ObsPropertyForm.qml | 537 | TextArea | (anonymous) | text: row.fieldValue === undefined \|\| row.fieldValue === nul | FerrousArea |
| 4 Remaining | ObsPropertyForm.qml | 583 | TextField | (anonymous) | text: row.fieldValue === undefined \|\| row.fieldValue === nul | FerrousField |
| 4 Remaining | ObsPropertyForm.qml | 622 | ComboBox | listBox | model: row.node.items !== undefined ? row.node.items : [] | FerrousCombo |
| 4 Remaining | ParamRow.qml | 52 | Slider | slider | value: root.value | FerrousSlider |
| 4 Remaining | SettingsDragSpin.qml | 155 | TextField | field |  | FerrousField |
| 4 Remaining | SettingsField.qml | 643 | TextArea | objectArea |  | FerrousArea |
| 4 Remaining | SetupDialog.qml | 108 | Slider | slider |  | FerrousSlider |
| 4 Remaining | SourceEditor.qml | 370 | TextField | (anonymous) | text: root.createName | FerrousField |
| 4 Remaining | SourceEditor.qml | 488 | TextArea | (anonymous) | text: root.draftText | FerrousArea |
| 4 Remaining | SourceField.qml | 165 | CheckBox | (anonymous) | checked: root.boolValue | FerrousCheck |
| 4 Remaining | SourceField.qml | 215 | TextField | numberField | text: root.fieldType === "int" ? String(Math.round(root.numb | FerrousField |
| 4 Remaining | SourceField.qml | 277 | TextField | (anonymous) | text: root.textValue | FerrousField |
| 4 Remaining | SourceField.qml | 300 | TextArea | (anonymous) | text: root.textValue | FerrousArea |
| 4 Remaining | SourceField.qml | 352 | ComboBox | choiceBox | model: root.entries | FerrousCombo |
| 4 Remaining | SourceField.qml | 476 | CheckBox | (anonymous) | text: "Auto" | FerrousCheck |
| 4 Remaining | SourceField.qml | 506 | TextField | (anonymous) | text: String(root.sizeWidth) | FerrousField |
| 4 Remaining | SourceField.qml | 529 | TextField | (anonymous) | text: String(root.sizeHeight) | FerrousField |
| 4 Remaining | SourceField.qml | 574 | TextField | (anonymous) | text: String(Math.round(root.outlineWidth)) | FerrousField |
| 4 Remaining | SourceField.qml | 599 | TextArea | (anonymous) | text: root.jsonValue | FerrousArea |
| 4 Remaining | SourcePicker.qml | 288 | TextField | searchField | placeholderText: "Search…" | FerrousField |
| 4 Remaining | StatsPanel.qml | 485 | CheckBox | check | text: check.label | FerrousCheck |
| 4 Remaining | TikTokChatDock.qml | 46 | TextField | control |  | FerrousField |
| 4 Remaining | TikTokDock.qml | 27 | TextField | control |  | FerrousField |
| 4 Remaining | TransformRow.qml | 99 | Slider | slider | value: root.value | FerrousSlider |

## Notes

- Bindings, signals, models, ranges, defaults and persistence are unchanged in every row; only the type and its forked styling changed. Per-site overrides that remain are state-carrying properties (`displayText`, `placeholder`, `invalid`, `dimmed`) or intentional layout (`compact`, `fill`, `bare`).
- Filters preset bar: the shared field/combo pair, same save/delete/import/export semantics, disabled and placeholder when `presetCount === 0`. The bar has no rename action at base; none was added (that would be a behaviour change).
- Numbers: only the Vst3 parameter list had misaligned numbers; units and value are now two fixed right-aligned columns.
- Not migrated by this work: pixelSize 8 (not in the ramp) in AddSourceMenu, ObsPropertyForm, SourceEditor, SourceField; non-grid margins (3/5/6/7/10/14/20/66) in the panels listed in the report.
