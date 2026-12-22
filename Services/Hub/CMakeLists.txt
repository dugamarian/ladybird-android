set(CMAKE_AUTOMOC OFF)
set(CMAKE_AUTORCC OFF)
set(CMAKE_AUTOUIC OFF)

set(SOURCES LaunchArguments.cpp)
compile_ipc(HubClient.ipc HubClientEndpoint.h)
compile_ipc(HubServer.ipc HubServerEndpoint.h)

# What the Android port added: a HubClient that does nothing for each message, for the UIs to override what they handle.
add_custom_command(
    OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/HubClientDefaults.h"
    COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/generate_hub_client_defaults.py"
        "${CMAKE_CURRENT_BINARY_DIR}/HubClientEndpoint.h" "${CMAKE_CURRENT_BINARY_DIR}/HubClientDefaults.h"
    DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/generate_hub_client_defaults.py" "${CMAKE_CURRENT_BINARY_DIR}/HubClientEndpoint.h"
    VERBATIM
)
list(APPEND SOURCES "${CMAKE_CURRENT_BINARY_DIR}/HubClientDefaults.h")

# Launch arguments and messages shared by the Hub and the UI.
add_library(hubipc STATIC ${SOURCES})
target_include_directories(hubipc PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(hubipc PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)
target_link_libraries(hubipc PRIVATE LibCore LibGfx LibHTTP LibIPC LibURL LibWebView)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME hub_service FEATURES allocator FFI_HEADERS HubRustFFI.h HubArguments.h HubReplies.h)
# The copy of libgfx_rust in the archive calls HarfBuzz, which it leaves to its users to link.
target_link_libraries(hub_service INTERFACE $<LINK_ONLY:harfbuzz>)
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME hub_service)

set(SOURCES
    Application.cpp
    ConnectionFromUI.cpp
    Operations.cpp
    Proxies.cpp
    View.cpp
    main.cpp
)

# The Android port's own sources, which every platform builds. Operations.cpp includes OperationsAndroid.cpp.
list(APPEND SOURCES
    PlatformAuthenticatorInUI.cpp
    ViewAndroid.cpp
)

add_executable(Hub ${SOURCES})
add_dependencies(Hub hubipc)
target_include_directories(Hub PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(Hub PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)
target_link_libraries(Hub PRIVATE hub_service hubipc LibCore LibGfx LibHTTP LibIPC LibMain LibRequests LibURL LibWebView)

if (WIN32)
    ladybird_windows_bin(Hub CONSOLE)
    target_link_libraries(Hub PRIVATE LibSandbox)
endif()

set_target_properties(Hub PROPERTIES OUTPUT_NAME ladybird-hub)
# The Hub listens for the Bluetooth advert of a phone that is the authenticator of a passkey ceremony.
ladybird_sign_helper_process(Hub ENTITLEMENTS com.apple.security.device.bluetooth)
