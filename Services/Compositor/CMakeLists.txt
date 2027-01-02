set(SOURCES
    AnimatedImage.cpp
    BackdropBlur.cpp
    BackingStoreFactory.cpp
    BitmapExport.cpp
    CanvasHost.cpp
    CircularArc.cpp
    ColorSpaceSkia.cpp
    CompositorState.cpp
    ContextRasterTargets.cpp
    DisplayListRasterCache.cpp
    DrawnResources.cpp
    FontSkia.cpp
    GainMapSkia.cpp
    ConnectionFromClient.cpp
    ConnectionFromPresentation.cpp
    ConnectionFromWebContent.cpp
    OpenGLContext.cpp
    PaintingSurface.cpp
    PresentableSurface.cpp
    RenderClockConnection.cpp
    SkiaBackendContext.cpp
    SkiaPainter.cpp
    SkiaUtils.cpp
    VideoFrameSkia.cpp
    VideoFrameView.cpp
    VSyncScheduler.cpp
)

set(GENERATED_SOURCES
    CompositorControlClientEndpoint.h
    CompositorControlServerEndpoint.h
    CompositorPresentationClientEndpoint.h
    CompositorPresentationServerEndpoint.h
    CompositorWebContentClientEndpoint.h
    CompositorWebContentServerEndpoint.h
    RenderClockClientEndpoint.h
    RenderClockServerEndpoint.h
)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME compositor_core FEATURES allocator FFI_HEADER CompositorCoreRustFFI.h)
target_link_libraries(compositor_core INTERFACE LibCore LibGfx LibMediaCodecs)
# The copy of libgfx_rust in the archive calls HarfBuzz, which it leaves to its users to link.
target_link_libraries(compositor_core INTERFACE $<LINK_ONLY:harfbuzz>)
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME compositor_core)

add_library(compositorservice STATIC ${SOURCES} ${GENERATED_SOURCES})
ladybird_generated_sources(compositorservice)

add_executable(Compositor main.cpp)

if (LINUX OR ANDROID)
    target_sources(Compositor PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(Compositor PRIVATE SandboxMacOS.cpp)
endif()

target_include_directories(compositorservice PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(compositorservice PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(Compositor PRIVATE compositorservice LibCore LibGfx LibMain LibPlatformFeatures LibSandbox)
# ANGLE must precede Skia so macOS GLES symbols bind to ANGLE rather than the
# OpenGL framework pulled in by Skia.
target_link_libraries(compositorservice PRIVATE LibCore LibGfx LibImageDecoderClient LibIPC LibMediaCodecs LibCompositing compositor_core ${ANGLE_TARGETS} skia)
if (ANDROID)
    # The Choreographer times frames to the display.
    target_sources(compositorservice PRIVATE VSyncSchedulerAndroid.cpp)
    # The driver compiles WebGL's shaders on a thread of their own.
    target_sources(compositorservice PRIVATE OtherGLThread.cpp)
    # Shaders that the GPU compiled are kept from one run to the next, and from one build to the next that builds the same
    # Skia, which the files that vcpkg builds it from name.
    target_sources(compositorservice PRIVATE PersistentShaderCache.cpp)
    file(GLOB_RECURSE skia_port_files LIST_DIRECTORIES false "${LADYBIRD_SOURCE_DIR}/Meta/CMake/vcpkg/overlay-ports/skia/*")
    list(SORT skia_port_files)
    set(skia_port_file_hashes "")
    foreach(skia_port_file IN LISTS skia_port_files)
        file(SHA256 "${skia_port_file}" skia_port_file_hash)
        string(APPEND skia_port_file_hashes "${skia_port_file_hash}")
    endforeach()
    string(SHA256 skia_build_identity "${skia_port_file_hashes}")
    string(SUBSTRING "${skia_build_identity}" 0 16 skia_build_identity)
    set_property(SOURCE PersistentShaderCache.cpp APPEND PROPERTY COMPILE_DEFINITIONS "SKIA_BUILD_IDENTITY=0x${skia_build_identity}ULL")
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS ${skia_port_files})
    target_link_libraries(compositorservice PRIVATE android)
    # ANGLE's EGL and GLES functions have the names of the system's, which Skia links in too, and a program exports
    # what a library it links also defines. Exported, ANGLE's would stand in for the system's in the whole process,
    # and the system's driver would call ANGLE where it means to call itself.
    target_link_options(Compositor PRIVATE LINKER:--exclude-libs,libEGL_angle.a:libGLESv2_angle.a)
endif()

if (HAS_FONTCONFIG)
    target_link_libraries(compositorservice PRIVATE Fontconfig::Fontconfig)
    target_link_libraries(Compositor PRIVATE Fontconfig::Fontconfig)
endif()

if (HAS_DIRECTX)
    target_sources(compositorservice PRIVATE Direct3DCompletionFence.cpp SkiaDirect3DMemoryAllocator.cpp)
endif()

if (HAS_VULKAN)
    target_sources(compositorservice PRIVATE SkiaVulkanMemoryAllocator.cpp)
    target_link_libraries(compositorservice PRIVATE Vulkan::Vulkan GPUOpen::VulkanMemoryAllocator)
endif()

if (USE_VULKAN_DMABUF_IMAGES)
    target_sources(compositorservice PRIVATE VideoFrameSkiaVulkan.cpp)
endif()

if (HAS_DIRECTX)
    target_sources(compositorservice PRIVATE VideoFrameSkiaDirect3D.cpp)
endif()

if (APPLE)
    target_sources(compositorservice PRIVATE VideoFrameSkia.mm)
    target_link_libraries(compositorservice PUBLIC "-framework AVFoundation" "-framework CoreGraphics" "-framework CoreMedia" "-framework CoreVideo" "-framework IOSurface" "-framework QuartzCore")
endif()

if (WIN32)
    target_link_libraries(compositorservice PRIVATE LibThreading dxgi)
    ladybird_windows_bin(Compositor CONSOLE MANIFEST "${CMAKE_CURRENT_SOURCE_DIR}/ladybird-gpu.manifest")
endif()

set_target_properties(Compositor PROPERTIES OUTPUT_NAME ladybird-gpu)
ladybird_sign_helper_process(Compositor)
