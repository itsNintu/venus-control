cmake_minimum_required(VERSION 3.21)
project(venus VERSION 1.6.0 LANGUAGES CXX)
option(VENUS_OMARCHY_BAR "Install the native Omarchy bar widget" ON)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)
set(CMAKE_AUTORCC ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

find_package(Qt6 REQUIRED COMPONENTS Core Gui Network Qml Quick QuickControls2 DBus Multimedia Concurrent Test)

# Everything but main.cpp, shared by the app and the tests, so each source
# compiles once and a new file in src/ needs no line here.
file(GLOB venus_sources CONFIGURE_DEPENDS src/*.cpp src/*.h)
list(REMOVE_ITEM venus_sources ${CMAKE_SOURCE_DIR}/src/main.cpp)
add_library(venus_core STATIC ${venus_sources})
target_include_directories(venus_core PUBLIC src)
target_link_libraries(venus_core PUBLIC
  Qt6::Core Qt6::Gui Qt6::Network Qt6::Qml Qt6::Quick Qt6::QuickControls2 Qt6::DBus Qt6::Multimedia Qt6::Concurrent)
target_compile_options(venus_core PUBLIC -Wall -Wextra)

add_executable(venus src/main.cpp src/resources.qrc)
target_compile_definitions(venus PRIVATE VENUS_VERSION="${PROJECT_VERSION}")
target_link_libraries(venus PRIVATE venus_core)

# The tests load the real Main.qml, so they carry the resources too.
enable_testing()
add_executable(venus_tests tests/venus_tests.cpp src/resources.qrc)
add_dependencies(venus_tests venus)
target_link_libraries(venus_tests PRIVATE venus_core Qt6::Test)
add_test(NAME venus_tests COMMAND venus_tests)
set_tests_properties(venus_tests PROPERTIES ENVIRONMENT QT_QPA_PLATFORM=offscreen)

# `cmake --install build --prefix ~/.local` puts the app in the launcher
# before it is packaged; a package installs the same files under /usr.
include(GNUInstallDirs)
install(TARGETS venus RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})
install(FILES share/venus.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
install(FILES share/venus.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps)
install(FILES LICENSE DESTINATION ${CMAKE_INSTALL_DATADIR}/licenses/venus)

install(FILES share/70-venus.rules DESTINATION ${CMAKE_INSTALL_DATADIR}/venus)
if(VENUS_OMARCHY_BAR)
  # Stage the exact same QML and translations as the desktop app. The bar
  # never loads native code into Quickshell. The staged directory can also
  # be validated and opened in isolation before touching the user's bar.
  set(venus_widget "${CMAKE_CURRENT_BINARY_DIR}/venus.control")
  file(GLOB_RECURSE widget_files CONFIGURE_DEPENDS RELATIVE "${CMAKE_CURRENT_SOURCE_DIR}/share/venus.control"
       share/venus.control/*)
  list(REMOVE_ITEM widget_files manifest.json)
  file(GLOB shared_ui CONFIGURE_DEPENDS RELATIVE "${CMAKE_CURRENT_SOURCE_DIR}/src" src/*.qml src/*.js src/i18n/*.json)
  list(REMOVE_ITEM shared_ui Main.qml)

  # Omarchy can reuse the existing component for an unchanged entry URL,
  # even after a plugin reload. Put the entire QML tree under a new URL
  # when any part of it changes, including imports and translations.
  set(widget_inputs "")
  foreach(file IN LISTS widget_files)
    file(SHA256 "${CMAKE_CURRENT_SOURCE_DIR}/share/venus.control/${file}" digest)
    string(APPEND widget_inputs "${file}:${digest}\n")
  endforeach()
  foreach(file IN LISTS shared_ui)
    file(SHA256 "${CMAKE_CURRENT_SOURCE_DIR}/src/${file}" digest)
    string(APPEND widget_inputs "ui/${file}:${digest}\n")
  endforeach()
  string(SHA256 digest "${widget_inputs}")
  string(SUBSTRING "${digest}" 0 16 revision)
  set(bundle "widget-${revision}")
  foreach(file IN LISTS widget_files)
    configure_file("share/venus.control/${file}" "${venus_widget}/${bundle}/${file}" COPYONLY)
  endforeach()
  foreach(file IN LISTS shared_ui)
    configure_file("src/${file}" "${venus_widget}/${bundle}/ui/${file}" COPYONLY)
  endforeach()
  set(widget_manifest "${CMAKE_CURRENT_SOURCE_DIR}/share/venus.control/manifest.json")
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${widget_manifest}")
  file(READ "${widget_manifest}" manifest)
  string(JSON manifest SET "${manifest}" entryPoints barWidget "\"${bundle}/Panel.qml\"")
  file(CONFIGURE OUTPUT "${venus_widget}/manifest.json" CONTENT "${manifest}\n" @ONLY)

  # Publish the manifest last so the shell can always resolve its imports.
  set(widget_dest "${CMAKE_INSTALL_DATADIR}/venus/venus.control")
  install(DIRECTORY "${venus_widget}/${bundle}" DESTINATION "${widget_dest}")
  install(FILES "${venus_widget}/manifest.json" DESTINATION "${widget_dest}")
  # Only a direct per-user install may contact the live desktop. Package
  # staging, system installs and cross-builds just ship the files.
  if(NOT CMAKE_CROSSCOMPILING)
    install(CODE [[
      if("$ENV{DESTDIR}" STREQUAL "" AND CMAKE_INSTALL_PREFIX STREQUAL "$ENV{HOME}/.local")
        execute_process(COMMAND "${CMAKE_INSTALL_PREFIX}/bin/venus" bar setup RESULT_VARIABLE result)
        if(NOT result EQUAL 0)
          message(STATUS "The Omarchy widget can be enabled later with 'venus bar install'.")
        endif()
      endif()
    ]])
  endif()
endif()
add_test(NAME cli_status COMMAND venus status --demo --json)
set_tests_properties(cli_status PROPERTIES PASS_REGULAR_EXPRESSION "sharpness")
add_test(NAME cli_set COMMAND venus set iso 160 --demo)
set_tests_properties(cli_set PROPERTIES PASS_REGULAR_EXPRESSION "iso +160")
add_test(NAME cli_reject COMMAND venus set zoom 10 --demo)
set_tests_properties(cli_reject PROPERTIES WILL_FAIL TRUE)
add_test(NAME cli_modes COMMAND venus modes --json --demo)
set_tests_properties(cli_modes PROPERTIES PASS_REGULAR_EXPRESSION "1920x1080@60")
add_test(NAME cli_device COMMAND venus device --json --demo)
set_tests_properties(cli_device PROPERTIES PASS_REGULAR_EXPRESSION "microphone" FAIL_REGULAR_EXPRESSION "apPwd|apSsid|serial")
add_test(NAME cli_firmware COMMAND venus firmware --json --demo)
set_tests_properties(cli_firmware PROPERTIES PASS_REGULAR_EXPRESSION "unlisted" FAIL_REGULAR_EXPRESSION "apPwd|apSsid|serial|microphone")
add_test(NAME cli_mute COMMAND venus set mute on --demo)
set_tests_properties(cli_mute PROPERTIES PASS_REGULAR_EXPRESSION "75%  muted")
add_test(NAME cli_mic_invalid COMMAND venus set mic -5 --demo)
set_tests_properties(cli_mic_invalid PROPERTIES WILL_FAIL TRUE)
add_test(NAME cli_format COMMAND venus set format yuyv --demo)
set_tests_properties(cli_format PROPERTIES PASS_REGULAR_EXPRESSION "[[]YUYV[]]")
add_test(NAME cli_format_invalid COMMAND venus set format 1920x1080@60 --demo)
set_tests_properties(cli_format_invalid PROPERTIES WILL_FAIL TRUE)
add_test(NAME cli_resolution COMMAND venus set resolution 3840x2160@30 --demo)
set_tests_properties(cli_resolution PROPERTIES PASS_REGULAR_EXPRESSION "[*] 3840x2160@30")
add_test(NAME cli_unsupported_mode COMMAND venus set resolution 3840x2160@60 --demo)
set_tests_properties(cli_unsupported_mode PROPERTIES WILL_FAIL TRUE)
add_test(NAME cli_quick COMMAND venus status --quick --json --demo)
set_tests_properties(cli_quick PROPERTIES PASS_REGULAR_EXPRESSION "videoModes" FAIL_REGULAR_EXPRESSION "sharpness")
if(VENUS_OMARCHY_BAR)
  add_test(NAME bar_install COMMAND bash ${CMAKE_CURRENT_SOURCE_DIR}/tests/bar-install.sh
           $<TARGET_FILE:venus> "${venus_widget}")
  set_tests_properties(bar_install PROPERTIES SKIP_RETURN_CODE 77)
  if(NOT CMAKE_CROSSCOMPILING)
    add_test(NAME widget_revision COMMAND bash "${CMAKE_CURRENT_SOURCE_DIR}/tests/widget-revision.sh"
             "${CMAKE_CURRENT_SOURCE_DIR}" "${CMAKE_COMMAND}")
  endif()
endif()

# Quickshell is optional on other desktops. Test its real directory watcher
# when installed, using synthetic seat entries in a private runtime.
find_program(QUICKSHELL_PROGRAM quickshell)
if(VENUS_OMARCHY_BAR AND QUICKSHELL_PROGRAM)
  add_test(NAME usb_presence COMMAND bash ${CMAKE_CURRENT_SOURCE_DIR}/tests/usb-presence.sh
    ${CMAKE_CURRENT_SOURCE_DIR}/share/venus.control/UsbPresence.qml "${QUICKSHELL_PROGRAM}")
  set_tests_properties(usb_presence PROPERTIES TIMEOUT 20)
endif()
