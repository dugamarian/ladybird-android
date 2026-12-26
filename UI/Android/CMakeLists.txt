add_library(ladybird SHARED
    src/main/cpp/ALooperEventLoopImplementation.cpp
    src/main/cpp/HardwareBufferReader.cpp
    src/main/cpp/HubConnection.cpp
    src/main/cpp/JNIHelpers.cpp
    src/main/cpp/LadybirdActivity.cpp
    src/main/cpp/RemoteViewAndroid.cpp
    src/main/cpp/SurfaceControlPresenter.cpp
    src/main/cpp/SurfacePresenter.cpp
    src/main/cpp/TimerExecutorService.cpp
    src/main/cpp/TimesOfShownFrames.cpp
    src/main/cpp/WebViewImplementationNativeJNI.cpp
)
target_link_libraries(ladybird PRIVATE LibFileSystem jnigraphics android EGL GLESv3 sync)

# The launcher that isolated processes load, which needs nothing of Ladybird.
add_library(ladybird_launcher SHARED src/main/cpp/IsolatedLauncher.cpp)
target_link_libraries(ladybird_launcher PRIVATE log)

include(../cmake/AndroidExtras.cmake)
create_ladybird_bundle(ladybird)
