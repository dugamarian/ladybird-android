set(CMAKE_AUTOMOC OFF)
set(CMAKE_AUTORCC OFF)
set(CMAKE_AUTOUIC OFF)

set(SOURCES)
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

# The messages between the Hub and the UI, which both of them need.
add_library(hubipc STATIC ${SOURCES})
target_include_directories(hubipc PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(hubipc PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)
target_link_libraries(hubipc PRIVATE LibCore LibGfx LibHTTP LibIPC LibURL LibWebView)

set(SOURCES
    Application.cpp
    ConnectionFromUI.cpp
    Proxies.cpp
    View.cpp
    main.cpp
)

# The Android port's own sources, which every platform builds.
list(APPEND SOURCES
    ConnectionFromUIAndroid.cpp
    PlatformAuthenticatorInUI.cpp
    ViewAndroid.cpp
)

add_executable(Hub ${SOURCES})
add_dependencies(Hub hubipc)
target_include_directories(Hub PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(Hub PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)
target_link_libraries(Hub PRIVATE hubipc LibCore LibGfx LibHTTP LibIPC LibMain LibRequests LibThreading LibURL LibWebView)

if (WIN32)
    ladybird_windows_bin(Hub CONSOLE)
endif()

set_target_properties(Hub PROPERTIES OUTPUT_NAME ladybird-hub)
# The Hub listens for the Bluetooth advert of a phone that is the authenticator of a passkey ceremony.
ladybird_sign_helper_process(Hub ENTITLEMENTS com.apple.security.device.bluetooth)
