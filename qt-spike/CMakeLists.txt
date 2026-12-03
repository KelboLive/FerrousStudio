cmake_minimum_required(VERSION 3.24)

project(ferrous_qt_spike LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(Qt6 6.5 REQUIRED COMPONENTS Quick QuickControls2)

qt_standard_project_setup()

qt_add_executable(ferrous_qt_spike
    main.cpp
)

set_source_files_properties(Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)

qt_add_qml_module(ferrous_qt_spike
    URI FerrousSpike
    VERSION 1.0
    QML_FILES
        Main.qml
        Theme.qml
        FerrousButton.qml
        SidebarRow.qml
        ParamRow.qml
        TabBtn.qml
        ChannelStrip.qml
)

target_link_libraries(ferrous_qt_spike PRIVATE
    Qt6::Quick
    Qt6::QuickControls2
)

set_target_properties(ferrous_qt_spike PROPERTIES
    WIN32_EXECUTABLE ON
)
