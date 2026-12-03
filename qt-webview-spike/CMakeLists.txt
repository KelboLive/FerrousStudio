cmake_minimum_required(VERSION 3.21)

project(FerrousWebViewSpike LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Quick QuickControls2)
qt_standard_project_setup()

# Microsoft.Web.WebView2 NuGet package, extracted into ./sdk by build.bat.
# The package version matches the Evergreen runtime installed on this machine.
set(WEBVIEW2_SDK_DIR "${CMAKE_CURRENT_SOURCE_DIR}/sdk/build/native"
    CACHE PATH "Extracted Microsoft.Web.WebView2 build/native directory")
if(NOT EXISTS "${WEBVIEW2_SDK_DIR}/include/WebView2.h")
    message(FATAL_ERROR
        "WebView2 SDK not found at ${WEBVIEW2_SDK_DIR}. "
        "Run download-sdk.ps1 (or see README) first.")
endif()

add_library(WebView2Loader SHARED IMPORTED)
set_target_properties(WebView2Loader PROPERTIES
    IMPORTED_LOCATION "${WEBVIEW2_SDK_DIR}/x64/WebView2Loader.dll"
    IMPORTED_IMPLIB "${WEBVIEW2_SDK_DIR}/x64/WebView2Loader.dll.lib"
    INTERFACE_INCLUDE_DIRECTORIES "${WEBVIEW2_SDK_DIR}/include"
)

qt_add_executable(ferrous-webview-spike
    main.cpp
    webviewhost.cpp
    webviewhost.h
)

qt_add_qml_module(ferrous-webview-spike
    URI FerrousWebViewSpike
    VERSION 1.0
    QML_FILES
        qml/Main.qml
)

target_link_libraries(ferrous-webview-spike PRIVATE
    Qt6::Core
    Qt6::Gui
    Qt6::Quick
    Qt6::QuickControls2
    WebView2Loader
    ole32
    oleaut32
    shlwapi
    user32
    gdi32
    dwmapi
)

target_compile_definitions(ferrous-webview-spike PRIVATE
    UNICODE
    _UNICODE
    WIN32_LEAN_AND_MEAN
    NOMINMAX
    _WIN32_WINNT=0x0A00
)

# Console subsystem so timing/focus/input logs are visible from the terminal.
set_target_properties(ferrous-webview-spike PROPERTIES WIN32_EXECUTABLE FALSE)

add_custom_command(TARGET ferrous-webview-spike POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
        "${WEBVIEW2_SDK_DIR}/x64/WebView2Loader.dll"
        "$<TARGET_FILE_DIR:ferrous-webview-spike>"
    COMMAND ${CMAKE_COMMAND} -E copy_directory
        "${CMAKE_CURRENT_SOURCE_DIR}/web"
        "$<TARGET_FILE_DIR:ferrous-webview-spike>/web"
    COMMENT "Copying WebView2Loader.dll and the local probe page"
)
