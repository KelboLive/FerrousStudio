cmake_minimum_required(VERSION 3.21)

project(FerrousDockSpike LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Quick QuickControls2 Test)
find_package(KDDockWidgets-qt6 REQUIRED)

qt_policy(SET QTP0001 NEW)

qt_add_executable(ferrous-dock-spike
    main.cpp
    src/TestController.cpp
    src/TestController.h
)

qt_add_qml_module(ferrous-dock-spike
    URI FerrousDockSpike
    VERSION 1.0
    QML_FILES
        qml/Main.qml
        qml/Panel.qml
)

target_link_libraries(ferrous-dock-spike PRIVATE
    Qt6::Core
    Qt6::Gui
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::Test
    KDAB::kddockwidgets
)

# Console subsystem keeps qInfo()/checks visible when driven from CI scripts.
set_target_properties(ferrous-dock-spike PROPERTIES WIN32_EXECUTABLE FALSE)

# KDDockWidgets' QML module is not installed by its CMake install rules when
# built as a shared library. Point the app at the build-tree module by default.
set(KDDW_QML_IMPORT_DIR "D:/build/kddw" CACHE PATH "Directory containing com/kdab/dockwidgets")
target_compile_definitions(ferrous-dock-spike PRIVATE
    SPIKE_KDDW_QML_IMPORT="${KDDW_QML_IMPORT_DIR}"
)

if (WIN32)
    add_custom_command(TARGET ferrous-dock-spike POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "$<TARGET_FILE:KDAB::kddockwidgets>"
            "$<TARGET_FILE_DIR:ferrous-dock-spike>"
        COMMENT "Copying KDDockWidgets runtime next to the spike executable"
    )
endif()
