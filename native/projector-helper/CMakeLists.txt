cmake_minimum_required(VERSION 3.16)
project(media54_projector_helper LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_AUTOMOC ON)
find_package(Qt6 REQUIRED COMPONENTS Core Gui Widgets)

add_executable(media54-projector-helper main.cpp)
target_link_libraries(media54-projector-helper PRIVATE Qt6::Core Qt6::Gui Qt6::Widgets)
