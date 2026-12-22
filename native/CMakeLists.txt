cmake_minimum_required(VERSION 3.20)

string(CONCAT LUMABAR_OLEAUT_LIB "ole" "aut" "32")
set(CMAKE_CXX_STANDARD_LIBRARIES
    "kernel32.lib user32.lib gdi32.lib winspool.lib shell32.lib ole32.lib ${LUMABAR_OLEAUT_LIB}.lib uuid.lib comdlg32.lib advapi32.lib"
    CACHE STRING "C++ 标准系统库" FORCE
)

project(LumaBarNative LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/bin")
set(CMAKE_LIBRARY_OUTPUT_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/bin")
set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/lib")

add_library(lumabar_xaml_tap SHARED
    xaml-tap/dllmain.cpp
    xaml-tap/tapsite.cpp
    xaml-tap/visualtreelogger.cpp
    xaml-tap/xaml-tap.def
)

target_compile_definitions(lumabar_xaml_tap PRIVATE
    UNICODE
    _UNICODE
    _WINDOWS
    _USRDLL
)

target_compile_options(lumabar_xaml_tap PRIVATE
    /W4
    /permissive-
    /EHsc
    /utf-8
)

target_link_libraries(lumabar_xaml_tap PRIVATE
    ole32
    ${LUMABAR_OLEAUT_LIB}
    runtimeobject
    windowsapp
)

set(LUMABAR_TAP_SUFFIX "" CACHE STRING "TAP DLL 文件名后缀（开发时可用来避开已加载的旧 DLL）")

set_target_properties(lumabar_xaml_tap PROPERTIES
    OUTPUT_NAME "lumabar-xaml-tap${LUMABAR_TAP_SUFFIX}"
    PREFIX ""
    MSVC_RUNTIME_LIBRARY "MultiThreaded"
)

add_executable(lumabar_xaml_test
    xaml-test/main.cpp
)

target_compile_definitions(lumabar_xaml_test PRIVATE
    UNICODE
    _UNICODE
    _CONSOLE
)

target_compile_options(lumabar_xaml_test PRIVATE
    /W4
    /permissive-
    /EHsc
    /utf-8
)

target_link_libraries(lumabar_xaml_test PRIVATE
    ole32
    runtimeobject
    user32
    windowsapp
)

target_link_options(lumabar_xaml_test PRIVATE
    "/MANIFEST:EMBED"
    "/MANIFESTINPUT:${CMAKE_CURRENT_SOURCE_DIR}/xaml-test/app.manifest"
)
