cmake_minimum_required(VERSION 3.16)
project(multi_target_fixture C)

add_executable(alpha main.c)
add_executable(beta other.c)
