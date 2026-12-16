# Portable unified C library (Linux, macOS, Windows). Not the rich bridge:
# this file does not include application_records.h and does not apply
# rich.cmake's GNU/Linux ABI checks. rich.cmake includes this file after
# those checks so both options share one Cargo build of openxcvr-unified.
if(TARGET openxcvr_unified_shared)
    return()
endif()

# Single-config native builds only. Multi-config and cross generators are
# not qualified; refusing them here is not rich.cmake's Linux check.
if(CMAKE_CONFIGURATION_TYPES)
    message(FATAL_ERROR "OPENXCVR_C_UNIFIED requires a single-config generator (Ninja or Unix Makefiles) and a fixed CMAKE_BUILD_TYPE")
endif()
if(CMAKE_CROSSCOMPILING)
    message(FATAL_ERROR "OPENXCVR_C_UNIFIED requires a native build; cross compilation is unsupported")
endif()
if(NOT CMAKE_BUILD_TYPE MATCHES "^(|Debug|Release|RelWithDebInfo|MinSizeRel)$")
    message(FATAL_ERROR "OPENXCVR_C_UNIFIED: unsupported CMAKE_BUILD_TYPE '${CMAKE_BUILD_TYPE}'")
endif()
if(WIN32)
    # The base SDK and its test targets use GNU-style compiler flags. Use
    # the same x64 MSVC ABI and Clang frontend as the Windows artifacts job.
    if(NOT CMAKE_C_COMPILER_ID STREQUAL "Clang"
            OR NOT CMAKE_C_SIMULATE_ID STREQUAL "MSVC"
            OR NOT CMAKE_C_COMPILER_FRONTEND_VARIANT STREQUAL "GNU"
            OR NOT CMAKE_C_COMPILER_TARGET STREQUAL "x86_64-pc-windows-msvc"
            OR NOT CMAKE_GENERATOR STREQUAL "Ninja")
        message(FATAL_ERROR "OPENXCVR_C_UNIFIED on Windows requires Ninja and GNU-style Clang targeting x86_64-pc-windows-msvc (not cl, clang-cl, or MinGW)")
    endif()
elseif(CMAKE_SYSTEM_NAME STREQUAL "Darwin")
    if(NOT CMAKE_C_COMPILER_ID STREQUAL "AppleClang")
        message(FATAL_ERROR "OPENXCVR_C_UNIFIED on macOS requires AppleClang")
    endif()
elseif(NOT CMAKE_SYSTEM_NAME STREQUAL "Linux" OR NOT CMAKE_C_COMPILER_ID MATCHES "^(GNU|Clang)$")
    message(FATAL_ERROR "OPENXCVR_C_UNIFIED requires a supported Linux, macOS, or Windows C toolchain")
endif()

if(NOT OPENXCVR_CARGO)
    find_program(OPENXCVR_CARGO NAMES cargo)
endif()
if(NOT OPENXCVR_RUSTC)
    find_program(OPENXCVR_RUSTC NAMES rustc)
endif()
if(NOT OPENXCVR_CARGO OR NOT OPENXCVR_RUSTC)
    message(FATAL_ERROR "OPENXCVR_C_UNIFIED requires Cargo and rustc when building from source")
endif()
if(NOT OPENXCVR_RICH_RUST_TARGET)
    execute_process(COMMAND "${OPENXCVR_RUSTC}" -vV
        OUTPUT_VARIABLE rust_version RESULT_VARIABLE rust_rc)
    string(REGEX MATCH "host: ([^\n\r]+)" rust_host_line "${rust_version}")
    set(OPENXCVR_RICH_RUST_TARGET "${CMAKE_MATCH_1}")
    if(NOT rust_rc EQUAL 0 OR NOT OPENXCVR_RICH_RUST_TARGET)
        message(FATAL_ERROR "OPENXCVR_C_UNIFIED: rustc did not report a host triple")
    endif()
endif()
if(WIN32 AND NOT OPENXCVR_RICH_RUST_TARGET STREQUAL CMAKE_C_COMPILER_TARGET)
    message(FATAL_ERROR "OPENXCVR_C_UNIFIED on Windows requires native x86_64-pc-windows-msvc rustc, got '${OPENXCVR_RICH_RUST_TARGET}'")
elseif(APPLE)
    if(OPENXCVR_RICH_RUST_TARGET STREQUAL "aarch64-apple-darwin")
        set(unified_arch arm64)
        set(unified_arch_macro __aarch64__)
    elseif(OPENXCVR_RICH_RUST_TARGET STREQUAL "x86_64-apple-darwin")
        set(unified_arch x86_64)
        set(unified_arch_macro __x86_64__)
    else()
        message(FATAL_ERROR "OPENXCVR_C_UNIFIED on macOS requires native arm64 or x86_64 rustc, got '${OPENXCVR_RICH_RUST_TARGET}'")
    endif()
    # -arch and compiler wrappers can change architecture without setting
    # CMAKE_CROSSCOMPILING. Cargo emits a single-architecture archive.
    # Config-specific flags (-DCMAKE_C_FLAGS_RELEASE="-arch ...") are not
    # seen by try_compile unless forwarded, as rich.cmake does.
    include(CheckCSourceCompiles)
    string(TOUPPER "${CMAKE_BUILD_TYPE}" unified_config)
    set(unified_saved_flags "${CMAKE_REQUIRED_FLAGS}")
    set(CMAKE_REQUIRED_FLAGS "${CMAKE_REQUIRED_FLAGS} ${CMAKE_C_FLAGS_${unified_config}}")
    unset(OPENXCVR_UNIFIED_MACOS_ARCH_OK CACHE)
    check_c_source_compiles("
#if !defined(${unified_arch_macro})
#error C architecture does not match rustc
#endif
int main(void) { return 0; }
" OPENXCVR_UNIFIED_MACOS_ARCH_OK)
    set(CMAKE_REQUIRED_FLAGS "${unified_saved_flags}")
    if(NOT OPENXCVR_UNIFIED_MACOS_ARCH_OK
            OR (CMAKE_OSX_ARCHITECTURES AND NOT CMAKE_OSX_ARCHITECTURES STREQUAL unified_arch))
        message(FATAL_ERROR "OPENXCVR_C_UNIFIED on macOS requires matching single-architecture C and Rust toolchains (${unified_arch})")
    endif()
endif()

set(rich_default_target_dir "${CMAKE_CURRENT_BINARY_DIR}/rust-target")
if(DEFINED ENV{CARGO_TARGET_DIR} AND NOT "$ENV{CARGO_TARGET_DIR}" STREQUAL "")
    set(rich_default_target_dir "$ENV{CARGO_TARGET_DIR}")
endif()
set(OPENXCVR_RICH_CARGO_TARGET_DIR "${rich_default_target_dir}"
    CACHE PATH "Cargo target directory for the unified library")
get_filename_component(OPENXCVR_RICH_CARGO_TARGET_DIR "${OPENXCVR_RICH_CARGO_TARGET_DIR}" ABSOLUTE)
set(rich_profile dev)
set(rich_profile_dir debug)
set(rich_opt 0)
set(rich_debug 2)
if(CMAKE_BUILD_TYPE MATCHES "^(Release|RelWithDebInfo|MinSizeRel)$")
    set(rich_profile release)
    set(rich_profile_dir release)
    set(rich_opt 3)
    set(rich_debug 0)
    if(CMAKE_BUILD_TYPE STREQUAL "RelWithDebInfo")
        set(rich_debug 2)
    elseif(CMAKE_BUILD_TYPE STREQUAL "MinSizeRel")
        set(rich_opt s)
    endif()
endif()
string(TOUPPER "${rich_profile}" rich_profile_env)
string(TOUPPER "${OPENXCVR_RICH_RUST_TARGET}" rich_target_env)
string(REPLACE "-" "_" rich_target_env "${rich_target_env}")
set(rich_output "${OPENXCVR_RICH_CARGO_TARGET_DIR}/${OPENXCVR_RICH_RUST_TARGET}/${rich_profile_dir}")
set(OPENXCVR_RICH_ARCHIVE
    "${rich_output}/${CMAKE_STATIC_LIBRARY_PREFIX}openxcvr_unified${CMAKE_STATIC_LIBRARY_SUFFIX}")
set(OPENXCVR_UNIFIED_CDYLIB
    "${rich_output}/${CMAKE_SHARED_LIBRARY_PREFIX}openxcvr_unified${CMAKE_SHARED_LIBRARY_SUFFIX}")
set(rich_build_args --lib)
set(rich_byproducts "${OPENXCVR_RICH_ARCHIVE}" "${OPENXCVR_UNIFIED_CDYLIB}")
# The rich tests need the reference bin. One Cargo invocation builds it with
# the library when rich is on; a unified-only build does not.
if(OPENXCVR_C_RICH AND BUILD_TESTING)
    list(APPEND rich_build_args --bin application-records-reference)
    list(APPEND rich_byproducts
        "${rich_output}/application-records-reference${CMAKE_EXECUTABLE_SUFFIX}")
endif()
# rustc uses the MSVC linker interface for *-windows-msvc. A C driver
# (including GNU-style clang.exe) is not a drop-in replacement for link.exe,
# and Git Bash / MSYS2 shells put GNU coreutils' `link.exe` on PATH ahead of
# Visual Studio's linker. Pin the MSVC linker when one is discoverable: prefer
# Visual Studio's `VCToolsInstallDir` `link.exe`, then CMake's configured
# `lld-link` / `CMAKE_LINKER`.
set(unified_cargo_linker_env)
if(OPENXCVR_RICH_RUST_TARGET MATCHES "-windows-msvc$")
    set(unified_msvc_linker "")
    if(DEFINED ENV{VCToolsInstallDir} AND NOT "$ENV{VCToolsInstallDir}" STREQUAL "")
        file(TO_CMAKE_PATH "$ENV{VCToolsInstallDir}" unified_vc_tools_dir)
        string(REGEX REPLACE "/+$" "" unified_vc_tools_dir "${unified_vc_tools_dir}")
        foreach(unified_vc_host HostX64/x64 Hostx64/x64 HostX86/x64)
            if(EXISTS "${unified_vc_tools_dir}/bin/${unified_vc_host}/link.exe")
                set(unified_msvc_linker "${unified_vc_tools_dir}/bin/${unified_vc_host}/link.exe")
                break()
            endif()
        endforeach()
    endif()
    if(NOT unified_msvc_linker AND CMAKE_LINKER AND EXISTS "${CMAKE_LINKER}")
        get_filename_component(unified_linker_name "${CMAKE_LINKER}" NAME)
        if(unified_linker_name MATCHES "^lld-link(\\.exe)?$")
            set(unified_msvc_linker "${CMAKE_LINKER}")
        endif()
    endif()
    if(unified_msvc_linker)
        file(TO_NATIVE_PATH "${unified_msvc_linker}" unified_msvc_linker_native)
        set(unified_cargo_linker_env "CARGO_TARGET_${rich_target_env}_LINKER=${unified_msvc_linker_native}")
    endif()
else()
    set(unified_cargo_linker_env "CARGO_TARGET_${rich_target_env}_LINKER=${CMAKE_C_COMPILER}")
endif()
add_custom_target(openxcvr_rich_build
    COMMAND ${CMAKE_COMMAND} -E env
        "CARGO_TARGET_DIR=${OPENXCVR_RICH_CARGO_TARGET_DIR}"
        "CARGO_PROFILE_${rich_profile_env}_OPT_LEVEL=${rich_opt}"
        "CARGO_PROFILE_${rich_profile_env}_DEBUG=${rich_debug}"
        "CARGO_ENCODED_RUSTFLAGS=-Crelocation-model=pic"
        "RUSTC=${OPENXCVR_RUSTC}"
        ${unified_cargo_linker_env}
        "${OPENXCVR_CARGO}" build --target "${OPENXCVR_RICH_RUST_TARGET}"
        --profile "${rich_profile}" --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/../../Cargo.toml"
        -p openxcvr-unified ${rich_build_args}
    BYPRODUCTS ${rich_byproducts}
    VERBATIM
)
add_library(openxcvr_unified STATIC IMPORTED)
set_target_properties(openxcvr_unified PROPERTIES IMPORTED_LOCATION "${OPENXCVR_RICH_ARCHIVE}")
add_dependencies(openxcvr_unified openxcvr_rich_build)
set_target_properties(openxcvr_unified PROPERTIES
    INTERFACE_INCLUDE_DIRECTORIES "${CMAKE_CURRENT_SOURCE_DIR}/include")

if(NOT OPENXCVR_RICH_NATIVE_LIBS)
    set(unified_native_probe_lib
        "${CMAKE_CURRENT_BINARY_DIR}/${CMAKE_STATIC_LIBRARY_PREFIX}unified_native_deps${CMAKE_STATIC_LIBRARY_SUFFIX}")
    file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/unified-native-deps.rs" "
#[no_mangle]
pub unsafe extern \"C\" fn openxcvr_unified_native_probe(a: *const u64, b: *mut u64) -> i32 {
    unsafe { *b = *a; }
    17
}
")
    execute_process(COMMAND "${OPENXCVR_RUSTC}" --crate-name unified_native_deps
        --crate-type staticlib --target "${OPENXCVR_RICH_RUST_TARGET}" --print native-static-libs
        "${CMAKE_CURRENT_BINARY_DIR}/unified-native-deps.rs"
        -o "${unified_native_probe_lib}"
        OUTPUT_VARIABLE rich_native_stdout ERROR_VARIABLE rich_native_stderr RESULT_VARIABLE rich_native_rc)
    string(REGEX MATCH "native-static-libs: ([^\n\r]+)" rich_native_line "${rich_native_stdout}${rich_native_stderr}")
    set(OPENXCVR_RICH_NATIVE_LIBS "${CMAKE_MATCH_1}")
    if(NOT rich_native_rc EQUAL 0 OR NOT OPENXCVR_RICH_NATIVE_LIBS)
        message(FATAL_ERROR "OPENXCVR_C_UNIFIED cannot determine Rust native static-link dependencies: ${rich_native_stderr}")
    endif()
    separate_arguments(rich_native_libs UNIX_COMMAND "${OPENXCVR_RICH_NATIVE_LIBS}")
    if(WIN32)
        # GNU-style Clang treats bare .lib names as input files, not library
        # searches. Convert rustc's MSVC arguments for both CMake and pkg-config,
        # using -defaultlib: so MSYS2/Git Bash does not treat /defaultlib: as a path.
        list(TRANSFORM rich_native_libs REPLACE "^([a-zA-Z0-9_.-]+)[.]lib$" "-l\\1")
        list(TRANSFORM rich_native_libs REPLACE "^/defaultlib:" "-Wl,-defaultlib:")
        string(JOIN " " OPENXCVR_RICH_NATIVE_LIBS ${rich_native_libs})
    endif()
endif()
set_property(TARGET openxcvr_unified PROPERTY INTERFACE_LINK_LIBRARIES "${rich_native_libs}")

file(READ "${CMAKE_CURRENT_SOURCE_DIR}/include/openxcvr/unified.h" unified_header)
string(REGEX MATCHALL "(int32_t|uint32_t|void) openxcvr_unified_[a-z0-9_]+\\(" unified_declarations "${unified_header}")
set(unified_exports "")
set(unified_link_source "#include <openxcvr/unified.h>\nint main(void) {\n")
foreach(declaration IN LISTS unified_declarations)
    string(REGEX REPLACE "^(int32_t|uint32_t|void) ([a-z0-9_]+)\\(" "\\2" symbol "${declaration}")
    list(APPEND unified_exports "${symbol}")
    string(APPEND unified_link_source "{ void (*volatile ref)(void) = (void (*)(void))${symbol}; (void)ref; }\n")
endforeach()
if(NOT unified_exports)
    message(FATAL_ERROR "No unified header declarations found")
endif()
string(APPEND unified_link_source "return 0; }\n")
file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/unified-link.c" "${unified_link_source}")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/include/openxcvr/unified.h")

# Export allowlist. Linux uses a GNU version script (verified). macOS uses
# an export list and Windows a module-definition file (not run on this host).
if(APPLE)
    set(unified_exports_file "${CMAKE_CURRENT_BINARY_DIR}/unified-exports.txt")
    set(unified_export_script "")
    foreach(symbol IN LISTS unified_exports)
        string(APPEND unified_export_script "_${symbol}\n")
    endforeach()
    file(WRITE "${unified_exports_file}" "${unified_export_script}")
elseif(WIN32)
    set(unified_exports_file "${CMAKE_CURRENT_BINARY_DIR}/unified-exports.def")
    set(unified_export_script "EXPORTS\n")
    foreach(symbol IN LISTS unified_exports)
        string(APPEND unified_export_script "  ${symbol}\n")
    endforeach()
    file(WRITE "${unified_exports_file}" "${unified_export_script}")
else()
    set(unified_exports_file "${CMAKE_CURRENT_BINARY_DIR}/unified-exports.map")
    set(unified_export_script "{ global:\n")
    foreach(symbol IN LISTS unified_exports)
        string(APPEND unified_export_script "  ${symbol};\n")
    endforeach()
    string(APPEND unified_export_script "local: *; };\n")
    file(WRITE "${unified_exports_file}" "${unified_export_script}")
endif()

add_library(openxcvr_unified_shared SHARED "${CMAKE_CURRENT_BINARY_DIR}/unified-link.c")
set_target_properties(openxcvr_unified_shared PROPERTIES
    OUTPUT_NAME openxcvr_unified
    VERSION ${PROJECT_VERSION}
    SOVERSION 0
    WINDOWS_EXPORT_ALL_SYMBOLS OFF
    POSITION_INDEPENDENT_CODE ON)
target_compile_features(openxcvr_unified_shared PRIVATE c_std_99)
target_include_directories(openxcvr_unified_shared PUBLIC
    $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include> $<INSTALL_INTERFACE:include>)
add_dependencies(openxcvr_unified_shared openxcvr_rich_build)
if(APPLE)
    # Pull the whole Rust staticlib; ld64 would otherwise drop unreferenced objects.
    target_link_options(openxcvr_unified_shared PRIVATE
        "LINKER:-force_load,${OPENXCVR_RICH_ARCHIVE}"
        "LINKER:-exported_symbols_list,${unified_exports_file}"
        "LINKER:-undefined,error")
    target_link_libraries(openxcvr_unified_shared PRIVATE ${rich_native_libs})
    set_property(TARGET openxcvr_unified_shared APPEND PROPERTY LINK_DEPENDS "${OPENXCVR_RICH_ARCHIVE}")
elseif(WIN32)
    # The .def and unified-link.c reference the public symbols, so there is
    # no need to force every member of the Rust archive into the DLL.
    target_link_options(openxcvr_unified_shared PRIVATE "LINKER:/DEF:${unified_exports_file}")
    target_link_libraries(openxcvr_unified_shared PRIVATE openxcvr_unified)
    set_property(TARGET openxcvr_unified_shared PROPERTY MSVC_RUNTIME_LIBRARY MultiThreadedDLL)
else()
    target_link_libraries(openxcvr_unified_shared PRIVATE openxcvr_unified ${rich_native_libs})
    target_link_options(openxcvr_unified_shared PRIVATE
        "-Wl,--version-script=${unified_exports_file}" "-Wl,--no-undefined")
endif()
set_property(TARGET openxcvr_unified_shared APPEND PROPERTY LINK_DEPENDS "${unified_exports_file}")

set(unified_pc_prefix "${CMAKE_INSTALL_PREFIX}")
if(WIN32)
    # pkgconf escapes its pcfiledir, including spaces in Program Files.
    set(unified_pc_prefix "\${pcfiledir}/../..")
endif()
configure_file("${CMAKE_CURRENT_SOURCE_DIR}/openxcvr-unified.pc.in"
    "${CMAKE_CURRENT_BINARY_DIR}/openxcvr-unified.pc" @ONLY)
install(TARGETS openxcvr_unified_shared
    ARCHIVE DESTINATION lib
    LIBRARY DESTINATION lib
    RUNTIME DESTINATION bin)
# The cargo staticlib and the DLL import library share a basename on Windows.
if(WIN32)
    install(FILES "${OPENXCVR_RICH_ARCHIVE}" DESTINATION lib RENAME openxcvr_unified_static.lib)
else()
    install(FILES "${OPENXCVR_RICH_ARCHIVE}" DESTINATION lib)
endif()
install(FILES include/openxcvr/unified.h DESTINATION include/openxcvr)
install(FILES "${CMAKE_CURRENT_BINARY_DIR}/openxcvr-unified.pc" DESTINATION lib/pkgconfig)

if(BUILD_TESTING)
    find_package(Python3 COMPONENTS Interpreter REQUIRED)
    add_executable(openxcvr_unified_link "${CMAKE_CURRENT_BINARY_DIR}/unified-link.c")
    target_link_libraries(openxcvr_unified_link PRIVATE openxcvr_unified_shared)
    target_compile_options(openxcvr_unified_link PRIVATE -Wall -Wextra -Werror -pedantic)
    add_test(NAME openxcvr_unified_link COMMAND openxcvr_unified_link)
    add_executable(openxcvr_unified_abi_version tests/abi_version.c)
    target_link_libraries(openxcvr_unified_abi_version PRIVATE openxcvr_unified_shared)
    target_compile_options(openxcvr_unified_abi_version PRIVATE -Wall -Wextra -Werror -pedantic)
    add_test(NAME openxcvr_unified_abi_version COMMAND openxcvr_unified_abi_version)
    add_executable(openxcvr_unified_identity tests/unified_identity.c)
    target_link_libraries(openxcvr_unified_identity PRIVATE openxcvr_unified_shared)
    target_compile_options(openxcvr_unified_identity PRIVATE -Wall -Wextra -Werror -pedantic -UNDEBUG)
    add_test(NAME openxcvr_unified_identity COMMAND openxcvr_unified_identity "${CMAKE_CURRENT_SOURCE_DIR}/../..")
    add_executable(openxcvr_unified_readings tests/unified_readings.c)
    target_link_libraries(openxcvr_unified_readings PRIVATE openxcvr_unified_shared)
    if(NOT WIN32)
        target_link_libraries(openxcvr_unified_readings PRIVATE m)
    endif()
    target_compile_options(openxcvr_unified_readings PRIVATE -Wall -Wextra -Werror -pedantic -UNDEBUG)
    add_test(NAME openxcvr_unified_readings COMMAND openxcvr_unified_readings "${CMAKE_CURRENT_SOURCE_DIR}/../..")
    add_executable(openxcvr_unified_health tests/unified_health.c)
    target_link_libraries(openxcvr_unified_health PRIVATE openxcvr_unified_shared)
    target_compile_options(openxcvr_unified_health PRIVATE -Wall -Wextra -Werror -pedantic -UNDEBUG)
    add_test(NAME openxcvr_unified_health COMMAND openxcvr_unified_health)
    add_executable(openxcvr_unified_parity tests/unified_parity.c)
    target_link_libraries(openxcvr_unified_parity PRIVATE openxcvr_unified_shared)
    target_compile_options(openxcvr_unified_parity PRIVATE -Wall -Wextra -Werror -pedantic -UNDEBUG)
    add_test(NAME openxcvr_unified_parity COMMAND openxcvr_unified_parity "${CMAKE_CURRENT_SOURCE_DIR}/../..")
    add_executable(openxcvr_unified_controls tests/unified_controls.c)
    target_link_libraries(openxcvr_unified_controls PRIVATE openxcvr_unified_shared)
    target_compile_options(openxcvr_unified_controls PRIVATE -Wall -Wextra -Werror -pedantic -UNDEBUG)
    add_test(NAME openxcvr_unified_controls COMMAND openxcvr_unified_controls "${CMAKE_CURRENT_SOURCE_DIR}/../..")
    add_executable(openxcvr_unified_steppers tests/unified_steppers.c)
    target_link_libraries(openxcvr_unified_steppers PRIVATE openxcvr_unified_shared)
    target_compile_options(openxcvr_unified_steppers PRIVATE -Wall -Wextra -Werror -pedantic -UNDEBUG)
    add_test(NAME openxcvr_unified_steppers COMMAND openxcvr_unified_steppers "${CMAKE_CURRENT_SOURCE_DIR}/../..")
    if(WIN32)
        set(unified_test_toolchain "${CMAKE_C_COMPILER_TARGET}")
        foreach(target openxcvr_unified_link openxcvr_unified_abi_version openxcvr_unified_identity
                       openxcvr_unified_readings openxcvr_unified_health openxcvr_unified_parity
                       openxcvr_unified_controls openxcvr_unified_steppers)
            set_property(TARGET ${target} PROPERTY MSVC_RUNTIME_LIBRARY MultiThreadedDLL)
        endforeach()
    elseif(APPLE AND OPENXCVR_RICH_RUST_TARGET)
        set(unified_configure_args "-DOPENXCVR_RICH_RUST_TARGET=${OPENXCVR_RICH_RUST_TARGET}")
        if(CMAKE_OSX_ARCHITECTURES)
            list(APPEND unified_configure_args "-DCMAKE_OSX_ARCHITECTURES=${CMAKE_OSX_ARCHITECTURES}")
        endif()
    endif()
    # The rich shared library does not exist yet when rich.cmake is still
    # creating it, so the combined export check stays in rich.cmake.
    if(NOT OPENXCVR_C_RICH)
        add_test(NAME openxcvr_unified_exports
            COMMAND ${Python3_EXECUTABLE} ${CMAKE_CURRENT_SOURCE_DIR}/tests/unified_exports.py
                "${CMAKE_CURRENT_SOURCE_DIR}/include/openxcvr/unified.h"
                $<TARGET_FILE:openxcvr_unified_shared>
                "${OPENXCVR_UNIFIED_CDYLIB}")
        add_test(NAME openxcvr_unified_configure_without_rich
            COMMAND ${Python3_EXECUTABLE} ${CMAKE_CURRENT_SOURCE_DIR}/tests/rich_configure_refusals.py
                --unified-only
                "${CMAKE_COMMAND}" "${CMAKE_CURRENT_SOURCE_DIR}" "${CMAKE_CURRENT_BINARY_DIR}"
                "${CMAKE_C_COMPILER}" ${unified_test_toolchain} ${unified_configure_args})
    endif()
    add_test(NAME openxcvr_unified_installed
        COMMAND ${Python3_EXECUTABLE} ${CMAKE_CURRENT_SOURCE_DIR}/tests/installed_unified.py
            "${CMAKE_CURRENT_BINARY_DIR}" "${CMAKE_CURRENT_SOURCE_DIR}" "${CMAKE_C_COMPILER}"
            "${OPENXCVR_C_RICH}" ${unified_test_toolchain})
endif()
message(STATUS "Unified library: ${OPENXCVR_RICH_RUST_TARGET}, profile ${rich_profile} (opt=${rich_opt}, debug=${rich_debug}), ${OPENXCVR_RICH_ARCHIVE}")
