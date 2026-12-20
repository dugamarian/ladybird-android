/*
 * Copyright (c) 2024-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>

#include "FFmpegHelpers.h"

#if defined(AK_OS_ANDROID)
#    include <dlfcn.h>
#    include <pthread.h>
#    include <stdarg.h>
#    include <stdio.h>
#endif

namespace FFMPEG_ABI_NAMESPACE {

#if defined(AK_OS_ANDROID)

static thread_local char s_codec_open_errors[1024];
static thread_local size_t s_codec_open_errors_length { 0 };

[[gnu::format(printf, 3, 0)]] static void record_codec_open_error(void* context, int level, char const* format, va_list arguments)
{
    if (level <= AV_LOG_WARNING && s_codec_open_errors_length + 1 < sizeof(s_codec_open_errors)) {
        va_list arguments_copy;
        va_copy(arguments_copy, arguments);
        auto available = sizeof(s_codec_open_errors) - s_codec_open_errors_length;
        auto written = vsnprintf(s_codec_open_errors + s_codec_open_errors_length, available, format, arguments_copy);
        va_end(arguments_copy);
        if (written > 0)
            s_codec_open_errors_length += min(static_cast<size_t>(written), available - 1);
    }
    av_log_default_callback(context, level, format, arguments);
}

// MediaCodec talks to the codecs' process over Binder, and since Android 15 gets its replies on the threads that serve
// Binder. Apps have them, but this process isn't started as an app's, so MediaCodec would wait for replies forever.
static void start_binder_thread_pool()
{
    auto* library = dlopen("libbinder_ndk.so", RTLD_NOW | RTLD_LOCAL);
    if (library == nullptr) {
        warnln("Could not load libbinder_ndk.so: {}", dlerror());
        return;
    }
    // The NDK doesn't declare these, as apps needn't call them.
    auto set_max_thread_count = reinterpret_cast<bool (*)(u32)>(dlsym(library, "ABinderProcess_setThreadPoolMaxThreadCount"));
    auto start_thread_pool = reinterpret_cast<void (*)()>(dlsym(library, "ABinderProcess_startThreadPool"));
    if (start_thread_pool == nullptr) {
        warnln("libbinder_ndk.so can't start Binder's threads");
        return;
    }
    if (set_max_thread_count != nullptr)
        set_max_thread_count(1);
    start_thread_pool();
}

char const* android_decoder_name(CodecID codec_id)
{
    switch (codec_id) {
    case CodecID::H264:
        return "h264_mediacodec";
    case CodecID::H265:
        return "hevc_mediacodec";
    case CodecID::VP9:
        return "vp9_mediacodec";
    case CodecID::AAC:
        return "aac_mediacodec";
    default:
        return nullptr;
    }
}

void prepare_to_open_codec(AVCodec const& codec)
{
    s_codec_open_errors_length = 0;
    if (!StringView { codec.name, strlen(codec.name) }.ends_with("_mediacodec"sv))
        return;

    static pthread_once_t once = PTHREAD_ONCE_INIT;
    pthread_once(&once, [] {
        av_log_set_callback(record_codec_open_error);
        start_binder_thread_pool();
    });
}

StringView codec_open_errors()
{
    return { s_codec_open_errors, s_codec_open_errors_length };
}

#endif

DecoderErrorOr<void> set_codec_initialization_data(FFmpegFunctions const& functions, AVCodecContext& codec_context, CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    if (codec_initialization_data.is_empty())
        return {};
    if (codec_initialization_data.size() > NumericLimits<int>::max())
        return DecoderError::corrupted("Codec initialization data is too large"sv);

    auto* parameters = functions.avcodec_parameters_alloc();
    if (!parameters)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg codec parameters"sv);
    ScopeGuard free_parameters = [&] { functions.avcodec_parameters_free(&parameters); };

    parameters->codec_type = ffmpeg_media_type_from_track_type(track_type_from_codec_id(codec_id));
    parameters->codec_id = functions.ffmpeg_codec_id(codec_id);
    parameters->extradata = static_cast<u8*>(functions.av_malloc(codec_initialization_data.size() + AV_INPUT_BUFFER_PADDING_SIZE));
    if (!parameters->extradata)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate codec initialization data buffer for FFmpeg codec"sv);
    parameters->extradata_size = static_cast<int>(codec_initialization_data.size());
    codec_initialization_data.copy_to({ parameters->extradata, codec_initialization_data.size() });
    memset(parameters->extradata + codec_initialization_data.size(), 0, AV_INPUT_BUFFER_PADDING_SIZE);

    if (functions.avcodec_parameters_to_context(&codec_context, parameters) < 0)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to apply codec initialization data to FFmpeg codec"sv);
    return {};
}

DecoderErrorOr<void> add_new_extradata_to_packet(FFmpegFunctions const& functions, AVPacket& packet, ReadonlyBytes new_extradata)
{
    auto* packet_extradata = functions.av_packet_new_side_data(&packet, AV_PKT_DATA_NEW_EXTRADATA, new_extradata.size());
    if (!packet_extradata)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg packet extradata"sv);
    new_extradata.copy_to({ packet_extradata, new_extradata.size() });
    return {};
}

CodingIndependentCodePoints coding_independent_code_points_of(FFmpegFunctions const& functions, AVCodecContext& codec_context, CodingIndependentCodePoints const& container_cicp)
{
    auto option = [&](char const* name) {
        i64 value = 0;
        VERIFY(functions.av_opt_get_int(&codec_context, name, 0, &value) == 0);
        return value;
    };
    auto color_primaries = color_primaries_from_code_point(option("color_primaries"));
    auto transfer_characteristics = transfer_characteristics_from_code_point(option("color_trc"));
    auto matrix_coefficients = matrix_coefficients_from_code_point(option("colorspace"));
    auto color_range = [&] {
        switch (option("color_range")) {
        case AVColorRange::AVCOL_RANGE_MPEG:
            return VideoFullRangeFlag::Studio;
        case AVColorRange::AVCOL_RANGE_JPEG:
            return VideoFullRangeFlag::Full;
        default:
            return VideoFullRangeFlag::Unspecified;
        }
    }();
    auto cicp = container_cicp;
    cicp.adopt_specified_values({ color_primaries, transfer_characteristics, matrix_coefficients, color_range });
    return cicp;
}

u32 audio_frame_plane_count_up_to(FFmpegFunctions const& functions, AVFrame& frame, u32 maximum_plane_count)
{
    // av_frame_get_plane_buffer() returns null for a plane index at or past the frame's plane count.
    auto has_plane = [&](u32 plane) { return functions.av_frame_get_plane_buffer(&frame, static_cast<int>(plane)) != nullptr; };
    if (maximum_plane_count == 0 || has_plane(maximum_plane_count - 1))
        return maximum_plane_count;
    u32 plane_count = 0;
    while (plane_count < maximum_plane_count && has_plane(plane_count))
        plane_count++;
    return plane_count;
}

}
