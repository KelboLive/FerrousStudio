cmake_minimum_required(VERSION 3.24)

project(FerrousTextureSpike VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

find_package(Qt6 6.8 REQUIRED COMPONENTS Quick QuickControls2 Gui)

qt_standard_project_setup()

qt_add_executable(QtTextureSpike
    main.cpp
    spikecontroller.h
    spikecontroller.cpp
    videoproducer.h
    videoproducer.cpp
    textureitem.h
    textureitem.cpp
)

qt_add_qml_module(QtTextureSpike
    URI FerrousTextureSpike
    VERSION 1.0
    QML_FILES
        Main.qml
)

target_link_libraries(QtTextureSpike PRIVATE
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

target_compile_definitions(QtTextureSpike PRIVATE
    UNICODE
    _UNICODE
    NOMINMAX
    WIN32_LEAN_AND_MEAN
)

# Console subsystem on purpose: FPS / geometry / DPI / capture logs are visible.
set_target_properties(QtTextureSpike PROPERTIES
    WIN32_EXECUTABLE OFF
)

if(MSVC)
    target_compile_options(QtTextureSpike PRIVATE /W4 /permissive- /utf-8)
endif()
