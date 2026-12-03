cmake_minimum_required(VERSION 3.24)

project(ferrous_qt VERSION 0.2.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

find_package(Qt6 6.5 REQUIRED COMPONENTS Quick QuickControls2 Gui)

qt_standard_project_setup()

qt_add_executable(ferrous_qt
    main.cpp
    enginebridge.h
    enginebridge.cpp
    previewcontroller.h
    previewcontroller.cpp
    d3drenderer.h
    d3drenderer.cpp
    sharedpreviewcontroller.h
    sharedpreviewcontroller.cpp
    videoproducer.h
    videoproducer.cpp
)

set_source_files_properties(Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)

qt_add_qml_module(ferrous_qt
    URI FerrousShell
    VERSION 1.0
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
        PreviewPanel.qml
        ControlsPanel.qml
        MixerPanel.qml
        ChannelStrip.qml
        StatusBar.qml
        FerrousButton.qml
        TabBtn.qml
        ParamRow.qml
)

target_include_directories(ferrous_qt PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/../crates/ferrous-ffi/include"
)

target_link_libraries(ferrous_qt PRIVATE
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::GuiPrivate
    d3d11
    dxgi
    d3dcompiler
    dwmapi
    user32
    gdi32
)

target_compile_definitions(ferrous_qt PRIVATE
    UNICODE
    _UNICODE
    NOMINMAX
    WIN32_LEAN_AND_MEAN
)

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
