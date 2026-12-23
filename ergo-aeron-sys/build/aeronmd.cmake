# Included by CMake after Aeron's `project()` (CMAKE_PROJECT_INCLUDE). Compiles Aeron's own
# aeronmd.c into libaeron_driver_static.a with `main` renamed, so a Rust binary can run the stock
# driver program without a C compiler or the aeronmd executable. The archive member is linked
# only by a program that calls `aeronmd_main`.
if (CMAKE_CURRENT_SOURCE_DIR STREQUAL CMAKE_SOURCE_DIR)
    function(ergo_aeron_add_aeronmd)
        if (TARGET aeron_driver_static)
            set(aeronmd_c "${CMAKE_SOURCE_DIR}/aeron-driver/src/main/c/aeronmd.c")
            target_sources(aeron_driver_static PRIVATE "${aeronmd_c}")
            set_source_files_properties("${aeronmd_c}"
                TARGET_DIRECTORY aeron_driver_static
                PROPERTIES COMPILE_DEFINITIONS "main=aeronmd_main")
            if (MSVC)
                # Otherwise the header imports getopt's variables from a DLL, and every link warns (LNK4217).
                set_property(SOURCE "${aeronmd_c}" TARGET_DIRECTORY aeron_driver_static
                    APPEND PROPERTY COMPILE_DEFINITIONS AERON_DLL_EXPORTS)
            endif ()
        endif ()
    endfunction()
    # The driver target is defined in a subdirectory, after this file runs.
    cmake_language(DEFER CALL ergo_aeron_add_aeronmd)
endif ()
