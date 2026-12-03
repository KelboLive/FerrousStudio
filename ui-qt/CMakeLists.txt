cmake_minimum_required(VERSION 3.24)

project(ferrous_qt VERSION 0.2.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

find_package(Qt6 6.5 REQUIRED COMPONENTS Quick QuickControls2 Gui Widgets)
find_package(KDDockWidgets-qt6 2.5 REQUIRED)

qt_standard_project_setup()
qt_policy(SET QTP0001 NEW)

# KDDockWidgets' shared QtQuick build installs the library but not the
# com/kdab/dockwidgets QML module. Point the build at the KDDW build tree (or an
# installed/copied module directory) and stage a copy next to the executable so
# the deployed app is self-contained.
set(KDDW_QML_IMPORT_DIR "D:/build/kddw" CACHE PATH
    "Directory containing the com/kdab/dockwidgets QML module")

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
    enginebridge.h
    enginebridge.cpp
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
    tiktokchatmodel.h
    tiktokchatmodel.cpp
    tiktokbridge.h
    tiktokbridge.cpp
)

set_source_files_properties(Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)

qt_add_qml_module(ferrous_qt
    URI FerrousShell
    VERSION 1.0
    IMPORT_PATH "${KDDW_QML_IMPORT_DIR}"
    SOURCES
        textureitem.h
        textureitem.cpp
    QML_FILES
        Main.qml
        Theme.qml
        GlassBackdrop.qml
        Toolbar.qml
        ScenesPanel.qml
        SceneRow.qml
        SourcesPanel.qml
        SourceRow.qml
        PropertiesPanel.qml
        TransformRow.qml
        RenameDialog.qml
        PreviewPanel.qml
        BrowserPanel.qml
        SoundboardPad.qml
        SoundboardPanel.qml
        PadEditor.qml
        TikTokDock.qml
        TikTokChatDock.qml
        ControlsPanel.qml
        MixerPanel.qml
        StatsPanel.qml
        PerformancePanel.qml
        ChannelStrip.qml
        StatusBar.qml
        FerrousButton.qml
        TabBtn.qml
        ParamRow.qml
)

target_include_directories(ferrous_qt PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-ffi/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-tiktok-ffi/include"
)

target_link_libraries(ferrous_qt PRIVATE
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::GuiPrivate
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
)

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
