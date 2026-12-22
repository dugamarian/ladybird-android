/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/Format.h>
#include <AK/QuickSort.h>
#include <CameraServer/CameraBackend.h>
#include <AK/Mutex.h>
#include <AK/ScopeGuard.h>

#include <camera/NdkCameraCaptureSession.h>
#include <camera/NdkCameraDevice.h>
#include <camera/NdkCameraError.h>
#include <camera/NdkCameraManager.h>
#include <camera/NdkCameraMetadata.h>
#include <camera/NdkCameraMetadataTags.h>
#include <camera/NdkCaptureRequest.h>
#include <dlfcn.h>
#include <libyuv/convert.h>
#include <libyuv/rotate.h>
#include <media/NdkImage.h>
#include <media/NdkImageReader.h>
#include <pthread.h>
#include <time.h>

namespace CameraServer {

namespace {

// The camera service answers over Binder, on threads that serve Binder. Apps have them, but this process isn't started as
// an app's, so the camera's callbacks would never come.
void start_binder_thread_pool()
{
    static pthread_once_t once = PTHREAD_ONCE_INIT;
    pthread_once(&once, [] {
        auto* library = dlopen("libbinder_ndk.so", RTLD_NOW | RTLD_LOCAL);
        if (!library) {
            warnln("Could not load libbinder_ndk.so: {}", dlerror());
            return;
        }
        // The NDK doesn't declare these, as apps needn't call them.
        auto set_max_thread_count = reinterpret_cast<bool (*)(u32)>(dlsym(library, "ABinderProcess_setThreadPoolMaxThreadCount"));
        auto start_thread_pool = reinterpret_cast<void (*)()>(dlsym(library, "ABinderProcess_startThreadPool"));
        if (!start_thread_pool)
            return;
        if (set_max_thread_count)
            set_max_thread_count(1);
        start_thread_pool();
    });
}

struct CameraDescription {
    ByteString id;
    acamera_metadata_enum_android_lens_facing_t facing { ACAMERA_LENS_FACING_EXTERNAL };
    i32 sensor_orientation { 0 };
    Vector<std::pair<i32, i32>> sizes;
    Vector<std::pair<i32, i32>> frame_rate_ranges;
};

ByteString dom_device_id_for(ByteString const& camera_id)
{
    return ByteString::formatted("android:{}", camera_id);
}

ErrorOr<CameraDescription> describe(ACameraManager* manager, char const* camera_id)
{
    ACameraMetadata* metadata = nullptr;
    if (ACameraManager_getCameraCharacteristics(manager, camera_id, &metadata) != ACAMERA_OK)
        return Error::from_string_literal("Could not read what the camera can do");

    CameraDescription description;
    description.id = camera_id;
    ACameraMetadata_const_entry entry {};
    if (ACameraMetadata_getConstEntry(metadata, ACAMERA_LENS_FACING, &entry) == ACAMERA_OK && entry.count > 0)
        description.facing = static_cast<acamera_metadata_enum_android_lens_facing_t>(entry.data.u8[0]);
    if (ACameraMetadata_getConstEntry(metadata, ACAMERA_SENSOR_ORIENTATION, &entry) == ACAMERA_OK && entry.count > 0)
        description.sensor_orientation = entry.data.i32[0];
    if (ACameraMetadata_getConstEntry(metadata, ACAMERA_SCALER_AVAILABLE_STREAM_CONFIGURATIONS, &entry) == ACAMERA_OK) {
        // Format, width, height and whether it's an input, for each.
        for (u32 i = 0; i + 3 < entry.count; i += 4) {
            if (entry.data.i32[i] != AIMAGE_FORMAT_YUV_420_888 || entry.data.i32[i + 3] != 0)
                continue;
            auto width = entry.data.i32[i + 1];
            auto height = entry.data.i32[i + 2];
            if (width > 0 && height > 0 && static_cast<u32>(width) <= Camera::MAXIMUM_PICTURE_DIMENSION && static_cast<u32>(height) <= Camera::MAXIMUM_PICTURE_DIMENSION)
                description.sizes.append({ width, height });
        }
    }
    if (ACameraMetadata_getConstEntry(metadata, ACAMERA_CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES, &entry) == ACAMERA_OK) {
        for (u32 i = 0; i + 1 < entry.count; i += 2)
            description.frame_rate_ranges.append({ entry.data.i32[i], entry.data.i32[i + 1] });
    }
    ACameraMetadata_free(metadata);
    if (description.sizes.is_empty())
        return Error::from_string_literal("The camera gives no pictures that can be read");
    return description;
}

// The smallest size that holds the request, as cameras crop and scale to give it; else the largest.
std::pair<i32, i32> choose_size(CameraDescription const& description, u32 width, u32 height)
{
    auto sizes = description.sizes;
    quick_sort(sizes, [](auto const& a, auto const& b) { return static_cast<i64>(a.first) * a.second < static_cast<i64>(b.first) * b.second; });
    for (auto const& size : sizes) {
        if (static_cast<u32>(size.first) >= width && static_cast<u32>(size.second) >= height)
            return size;
    }
    return sizes.last();
}

// A range that reaches the rate, as narrow as there is, so that the picture isn't darker for a lower rate than asked for.
Optional<std::pair<i32, i32>> choose_frame_rate_range(CameraDescription const& description, u32 frame_rate)
{
    Optional<std::pair<i32, i32>> best;
    for (auto const& range : description.frame_rate_ranges) {
        if (static_cast<u32>(range.second) < frame_rate)
            continue;
        if (!best.has_value() || range.second < best->second || (range.second == best->second && range.first > best->first))
            best = range;
    }
    return best;
}

class AndroidCameraStream final : public CameraStream {
public:
    static ErrorOr<NonnullOwnPtr<AndroidCameraStream>> open(ACameraManager* manager, CameraDescription const& description, Camera::StreamRequest request, NonnullRefPtr<CameraStreamListener> listener)
    {
        auto stream = adopt_own(*new AndroidCameraStream(move(listener)));
        TRY(stream->start(manager, description, request));
        return stream;
    }

    virtual ~AndroidCameraStream() override
    {
        {
            MutexLocker locker(m_mutex);
            m_is_closed = true;
        }
        if (m_session) {
            ACameraCaptureSession_stopRepeating(m_session);
            ACameraCaptureSession_close(m_session);
        }
        if (m_request)
            ACaptureRequest_free(m_request);
        if (m_target)
            ACameraOutputTarget_free(m_target);
        if (m_outputs)
            ACaptureSessionOutputContainer_free(m_outputs);
        if (m_output)
            ACaptureSessionOutput_free(m_output);
        if (m_device)
            ACameraDevice_close(m_device);
        if (m_reader)
            AImageReader_delete(m_reader);
    }

private:
    explicit AndroidCameraStream(NonnullRefPtr<CameraStreamListener> listener)
        : m_listener(move(listener))
    {
    }

    ErrorOr<void> start(ACameraManager* manager, CameraDescription const& description, Camera::StreamRequest request)
    {
        auto [width, height] = choose_size(description, request.width ? request.width : DEFAULT_WIDTH, request.height ? request.height : DEFAULT_HEIGHT);
        m_width = width;
        m_height = height;
        // Phones hold their cameras turned against the screen. Turn the picture as for a phone held upright.
        // FIXME: Follow the way the phone is turned, which the app knows.
        m_rotation = description.sensor_orientation % 360;
        auto frame_rate = request.frame_rate ? request.frame_rate : DEFAULT_FRAME_RATE;
        auto frame_rate_range = choose_frame_rate_range(description, frame_rate);

        m_device_callbacks.context = this;
        m_device_callbacks.onDisconnected = [](void* context, ACameraDevice*) { static_cast<AndroidCameraStream*>(context)->end(); };
        m_device_callbacks.onError = [](void* context, ACameraDevice*, int error) {
            warnln("The camera failed: {}", error);
            static_cast<AndroidCameraStream*>(context)->end();
        };
        if (auto result = ACameraManager_openCamera(manager, description.id.characters(), &m_device_callbacks, &m_device); result != ACAMERA_OK) {
            m_device = nullptr;
            if (result == ACAMERA_ERROR_PERMISSION_DENIED)
                return Error::from_string_literal("Ladybird isn't allowed to use the camera");
            return Error::from_string_literal("Could not open the camera");
        }

        if (AImageReader_new(width, height, AIMAGE_FORMAT_YUV_420_888, MAXIMUM_IMAGES, &m_reader) != AMEDIA_OK) {
            m_reader = nullptr;
            return Error::from_string_literal("Could not read pictures from the camera");
        }
        m_image_listener.context = this;
        m_image_listener.onImageAvailable = [](void* context, AImageReader* reader) { static_cast<AndroidCameraStream*>(context)->image_available(reader); };
        AImageReader_setImageListener(m_reader, &m_image_listener);
        ANativeWindow* window = nullptr;
        AImageReader_getWindow(m_reader, &window);

        ACaptureSessionOutputContainer_create(&m_outputs);
        ACaptureSessionOutput_create(window, &m_output);
        ACaptureSessionOutputContainer_add(m_outputs, m_output);
        ACameraOutputTarget_create(window, &m_target);
        if (ACameraDevice_createCaptureRequest(m_device, TEMPLATE_RECORD, &m_request) != ACAMERA_OK) {
            m_request = nullptr;
            return Error::from_string_literal("Could not ask the camera for pictures");
        }
        ACaptureRequest_addTarget(m_request, m_target);
        if (frame_rate_range.has_value()) {
            i32 range[] = { frame_rate_range->first, frame_rate_range->second };
            ACaptureRequest_setEntry_i32(m_request, ACAMERA_CONTROL_AE_TARGET_FPS_RANGE, 2, range);
            frame_rate = static_cast<u32>(frame_rate_range->second);
        }

        m_session_callbacks.context = this;
        m_session_callbacks.onClosed = [](void*, ACameraCaptureSession*) {};
        m_session_callbacks.onReady = [](void*, ACameraCaptureSession*) {};
        m_session_callbacks.onActive = [](void*, ACameraCaptureSession*) {};
        if (ACameraDevice_createCaptureSession(m_device, m_outputs, &m_session_callbacks, &m_session) != ACAMERA_OK) {
            m_session = nullptr;
            return Error::from_string_literal("Could not start the camera");
        }

        auto turned = m_rotation == 90 || m_rotation == 270;
        m_listener->format_decided(turned ? m_height : m_width, turned ? m_width : m_height, frame_rate);
        if (ACameraCaptureSession_setRepeatingRequest(m_session, nullptr, 1, &m_request, nullptr) != ACAMERA_OK)
            return Error::from_string_literal("Could not start the camera");
        return {};
    }

    void end()
    {
        MutexLocker locker(m_mutex);
        if (m_is_closed || m_did_end)
            return;
        m_did_end = true;
        m_listener->ended();
    }

    // On a thread of the image reader's.
    void image_available(AImageReader* reader)
    {
        AImage* image = nullptr;
        if (AImageReader_acquireLatestImage(reader, &image) != AMEDIA_OK || !image)
            return;
        ScopeGuard delete_image = [&] { AImage_delete(image); };

        MutexLocker locker(m_mutex);
        if (m_is_closed || m_did_end)
            return;

        u8* planes[3] {};
        int lengths[3] {};
        i32 row_strides[3] {};
        i32 pixel_strides[3] {};
        for (int plane = 0; plane < 3; ++plane) {
            if (AImage_getPlaneData(image, plane, &planes[plane], &lengths[plane]) != AMEDIA_OK
                || AImage_getPlaneRowStride(image, plane, &row_strides[plane]) != AMEDIA_OK
                || AImage_getPlanePixelStride(image, plane, &pixel_strides[plane]) != AMEDIA_OK)
                return;
        }
        i64 timestamp_ns = 0;
        AImage_getTimestamp(image, &timestamp_ns);

        auto chroma_width = (m_width + 1) / 2;
        auto chroma_height = (m_height + 1) / 2;
        auto size = i420_size(m_width, m_height);
        if (m_upright.size() != size && (m_upright.try_resize(size).is_error() || m_converted.try_resize(size).is_error()))
            return;

        // Android's YUV 4:2:0 has chroma planar or interleaved, as each camera likes, which this turns into I420.
        auto* y = m_converted.data();
        auto* u = y + static_cast<size_t>(m_width) * m_height;
        auto* v = u + static_cast<size_t>(chroma_width) * chroma_height;
        libyuv::Android420ToI420(planes[0], row_strides[0], planes[1], row_strides[1], planes[2], row_strides[2], pixel_strides[1],
            y, m_width, u, chroma_width, v, chroma_width, m_width, m_height);

        auto turned = m_rotation == 90 || m_rotation == 270;
        u32 out_width = turned ? m_height : m_width;
        u32 out_height = turned ? m_width : m_height;
        auto out_chroma_width = (out_width + 1) / 2;
        auto out_chroma_height = (out_height + 1) / 2;
        auto* out_y = m_upright.data();
        auto* out_u = out_y + static_cast<size_t>(out_width) * out_height;
        auto* out_v = out_u + static_cast<size_t>(out_chroma_width) * out_chroma_height;
        libyuv::I420Rotate(y, m_width, u, chroma_width, v, chroma_width,
            out_y, out_width, out_u, out_chroma_width, out_v, out_chroma_width,
            m_width, m_height, static_cast<libyuv::RotationMode>(m_rotation));

        RawFrame frame {
            .format = PixelFormat::I420,
            .width = out_width,
            .height = out_height,
            .data = m_upright.bytes(),
            .bytes_per_row = out_width,
            .captured_at = captured_at(timestamp_ns),
        };
        m_listener->frame_arrived(frame);
    }

    // A picture's timestamp is on CLOCK_BOOTTIME where the camera says its timestamps are realtime, and on a clock of
    // the camera's own otherwise. One that isn't of the last second on the boot clock is taken to be of the camera's
    // clock, and the picture to have just arrived.
    static MonotonicTime captured_at(i64 timestamp_ns)
    {
        auto now = MonotonicTime::now();
        timespec boot_time {};
        if (clock_gettime(CLOCK_BOOTTIME, &boot_time) != 0)
            return now;
        auto age_ns = static_cast<i64>(boot_time.tv_sec) * 1'000'000'000 + boot_time.tv_nsec - timestamp_ns;
        if (age_ns < 0 || age_ns > 1'000'000'000)
            return now;
        return now - AK::Duration::from_nanoseconds(age_ns);
    }

    static constexpr i32 MAXIMUM_IMAGES = 4;

    NonnullRefPtr<CameraStreamListener> m_listener;
    Mutex m_mutex;
    bool m_is_closed { false };
    bool m_did_end { false };

    i32 m_width { 0 };
    i32 m_height { 0 };
    i32 m_rotation { 0 };
    ByteBuffer m_converted;
    ByteBuffer m_upright;

    ACameraDevice_StateCallbacks m_device_callbacks {};
    ACameraCaptureSession_stateCallbacks m_session_callbacks {};
    AImageReader_ImageListener m_image_listener {};
    ACameraDevice* m_device { nullptr };
    AImageReader* m_reader { nullptr };
    ACaptureSessionOutputContainer* m_outputs { nullptr };
    ACaptureSessionOutput* m_output { nullptr };
    ACameraOutputTarget* m_target { nullptr };
    ACaptureRequest* m_request { nullptr };
    ACameraCaptureSession* m_session { nullptr };
};

class AndroidCameraBackend final : public CameraBackend {
public:
    AndroidCameraBackend()
    {
        start_binder_thread_pool();
        m_manager = ACameraManager_create();
    }

    virtual ~AndroidCameraBackend() override
    {
        if (m_manager)
            ACameraManager_delete(m_manager);
    }

    virtual void watch_devices(Function<void(Vector<Camera::DeviceInfo>)> on_device_list) override
    {
        // FIXME: Report cameras that are plugged in or out, which ACameraManager tells of on a thread of its own.
        on_device_list(devices());
    }

    virtual ErrorOr<NonnullOwnPtr<CameraStream>> open(ByteString const& device_id, Camera::StreamRequest request, NonnullRefPtr<CameraStreamListener> listener) override
    {
        auto descriptions = TRY(describe_all());
        if (descriptions.is_empty())
            return Error::from_string_literal("This device has no camera");
        auto const* chosen = &descriptions[default_index(descriptions)];
        for (auto const& description : descriptions) {
            if (dom_device_id_for(description.id) == device_id)
                chosen = &description;
        }
        auto stream = TRY(AndroidCameraStream::open(m_manager, *chosen, request, move(listener)));
        return NonnullOwnPtr<CameraStream>(move(stream));
    }

private:
    ErrorOr<Vector<CameraDescription>> describe_all()
    {
        if (!m_manager)
            return Error::from_string_literal("The camera service isn't there");
        ACameraIdList* ids = nullptr;
        if (ACameraManager_getCameraIdList(m_manager, &ids) != ACAMERA_OK || !ids)
            return Error::from_string_literal("Could not list the cameras");
        Vector<CameraDescription> descriptions;
        for (int i = 0; i < ids->numCameras; ++i) {
            if (auto description = describe(m_manager, ids->cameraIds[i]); !description.is_error())
                descriptions.append(description.release_value());
        }
        ACameraManager_deleteCameraIdList(ids);
        return descriptions;
    }

    // The front camera, as pages mostly want the camera for calls.
    static size_t default_index(Vector<CameraDescription> const& descriptions)
    {
        for (size_t i = 0; i < descriptions.size(); ++i) {
            if (descriptions[i].facing == ACAMERA_LENS_FACING_FRONT)
                return i;
        }
        return 0;
    }

    Vector<Camera::DeviceInfo> devices()
    {
        auto descriptions = describe_all();
        if (descriptions.is_error())
            return {};
        Vector<Camera::DeviceInfo> devices;
        auto default_camera = default_index(descriptions.value());
        size_t front = 0;
        size_t back = 0;
        size_t external = 0;
        for (size_t i = 0; i < descriptions.value().size(); ++i) {
            auto const& description = descriptions.value()[i];
            auto label = [&] {
                switch (description.facing) {
                case ACAMERA_LENS_FACING_FRONT:
                    return ++front == 1 ? ByteString("Front camera") : ByteString::formatted("Front camera {}", front);
                case ACAMERA_LENS_FACING_BACK:
                    return ++back == 1 ? ByteString("Back camera") : ByteString::formatted("Back camera {}", back);
                default:
                    return ++external == 1 ? ByteString("External camera") : ByteString::formatted("External camera {}", external);
                }
            }();
            auto id = dom_device_id_for(description.id);
            devices.append({ .dom_device_id = id, .label = move(label), .group_id = id, .is_default = i == default_camera });
        }
        return devices;
    }

    ACameraManager* m_manager { nullptr };
};

}

NonnullOwnPtr<CameraBackend> create_platform_camera_backend()
{
    return make<AndroidCameraBackend>();
}

}
