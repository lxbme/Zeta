cmake_minimum_required(VERSION 3.20)
project(fcitx5-zeta VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

find_package(ECM REQUIRED 1.0.0)
set(CMAKE_MODULE_PATH ${ECM_MODULE_PATH} "${CMAKE_CURRENT_SOURCE_DIR}/cmake" ${CMAKE_MODULE_PATH})

find_package(Fcitx5Core REQUIRED)
find_package(nlohmann_json REQUIRED)

add_library(zeta MODULE
    src/zeta_client.cpp
    src/zeta_engine.cpp
)

set_target_properties(zeta PROPERTIES
    CXX_VISIBILITY_PRESET hidden
)

target_link_libraries(zeta
    Fcitx5::Core
    nlohmann_json::nlohmann_json
)

install(TARGETS zeta DESTINATION "${FCITX_INSTALL_ADDONDIR}")
install(FILES data/zeta.conf DESTINATION "${FCITX_INSTALL_PKGDATADIR}/addon")
install(FILES data/zeta-ime.conf DESTINATION "${FCITX_INSTALL_PKGDATADIR}/inputmethod" RENAME zeta.conf)
