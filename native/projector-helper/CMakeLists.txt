cmake_minimum_required(VERSION 3.16)
project(media54_projector_helper LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_AUTOMOC ON)
find_package(Qt6 REQUIRED COMPONENTS Core Gui Widgets)

add_executable(media54-projector-helper main.cpp)
target_link_libraries(media54-projector-helper PRIVATE Qt6::Core Qt6::Gui Qt6::Widgets)

# Helper должен запускаться на максимально широком круге машин, поэтому не
# наследуем -march=native/-march=x86-64-vN из переменных окружения сборки
# (например, CFLAGS/CXXFLAGS в makepkg). Флаг таргета идёт после
# CMAKE_CXX_FLAGS и перекрывает их.
if(CMAKE_SYSTEM_PROCESSOR MATCHES "^(x86_64|AMD64|amd64)$"
   AND NOT MSVC
   AND NOT CMAKE_CXX_SIMULATE_ID STREQUAL "MSVC"
   AND CMAKE_CXX_COMPILER_ID MATCHES "GNU|Clang")
    target_compile_options(media54-projector-helper PRIVATE
        -march=x86-64
        -mtune=generic
    )
elseif(CMAKE_SYSTEM_PROCESSOR MATCHES "^(i[3-6]86|x86)$"
       AND NOT MSVC
       AND NOT CMAKE_CXX_SIMULATE_ID STREQUAL "MSVC"
       AND CMAKE_CXX_COMPILER_ID MATCHES "GNU|Clang")
    target_compile_options(media54-projector-helper PRIVATE
        -march=i686
        -mtune=generic
    )
endif()

if(WIN32)
    # GUI-подсистема: helper не открывает лишнюю консоль при запуске из Tauri.
    # В Qt6 WinMain-обёртка поставляется таргетом Qt6::EntryPointPrivate.
    set_target_properties(media54-projector-helper PROPERTIES WIN32_EXECUTABLE TRUE)
    target_link_libraries(media54-projector-helper PRIVATE Qt6::EntryPointPrivate)
endif()
