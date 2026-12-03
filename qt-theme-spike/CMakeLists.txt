cmake_minimum_required(VERSION 3.24)

project(ferrous_theme_spike LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(Qt6 6.8 REQUIRED COMPONENTS Quick QuickControls2)

qt_standard_project_setup()

qt_add_executable(ferrous_theme_spike
    main.cpp
)

set_source_files_properties(Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)

qt_add_qml_module(ferrous_theme_spike
    URI FerrousThemeSpike
    VERSION 1.0
    QML_FILES
        Main.qml
        Theme.qml
        GlassBackdrop.qml
        PanelBackground.qml
        DockFrame.qml
        SpikeButton.qml
        SpikeSlider.qml
        ChannelStrip.qml
        StatusBar.qml
)

target_link_libraries(ferrous_theme_spike PRIVATE
    Qt6::Quick
    Qt6::QuickControls2
)

# Console subsystem on purpose: the README's screenshot/token commands print
# the written path and the real pixel size.
set_target_properties(ferrous_theme_spike PROPERTIES
    WIN32_EXECUTABLE OFF
)

# The release process copies the exe around; keep a one-click run target.
add_custom_target(run_theme_spike
    COMMAND ferrous_theme_spike
    DEPENDS ferrous_theme_spike
    WORKING_DIRECTORY ${CMAKE_BINARY_DIR}
    USES_TERMINAL
)
