cmake_minimum_required(VERSION 3.24)

project(FerrousPreviewSpike VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

find_package(Qt6 6.8 REQUIRED COMPONENTS Quick QuickControls2)

qt_standard_project_setup()

qt_add_executable(QtPreviewSpike
    main.cpp
    previewcontroller.h
    previewcontroller.cpp
    d3drenderer.h
    d3drenderer.cpp
)

qt_add_qml_module(QtPreviewSpike
    URI FerrousPreviewSpike
    VERSION 1.0
    QML_FILES
        Main.qml
)

target_link_libraries(QtPreviewSpike PRIVATE
    Qt6::Quick
    Qt6::QuickControls2
    d3d11
    dxgi
    d3dcompiler
    dwmapi
    user32
    gdi32
)

target_compile_definitions(QtPreviewSpike PRIVATE
    UNICODE
    _UNICODE
    NOMINMAX
    WIN32_LEAN_AND_MEAN
)

# Console subsystem on purpose: the spike logs FPS / geometry / DPI to stdout.
set_target_properties(QtPreviewSpike PROPERTIES
    WIN32_EXECUTABLE OFF
)

if(MSVC)
    target_compile_options(QtPreviewSpike PRIVATE /W4 /permissive- /utf-8)
endif()
