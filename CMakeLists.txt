cmake_minimum_required(VERSION 3.21)
# Cargo.toml holds the one version of the camera core and its desktop host.
file(STRINGS Cargo.toml venus_version REGEX "^version = \"[0-9]+\\.[0-9]+\\.[0-9]+\"$" LIMIT_COUNT 1)
string(REGEX REPLACE "^version = \"(.+)\"$" "\\1" venus_version "${venus_version}")
if(NOT venus_version)
  message(FATAL_ERROR "Expected a release version in Cargo.toml")
endif()
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS Cargo.toml)
project(venus VERSION ${venus_version} LANGUAGES CXX)
option(VENUS_OMARCHY_BAR "Install the native Omarchy bar widget" ON)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)
set(CMAKE_AUTORCC ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

# The preview keeps its last picture while the next one loads, which Qt
# has been able to do since 6.8.
find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Network Qml Quick QuickControls2 Test)

# Everything but main.cpp, shared by the app and the tests, so each source
# compiles once and a new file in src/ needs no line here.
file(GLOB venus_sources CONFIGURE_DEPENDS src/*.cpp src/*.h)
list(REMOVE_ITEM venus_sources ${CMAKE_SOURCE_DIR}/src/main.cpp)
add_library(venus_host STATIC ${venus_sources})
target_include_directories(venus_host PUBLIC src)
target_link_libraries(venus_host PUBLIC
  Qt6::Core Qt6::Gui Qt6::Network Qt6::Qml Qt6::Quick Qt6::QuickControls2)
target_compile_options(venus_host PUBLIC -Wall -Wextra)

add_executable(venus src/main.cpp src/resources.qrc)
target_compile_definitions(venus PRIVATE VENUS_VERSION="${PROJECT_VERSION}")
target_link_libraries(venus PRIVATE venus_host)

# The tests load the real Main.qml, so they carry the resources too.
enable_testing()
add_executable(venus_tests tests/venus_tests.cpp src/resources.qrc)
target_link_libraries(venus_tests PRIVATE venus_host Qt6::Test)
add_test(NAME venus_tests COMMAND venus_tests)
set_tests_properties(venus_tests PROPERTIES ENVIRONMENT QT_QPA_PLATFORM=offscreen)
# The same picture on a display scaled by a fraction, as most laptops are.
add_test(NAME preview_scale COMMAND venus_tests previewAsksForThePixelsItDraws)
set_tests_properties(preview_scale PROPERTIES ENVIRONMENT "QT_QPA_PLATFORM=offscreen;QT_SCALE_FACTOR=1.25")

# `cmake --install build --prefix ~/.local` puts the app in the launcher
# before it is packaged; a package installs the same files under /usr.
include(GNUInstallDirs)
install(TARGETS venus RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})
install(FILES share/venus.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
install(FILES share/venus.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps)
install(FILES LICENSE DESTINATION ${CMAKE_INSTALL_DATADIR}/licenses/venus)
install(FILES share/70-venus.rules DESTINATION ${CMAKE_INSTALL_DATADIR}/venus)

# Rust owns the camera, its video and the command line. The window and the
# bar dropdown each speak the same JSON lines to a private `venusctl watch`.
find_program(CARGO cargo REQUIRED HINTS "$ENV{HOME}/.cargo/bin")
file(GLOB_RECURSE venus_core_files CONFIGURE_DEPENDS core/* src/i18n/*.json)
add_custom_command(
  OUTPUT ${CMAKE_BINARY_DIR}/venusctl
  COMMAND ${CMAKE_COMMAND} -E env CARGO_TARGET_DIR=${CMAKE_SOURCE_DIR}/target
    ${CARGO} build --release --locked
  COMMAND ${CMAKE_COMMAND} -E copy ${CMAKE_SOURCE_DIR}/target/release/venusctl ${CMAKE_BINARY_DIR}/venusctl
  DEPENDS Cargo.toml Cargo.lock ${venus_core_files}
  WORKING_DIRECTORY ${CMAKE_SOURCE_DIR})
add_custom_target(venus_core ALL DEPENDS ${CMAKE_BINARY_DIR}/venusctl)
add_dependencies(venus venus_core)
add_dependencies(venus_tests venus_core)
add_test(NAME rust_tests COMMAND ${CARGO} test --locked WORKING_DIRECTORY ${CMAKE_SOURCE_DIR})
file(GLOB_RECURSE ui_files CONFIGURE_DEPENDS src/ui/*.qml src/ui/*.js)
foreach(host venus venus_tests)
  qt_add_resources(${host} "ui" PREFIX "/" BASE "${CMAKE_SOURCE_DIR}/src" FILES ${ui_files})
endforeach()
install(PROGRAMS ${CMAKE_BINARY_DIR}/venusctl DESTINATION ${CMAKE_INSTALL_BINDIR})

if(VENUS_OMARCHY_BAR)
  # The bar loads the same QML and translations as the desktop app and never
  # native code. The staged directory can also be validated and opened in
  # isolation before touching the user's bar.
  set(venus_widget "${CMAKE_BINARY_DIR}/venus.control")
  add_custom_target(venus_panel ALL
    COMMAND ${CMAKE_SOURCE_DIR}/bin/stage-panel ${venus_widget}
    WORKING_DIRECTORY ${CMAKE_SOURCE_DIR})
  # Publish the manifest last so the shell can always resolve its imports.
  set(widget_dest "${CMAKE_INSTALL_DATADIR}/venus/venus.control")
  install(DIRECTORY ${venus_widget}/ DESTINATION ${widget_dest} PATTERN manifest.json EXCLUDE)
  install(FILES ${venus_widget}/manifest.json DESTINATION ${widget_dest})
  # Only a direct per-user install may contact the live desktop. Package
  # staging, system installs and cross-builds just ship the files.
  if(NOT CMAKE_CROSSCOMPILING)
    install(CODE [[
      if("$ENV{DESTDIR}" STREQUAL "" AND CMAKE_INSTALL_PREFIX STREQUAL "$ENV{HOME}/.local")
        execute_process(COMMAND "${CMAKE_INSTALL_PREFIX}/bin/venusctl" bar setup RESULT_VARIABLE result)
        if(NOT result EQUAL 0)
          message(STATUS "The Omarchy widget can be enabled later with 'venus bar install'.")
        endif()
      endif()
    ]])
  endif()
endif()

# The command line, through the launcher as a user types it.
add_test(NAME cli_version COMMAND venus --version)
set_tests_properties(cli_version PROPERTIES PASS_REGULAR_EXPRESSION "^${PROJECT_VERSION}\n$")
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
add_test(NAME cli_language COMMAND bash ${CMAKE_CURRENT_SOURCE_DIR}/tests/system-language.sh ${CMAKE_BINARY_DIR}/venusctl)
set_tests_properties(cli_language PROPERTIES SKIP_RETURN_CODE 77)
if(VENUS_OMARCHY_BAR)
  add_test(NAME bar_install COMMAND bash ${CMAKE_CURRENT_SOURCE_DIR}/tests/bar-install.sh
           ${CMAKE_BINARY_DIR}/venusctl "${venus_widget}")
  set_tests_properties(bar_install PROPERTIES SKIP_RETURN_CODE 77)
  add_test(NAME widget_revision COMMAND bash ${CMAKE_CURRENT_SOURCE_DIR}/tests/widget-revision.sh
           ${CMAKE_CURRENT_SOURCE_DIR})
endif()

# Quickshell is optional on other desktops. Test its real directory watcher
# and its pipe to the core when installed, using synthetic seat entries and
# the simulated camera in a private runtime.
find_program(QUICKSHELL_PROGRAM quickshell)
if(VENUS_OMARCHY_BAR AND QUICKSHELL_PROGRAM)
  add_test(NAME usb_presence COMMAND bash ${CMAKE_CURRENT_SOURCE_DIR}/tests/usb-presence.sh
    ${CMAKE_CURRENT_SOURCE_DIR}/share/venus.control/UsbPresence.qml "${QUICKSHELL_PROGRAM}")
  set_tests_properties(usb_presence PROPERTIES TIMEOUT 20)
  add_test(NAME bar_session COMMAND bash ${CMAKE_CURRENT_SOURCE_DIR}/tests/bar-session.sh
    "${venus_widget}" ${CMAKE_BINARY_DIR}/venusctl "${QUICKSHELL_PROGRAM}")
  set_tests_properties(bar_session PROPERTIES TIMEOUT 40)
endif()
