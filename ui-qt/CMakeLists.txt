cmake_minimum_required(VERSION 3.24)

project(ferrous_qt VERSION 0.2.0 LANGUAGES CXX)

# The shell reports the workspace's version, not a stale literal: package-qt.ps1 names the zip and
# installer from the same Cargo.toml line, and the About dialog reads Qt.application.version. They
# disagreed (0.2.0 here, 1.1.6 packaged) until this was wired.
file(STRINGS "${CMAKE_CURRENT_SOURCE_DIR}/../Cargo.toml" FERROUS_CARGO_VERSION REGEX "^version = \"")
if(FERROUS_CARGO_VERSION)
    string(REGEX REPLACE "^version = \"([^\"]+)\".*" "\\1" FERROUS_APP_VERSION "${FERROUS_CARGO_VERSION}")
else()
    set(FERROUS_APP_VERSION "${PROJECT_VERSION}")
endif()
message(STATUS "Ferrous shell version: ${FERROUS_APP_VERSION}")

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

find_package(Qt6 6.5 REQUIRED COMPONENTS Quick QuickControls2 Gui Widgets Network)
find_package(KDDockWidgets-qt6 2.5 REQUIRED)

qt_standard_project_setup()
qt_policy(SET QTP0001 NEW)

# KDDockWidgets' shared QtQuick build installs the library but not the
# com/kdab/dockwidgets QML module. Point the build at the KDDW build tree (or an
# installed/copied module directory) and stage a copy next to the executable so
# the deployed app is self-contained.
set(KDDW_QML_IMPORT_DIR "D:/build/kddw" CACHE PATH
    "Directory containing the com/kdab/dockwidgets QML module")

# Qt's own QML modules (QtQuick.Dialogs, used by the Settings window) live in
# <Qt prefix>/qml. A build-tree run reports QmlImportsPath as the build folder,
# which only holds a partial copy, so remember the installation path and add it
# as an import path when it exists. Deployed packages get the modules from
# windeployqt and do not need this.
get_filename_component(QT_QML_PREFIX "${Qt6_DIR}/../../.." ABSOLUTE)
set(QT_QML_IMPORT_DIR "${QT_QML_PREFIX}/qml" CACHE PATH
    "Directory containing Qt's qml modules")

# Microsoft.Web.WebView2 native SDK (headers + loader). The spike already
# downloaded and extracted the matching package; the Evergreen runtime is
# installed on the machine. Only the loader DLL is shipped next to the exe.
set(WEBVIEW2_SDK_DIR
    "${CMAKE_CURRENT_SOURCE_DIR}/../qt-webview-spike/sdk/build/native"
    CACHE PATH "Extracted Microsoft.Web.WebView2 build/native directory")
if(NOT EXISTS "${WEBVIEW2_SDK_DIR}/include/WebView2.h")
    message(FATAL_ERROR
        "WebView2 SDK not found at ${WEBVIEW2_SDK_DIR}. "
        "Run qt-webview-spike/download-sdk.ps1 or set WEBVIEW2_SDK_DIR.")
endif()

add_library(WebView2Loader SHARED IMPORTED)
set_target_properties(WebView2Loader PROPERTIES
    IMPORTED_LOCATION "${WEBVIEW2_SDK_DIR}/x64/WebView2Loader.dll"
    IMPORTED_IMPLIB "${WEBVIEW2_SDK_DIR}/x64/WebView2Loader.dll.lib"
    INTERFACE_INCLUDE_DIRECTORIES "${WEBVIEW2_SDK_DIR}/include"
)

qt_add_executable(ferrous_qt
    main.cpp
    a11yprobe.h
    a11yprobe.cpp
    textscalebridge.h
    enginebridge.h
    enginebridge.cpp
    profilestore.h
    profilestore.cpp
    hotkeysbridge.h
    hotkeysbridge.cpp
    docklayoutcontroller.h
    docklayoutcontroller.cpp
    previewcontroller.h
    previewcontroller.cpp
    d3drenderer.h
    d3drenderer.cpp
    sharedpreviewcontroller.h
    sharedpreviewcontroller.cpp
    enginepreviewsource.h
    enginepreviewsource.cpp
    videoproducer.h
    videoproducer.cpp
    webviewhost.h
    webviewhost.cpp
    soundboardstore.h
    soundboardstore.cpp
    controlsbridge.h
    controlsbridge.cpp
    autotunebridge.h
    autotunebridge.cpp
    configbridge.h
    configbridge.cpp
    obsimportbridge.h
    obsimportbridge.cpp
    preflightbridge.h
    preflightbridge.cpp
    diagnosticsbridge.h
    diagnosticsbridge.cpp
    migratebridge.h
    migratebridge.cpp
    filtersbridge.h
    filtersbridge.cpp
    mixerbridge.h
    mixerbridge.cpp
    multiviewbridge.h
    multiviewbridge.cpp
    verticalbridge.h
    verticalbridge.cpp
    remotebridge.h
    remotebridge.cpp
    statsbridge.h
    statsbridge.cpp
    tiktokchatmodel.h
    tiktokchatmodel.cpp
    tiktokbridge.h
    tiktokbridge.cpp
    vst3models.h
    vst3models.cpp
    vst3editorhost.h
    vst3editorhost.cpp
    vst3bridge.h
    vst3bridge.cpp
    updatebridge.h
    updatebridge.cpp
    # System tray (QSystemTrayIcon + QAction menu) and the clipboard-image
    # helper behind "Paste image as source".
    traycontroller.h
    traycontroller.cpp
    clipboardbridge.h
    clipboardbridge.cpp
    # Source projector: SourceProjectorController (QML_SINGLETON) + SourceProjectorItem.
    sourceprojectorwindow.h
    sourceprojectorwindow.cpp
)

set_source_files_properties(Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
set_source_files_properties(DockActions.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
set_source_files_properties(ErrorText.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
# Command bus for ViewMenu rows whose owner is Main.qml (report dialog / paste
# image), since Toolbar.qml is outside this lane's ownership.
set_source_files_properties(ShellActions.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)

# Windows exe icon. Without a .rc resource the executable carries the generic
# Windows icon, which is what the taskbar, Alt-Tab, the installer and the
# Start-menu shortcut show. The .ico is copied next to the generated .rc so the
# resource compiler resolves the bare filename wherever the build tree lives;
# app/windows/ferrous.ico stays the single source (the egui shell embeds it too).
if(WIN32)
    configure_file("${CMAKE_CURRENT_SOURCE_DIR}/../app/windows/ferrous.ico"
                   "${CMAKE_CURRENT_BINARY_DIR}/ferrous.ico" COPYONLY)
    configure_file("${CMAKE_CURRENT_SOURCE_DIR}/ferrous_qt.rc.in"
                   "${CMAKE_CURRENT_BINARY_DIR}/ferrous_qt.rc" @ONLY)
    target_sources(ferrous_qt PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/ferrous_qt.rc")
endif()

set(FERROUS_QML_FILES
    Main.qml
    Theme.qml
    ShellActions.qml
    GlassBackdrop.qml
    Toolbar.qml
    ScenesPanel.qml
    SceneRow.qml
    SourcesPanel.qml
    SourceRow.qml
    SourceProjectorWindow.qml
    AddSourceMenu.qml
    SourceEditor.qml
    SourceField.qml
    SourcePicker.qml
    ObsPropertyForm.qml
    PropertiesPanel.qml
    SourcePropertiesDialog.qml
    TransformRow.qml
    RenameDialog.qml
    PreviewPanel.qml
    CanvasEditor.qml
    BrowserPanel.qml
    SoundboardPad.qml
    SoundboardPanel.qml
    SoundboardPreview.qml
    PadEditor.qml
    TikTokDock.qml
    TikTokChatDock.qml
    Vst3Panel.qml
    FiltersPanel.qml
    FiltersDialog.qml
    FilterParamRow.qml
    ControlsPanel.qml
    MixerPanel.qml
    MultiviewPanel.qml
    ProjectorWindow.qml
    VerticalPanel.qml
    SetupDialog.qml
    SettingsDialog.qml
    ObsImportDialog.qml
    PreflightDialog.qml
    DiagnosticsDialog.qml
    ReportProblemDialog.qml
    AboutDialog.qml
    FirstRunDialog.qml
    SettingsField.qml
    SettingsListField.qml
    HotkeyListField.qml
    SettingsDragSpin.qml
    StatsPanel.qml
    LinkPanel.qml
    PerformancePanel.qml
    ChannelStrip.qml
    StatusBar.qml
    StreamHealth.qml
    FerrousButton.qml
    FerrousDockWidgetView.qml
    FerrousSeparator.qml
    FerrousGroup.qml
    FerrousSegmented.qml
    FerrousEmptyState.qml
    FerrousBanner.qml
    FerrousChip.qml
    Icon.qml
    DockActions.qml
    DockHeaderKey.qml
    ErrorText.qml
    SessionSetupStrip.qml
    ViewMenu.qml
    FerrousField.qml
    FerrousCheck.qml
    FerrousCombo.qml
    FerrousArea.qml
    FerrousSlider.qml
    VerifyAudit.qml
    FerrousDialog.qml
    TransitionEditor.qml
    SceneTransitionDialog.qml
    TabBtn.qml
    FerrousMenu.qml
    FerrousMenuItem.qml
    FerrousMenuRule.qml
    AppearancePopover.qml
    CommandPalette.qml
    ToastHost.qml
    FerrousTitleBar.qml
    FerrousTabBar.qml
    FerrousToolTip.qml
    VerifyHarness.qml
    ParamRow.qml
)

# ---------------------------------------------------------------- icon sheet
# The svgs are stroked with currentColor, which Qt 6.8 paints black, so the tint
# is a generated file per colour (icons/generate-tinted.ps1). Generate the union
# of the three palettes' icon colours at configure time, then ship the base svgs
# and the variants as module resources; Icon.qml resolves them relative to
# itself. Keep this list beside the QML it colours: a palette edit means a new
# colour here (a missing variant warns once and falls back to the black base).
set(FERROUS_ICON_COLORS
    "#f4f7ff;#9aa6bd;#7b8798;#5f8bff;#22d3ee"
    "#f1ecff;#b4a7d1;#96849f;#c084fc;#5eead4"
    "#ffffff;#9c9ca6;#8a8a95;#ff3b30;#ff8a3d"
    "#e5484d;#46c97a;#f2c04a"
    "#37e0a0;#ffc04d;#ff4d6d;#5f6a7a;#5d6779;#9db4ff;#cfe0ff;#3f4859;#ff9dac;#eaf1ff;#d4d4d4;#000000"
    # High contrast: accent = lerp(palette accent, white, 0.25) at runtime.
    # onAccentInk (the check/tick ink on accent fills) per palette.
    "#87a8ff;#d0a3fd;#ff6c64;#07101f;#170a2b;#1a0000"
)
string(REPLACE ";" "," FERROUS_ICON_COLOR_LIST "${FERROUS_ICON_COLORS}")
find_program(FERROUS_PWSH NAMES pwsh powershell)
if(FERROUS_PWSH)
    execute_process(
        COMMAND "${FERROUS_PWSH}" -NoProfile -ExecutionPolicy Bypass
                -File "${CMAKE_CURRENT_SOURCE_DIR}/icons/generate-tinted.ps1"
                -Color "${FERROUS_ICON_COLOR_LIST}"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
        RESULT_VARIABLE _icon_tint_result
        OUTPUT_QUIET)
    if(NOT _icon_tint_result EQUAL 0)
        message(FATAL_ERROR "icon tint generation failed (${_icon_tint_result})")
    endif()
else()
    message(WARNING "pwsh not found: Icon.qml falls back to the black base svgs")
endif()
file(GLOB_RECURSE FERROUS_ICON_RESOURCES RELATIVE "${CMAKE_CURRENT_SOURCE_DIR}"
     "${CMAKE_CURRENT_SOURCE_DIR}/icons/*.svg")

# The app/tray icon. The same .ico already drives the executable's .rc; a Qt
# resource makes it loadable at runtime for QSystemTrayIcon and the window icon
# without copying a second artwork file next to the exe.
qt_add_resources(ferrous_qt "ferrous_app_icon"
    PREFIX "/"
    BASE "${CMAKE_CURRENT_SOURCE_DIR}/../app/windows"
    FILES "${CMAKE_CURRENT_SOURCE_DIR}/../app/windows/ferrous.ico"
)

qt_add_qml_module(ferrous_qt
    URI FerrousShell
    VERSION 1.0
    IMPORT_PATH "${KDDW_QML_IMPORT_DIR}"
    SOURCES
        textureitem.h
        textureitem.cpp
        # VerticalPreviewController + its QQuickItem. They live in the qml module
        # (not add_executable) because VerticalTextureItem is a QML_ELEMENT that
        # VerticalPanel.qml instantiates.
        verticalpreviewcontroller.h
        verticalpreviewcontroller.cpp
        # StudioBridge + StudioTextureItem (studio mode's "preview" shared ring).
        # Same reason: StudioTextureItem is a QML_ELEMENT PreviewPanel.qml instantiates.
        studiobridge.h
        studiobridge.cpp
        # ProjectorOutputController + ProjectorTextureItem: the projector output windows.
        # QML_ELEMENT because Main.qml instantiates the controller and ProjectorWindow.qml
        # instantiates the texture item.
        projectorwindow.h
        projectorwindow.cpp
        # MultiviewTextureItem: the T0 live grid (docs/wip/perf/MULTIVIEW-DESIGN.md §4.1). Not a
        # QML_ELEMENT: MultiviewPanel.qml gets one instance from
        # EngineBridge::createMultiviewGridItem() (no new QML module type for one dock).
        multiviewtextureitem.h
        multiviewtextureitem.cpp
        # FilterPreviewItem: the filters A/B pane's picture from the "preview" shared ring
        # (docs/wip/ui-parity/FILTERS-AB.md §5 step 6). Same rule as the grid: not a QML_ELEMENT,
        # FiltersPanel.qml gets one instance from EngineBridge::createFilterPreviewItem().
        filterpreviewitem.h
        filterpreviewitem.cpp
    QML_FILES
        ${FERROUS_QML_FILES}
    RESOURCES
        ${FERROUS_ICON_RESOURCES}
)

# MSVC's optimizer reports a false C4702 ("unreachable code") inside Qt's
# deprecated QMetaType::construct / QJSValue inline paths when the qmlcachegen
# output for a module is inlined. It appears and disappears with unrelated QML
# edits (the Controls/Mixer panels hit it; the older panels did not), so
# suppress the warning on the generated cache only. Hand-written sources stay
# under /W4 /WX.
if(MSVC)
    foreach(_qml_file IN LISTS FERROUS_QML_FILES)
        get_filename_component(_qml_stem "${_qml_file}" NAME_WE)
        set_source_files_properties(
            "${CMAKE_CURRENT_BINARY_DIR}/.rcc/qmlcache/ferrous_qt_${_qml_stem}_qml.cpp"
            PROPERTIES COMPILE_OPTIONS "/wd4702")
    endforeach()
endif()

target_include_directories(ferrous_qt PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-tiktok-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-vst3-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-autotune-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-config-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-obsimport-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-preflight-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-diagnostics-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-migrate-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-filters-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-hotkeys-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-multiview-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-vertical-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-remote-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-remote-dispatch-ffi/include"
)

target_link_libraries(ferrous_qt PRIVATE
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::GuiPrivate
    Qt6::Network
    # QSystemTrayIcon / QMenu / QAction for the tray; the shell's own UI is
    # still entirely Qt Quick.
    Qt6::Widgets
    KDAB::kddockwidgets
    WebView2Loader
    d3d11
    dxgi
    d3dcompiler
    dwmapi
    user32
    gdi32
    ole32
    oleaut32
    shlwapi
)

target_compile_definitions(ferrous_qt PRIVATE
    UNICODE
    _UNICODE
    NOMINMAX
    WIN32_LEAN_AND_MEAN
    KDDW_QML_IMPORT_DIR="${KDDW_QML_IMPORT_DIR}"
    QT_QML_IMPORT_DIR="${QT_QML_IMPORT_DIR}"
    FERROUS_APP_VERSION=\"${FERROUS_APP_VERSION}\"
)

# ---------------------------------------------------------------- a11y lint
# Qt 6.8.3 silently drops a fractional `font.pixelSize` (qml.exe). The shell
# had exactly one computed site (PreviewPanel placeholder, now Math.round).
# This is a *report*, not a gate: it prints the count of literal fractions so a
# regression is visible in the build/verify output without failing the build.
file(GLOB A11Y_QML_SOURCES "${CMAKE_CURRENT_SOURCE_DIR}/*.qml")
set(A11Y_FRACTIONAL_PIXELS 0)
foreach(a11y_qml IN LISTS A11Y_QML_SOURCES)
    file(READ "${a11y_qml}" a11y_qml_text)
    string(REGEX MATCHALL "font\\.pixelSize[ \t]*:[ \t]*[0-9]+\\.[0-9]+"
           a11y_hits "${a11y_qml_text}")
    list(LENGTH a11y_hits a11y_hit_count)
    if(a11y_hit_count GREATER 0)
        get_filename_component(a11y_qml_name "${a11y_qml}" NAME)
        message(WARNING "a11y lint: ${a11y_qml_name} has ${a11y_hit_count} "
                        "literal fractional font.pixelSize (expected 0)")
        math(EXPR A11Y_FRACTIONAL_PIXELS
             "${A11Y_FRACTIONAL_PIXELS} + ${a11y_hit_count}")
    endif()
endforeach()
message(STATUS "a11y lint: fractional font.pixelSize literals in ui-qt/*.qml: "
               "${A11Y_FRACTIONAL_PIXELS} (expected 0)")

# Stage the native/runtime payload beside the exe: the WebView2 loader, the
# bundled browser home page, KDDW's runtime and its QML module. The install
# rules for a shared QtQuick build omit com/kdab/dockwidgets, so a deployed
# shell that only calls windeployqt would fail to load the import.
if(WIN32)
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${WEBVIEW2_SDK_DIR}/x64/WebView2Loader.dll"
            "$<TARGET_FILE_DIR:ferrous_qt>"
        COMMENT "Copying WebView2Loader.dll next to ferrous_qt.exe"
        VERBATIM
    )
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_directory
            "${CMAKE_CURRENT_SOURCE_DIR}/web"
            "$<TARGET_FILE_DIR:ferrous_qt>/web"
        COMMENT "Copying the bundled browser home page"
        VERBATIM
    )
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "$<TARGET_FILE:KDAB::kddockwidgets>"
            "$<TARGET_FILE_DIR:ferrous_qt>"
        COMMENT "Copying KDDockWidgets runtime next to ferrous_qt.exe"
        VERBATIM
    )
    if(EXISTS "${KDDW_QML_IMPORT_DIR}/com/kdab/dockwidgets")
        add_custom_command(TARGET ferrous_qt POST_BUILD
            COMMAND ${CMAKE_COMMAND} -E copy_directory
                "${KDDW_QML_IMPORT_DIR}/com/kdab/dockwidgets"
                "$<TARGET_FILE_DIR:ferrous_qt>/com/kdab/dockwidgets"
            COMMENT "Staging the KDDockWidgets QML module"
            VERBATIM
        )
    else()
        message(WARNING
            "KDDW_QML_IMPORT_DIR does not contain com/kdab/dockwidgets: "
            "${KDDW_QML_IMPORT_DIR}. Set it to the KDDW build tree or an "
            "installed module directory.")
    endif()
    # Repeat the a11y lint in the build output, so `cmake --build` shows it
    # even when the configure step did not rerun. Never fails the build.
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E echo
            "a11y lint: fractional font.pixelSize literals:${A11Y_FRACTIONAL_PIXELS}"
            "(expected 0)"
        VERBATIM
    )
endif()

# Make the runtime staging self-contained when the FFI has already been built.
set(FERROUS_FFI_DLL "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_ffi.dll")
if(EXISTS "${FERROUS_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_FFI_DLL}" "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_ffi.dll"
        COMMENT "Copying ferrous_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
endif()

# Same for the TikTok service DLL: the bridge loads it with QLibrary, so a
# missing file is a disabled dock rather than a link error.
set(FERROUS_TIKTOK_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_tiktok_ffi.dll")
if(EXISTS "${FERROUS_TIKTOK_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_TIKTOK_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_tiktok_ffi.dll"
        COMMENT "Copying ferrous_tiktok_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_tiktok_ffi.dll not built: the TikTok docks will report "
        "'TikTok bridge unavailable'. Run cargo build --release -p ferrous-tiktok-ffi.")
endif()

# VST3 plugin host ABI. The dock resolves it with QLibrary; a missing DLL only
# disables the VST3 panel.
set(FERROUS_VST3_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_vst3_ffi.dll")
if(EXISTS "${FERROUS_VST3_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_VST3_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_vst3_ffi.dll"
        COMMENT "Copying ferrous_vst3_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_vst3_ffi.dll not built: the VST3 dock will report "
        "'VST3 bridge unavailable'. Run cargo build --release -p ferrous-vst3-ffi.")
endif()
# Auto-tune sweep ABI (Setup & Benchmark). The dialog loads it with QLibrary;
# a missing DLL only disables Auto-tune.
set(FERROUS_AUTOTUNE_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_autotune_ffi.dll")
if(EXISTS "${FERROUS_AUTOTUNE_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_AUTOTUNE_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_autotune_ffi.dll"
        COMMENT "Copying ferrous_autotune_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_autotune_ffi.dll not built: Setup & Benchmark will report "
        "'Auto-tune bridge unavailable'. Run cargo build --release -p ferrous-autotune-ffi.")
endif()

# Configuration service (Settings window + presets). Loaded with QLibrary; a
# missing DLL only disables Settings.
set(FERROUS_CONFIG_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_config_ffi.dll")
if(EXISTS "${FERROUS_CONFIG_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_CONFIG_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_config_ffi.dll"
        COMMENT "Copying ferrous_config_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_config_ffi.dll not built: the Settings window will report "
        "'config service unavailable'. Run cargo build --release -p ferrous-config-ffi.")
endif()

# OBS import service (Import from OBS wizard). Loaded with QLibrary at startup;
# a missing DLL only disables the wizard.
set(FERROUS_OBSIMPORT_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_obsimport_ffi.dll")
if(EXISTS "${FERROUS_OBSIMPORT_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_OBSIMPORT_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_obsimport_ffi.dll"
        COMMENT "Copying ferrous_obsimport_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_obsimport_ffi.dll not built: Import from OBS will report "
        "'OBS import bridge unavailable'. Run cargo build --release -p ferrous-obsimport-ffi.")
endif()

# Pre-flight checks. Loaded at startup so the packaged-process check sees it.
set(FERROUS_PREFLIGHT_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_preflight_ffi.dll")
if(EXISTS "${FERROUS_PREFLIGHT_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_PREFLIGHT_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_preflight_ffi.dll"
        COMMENT "Copying ferrous_preflight_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_preflight_ffi.dll not built: Pre-flight will report "
        "'Pre-flight bridge unavailable'. Run cargo build --release -p ferrous-preflight-ffi.")
endif()

# Diagnostics support bundle. Loaded at startup so the packaged-process check
# sees it; the dialog only calls preview/write on demand.
set(FERROUS_DIAGNOSTICS_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_diagnostics_ffi.dll")
if(EXISTS "${FERROUS_DIAGNOSTICS_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_DIAGNOSTICS_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_diagnostics_ffi.dll"
        COMMENT "Copying ferrous_diagnostics_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_diagnostics_ffi.dll not built: Save diagnostics will report "
        "'Diagnostics bridge unavailable'. Run cargo build --release -p ferrous-diagnostics-ffi.")
endif()

# First-run migration (discovery + consent plan + conversions). Loaded with
# QLibrary at startup so the packaged-process check sees it; the first-run
# dialog is the only caller and a missing DLL just disables migration.
set(FERROUS_MIGRATE_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_migrate_ffi.dll")
if(EXISTS "${FERROUS_MIGRATE_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_MIGRATE_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_migrate_ffi.dll"
        COMMENT "Copying ferrous_migrate_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_migrate_ffi.dll not built: the first-run migration wizard will "
        "report 'migration bridge unavailable'. Run cargo build --release "
        "-p ferrous-migrate-ffi.")
endif()

# Filters schema/chain/preset service (ferrous_filters_ffi.dll). Loaded with
# QLibrary at startup so the packaged-process check sees it; a missing DLL only
# disables the Filters panel.
set(FERROUS_FILTERS_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_filters_ffi.dll")
if(EXISTS "${FERROUS_FILTERS_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_FILTERS_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_filters_ffi.dll"
        COMMENT "Copying ferrous_filters_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_filters_ffi.dll not built: the Filters panel will report "
        "'Filters bridge unavailable'. Run cargo build --release -p ferrous-filters-ffi.")
endif()

# Global hotkey model (chord parsing, validation, conflicts). The bridge is
# linked against the committed header and loads the DLL with QLibrary, so a
# missing copy leaves global hotkeys disabled and the rest of the shell intact.
set(FERROUS_HOTKEYS_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_hotkeys_ffi.dll")
if(EXISTS "${FERROUS_HOTKEYS_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_HOTKEYS_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_hotkeys_ffi.dll"
        COMMENT "Copying ferrous_hotkeys_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_hotkeys_ffi.dll not built: global hotkeys will be disabled. "
        "Run cargo build --release -p ferrous-hotkeys-ffi.")
endif()

# Multiview/projector configuration + geometry (ferrous_multiview_ffi.dll).
# Loaded with QLibrary at startup so the packaged-process check sees it; a
# missing DLL only disables the Multiview panel.
set(FERROUS_MULTIVIEW_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_multiview_ffi.dll")
if(EXISTS "${FERROUS_MULTIVIEW_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_MULTIVIEW_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_multiview_ffi.dll"
        COMMENT "Copying ferrous_multiview_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_multiview_ffi.dll not built: the Multiview panel will report "
        "'Multiview bridge unavailable'. Run cargo build --release -p ferrous-multiview-ffi.")
endif()

# Vertical canvas editor (ferrous_vertical_ffi.dll): presets, plan, validation.
# Loaded with QLibrary at startup so the packaged-process check sees it; a
# missing DLL only disables the Vertical panel.
set(FERROUS_VERTICAL_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_vertical_ffi.dll")
if(EXISTS "${FERROUS_VERTICAL_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_VERTICAL_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_vertical_ffi.dll"
        COMMENT "Copying ferrous_vertical_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_vertical_ffi.dll not built: the Vertical panel will report "
        "'Vertical bridge unavailable'. Run cargo build --release -p ferrous-vertical-ffi.")
endif()

# Remote control (obs-websocket v5): the server and the request dispatcher.
# Both are loaded with QLibrary at startup so the packaged-process check sees
# them; a missing copy only disables remote control and the rest of the shell
# is unchanged.
set(FERROUS_REMOTE_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_remote_ffi.dll")
if(EXISTS "${FERROUS_REMOTE_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_REMOTE_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_remote_ffi.dll"
        COMMENT "Copying ferrous_remote_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_remote_ffi.dll not built: remote control will report "
        "'remote control unavailable'. Run cargo build --release -p ferrous-remote-ffi.")
endif()

set(FERROUS_REMOTE_DISPATCH_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_remote_dispatch_ffi.dll")
if(EXISTS "${FERROUS_REMOTE_DISPATCH_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_REMOTE_DISPATCH_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_remote_dispatch_ffi.dll"
        COMMENT "Copying ferrous_remote_dispatch_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_remote_dispatch_ffi.dll not built: remote control will report "
        "'remote control unavailable'. Run cargo build --release "
        "-p ferrous-remote-dispatch-ffi.")
endif()

# Update-manifest verifier (ferrous_update_ffi.dll). UpdateBridge loads it with
# QLibrary on the first "Check for updates"; the check reports "verifier
# unavailable" if the DLL is missing. Staged in the payload too.
set(FERROUS_UPDATE_FFI_DLL
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/ferrous_update_ffi.dll")
if(EXISTS "${FERROUS_UPDATE_FFI_DLL}")
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_UPDATE_FFI_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/ferrous_update_ffi.dll"
        COMMENT "Copying ferrous_update_ffi.dll next to ferrous_qt.exe"
        VERBATIM
    )
else()
    message(WARNING
        "ferrous_update_ffi.dll not built: Check for updates will report "
        "'update verifier unavailable'. Run cargo build --release -p ferrous-update-ffi.")
endif()

# VST3 test bundle: the workspace's test effect is built by
# `cargo build -p vst3-test-gain` (debug). Stage it as a real bundle under
# <exe>/vst3-plugins so the dock's default search paths find it offline. The
# packaged app ships this folder too (installer/payload.manifest.json lists
# vst3-plugins/FerrousTestGain.vst3 and package-qt.ps1 requires the debug build
# before staging); if the DLL is missing the folder is simply not staged.
set(FERROUS_VST3_TEST_DLL_DEBUG
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/debug/vst3_test_gain.dll")
set(FERROUS_VST3_TEST_DLL_RELEASE
    "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/vst3_test_gain.dll")
if(EXISTS "${FERROUS_VST3_TEST_DLL_DEBUG}" OR EXISTS "${FERROUS_VST3_TEST_DLL_RELEASE}")
    if(EXISTS "${FERROUS_VST3_TEST_DLL_DEBUG}")
        set(FERROUS_VST3_TEST_DLL "${FERROUS_VST3_TEST_DLL_DEBUG}")
    else()
        set(FERROUS_VST3_TEST_DLL "${FERROUS_VST3_TEST_DLL_RELEASE}")
    endif()
    add_custom_command(TARGET ferrous_qt POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E make_directory
            "$<TARGET_FILE_DIR:ferrous_qt>/vst3-plugins/FerrousTestGain.vst3/Contents/x86_64-win"
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${FERROUS_VST3_TEST_DLL}"
            "$<TARGET_FILE_DIR:ferrous_qt>/vst3-plugins/FerrousTestGain.vst3/Contents/x86_64-win/FerrousTestGain.vst3"
        COMMENT "Staging the Ferrous test VST3 bundle"
        VERBATIM
    )
endif()

set_target_properties(ferrous_qt PROPERTIES
    WIN32_EXECUTABLE ON
)

if(MSVC)
    target_compile_options(ferrous_qt PRIVATE
        /W4
        /permissive-
        /utf-8
        /WX
    )
else()
    target_compile_options(ferrous_qt PRIVATE
        -Wall
        -Wextra
        -Werror
    )
endif()
