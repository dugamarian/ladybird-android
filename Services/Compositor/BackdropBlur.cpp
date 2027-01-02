/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Format.h>
#include <AK/Math.h>
#include <AK/StdLibExtras.h>
#include <Compositor/BackdropBlur.h>
#include <Compositor/PaintingSurface.h>
#include <core/SkCanvas.h>
#include <core/SkImage.h>
#include <core/SkPaint.h>
#include <core/SkSurface.h>
#include <effects/SkRuntimeEffect.h>
#include <gpu/ganesh/GrRecordingContext.h>
#include <gpu/ganesh/SkSurfaceGanesh.h>

namespace Compositor {

// A wider blur is done on a smaller picture, as Skia does it.
static constexpr float largest_sigma = 4;
static constexpr int largest_radius = 12;
// One sample between two pixels gives both of them.
static constexpr int most_samples_per_axis = largest_radius + 1;

// Each sample is the average of two pixels by two, and with its neighbors covers every pixel that it shrinks once.
static constexpr int most_shrinking_samples_per_axis = 8;
static constexpr int most_shrinking_per_pass = 2 * most_shrinking_samples_per_axis;

// A blur along both axes at once reads more pixels than one along each in turn, but takes a render pass less. Up to this
// many samples a render pass costs more.
static constexpr i64 most_samples_of_blur_along_both_axes = 1'000'000;

static SkRuntimeEffect& make_effect(char const* source)
{
    auto result = SkRuntimeEffect::MakeForShader(SkString(source));
    if (!result.effect)
        dbgln("Unable to compile a shader of the backdrop blur: {}", StringView { result.errorText.c_str(), result.errorText.size() });
    VERIFY(result.effect);
    return *result.effect.release();
}

// Averages the pixels of the source under each pixel drawn.
static SkRuntimeEffect& shrinking_effect()
{
    static auto& effect = make_effect(R"(
        uniform shader source;
        uniform colorFilter changed;
        uniform float4 source_rect;
        uniform float2 source_pixels_per_pixel;
        uniform int2 samples;

        half4 main(float2 position) {
            float2 stride = source_pixels_per_pixel / float2(samples);
            float2 start = source_rect.xy + floor(position) * source_pixels_per_pixel + 0.5 * stride;
            float4 sum = float4(0);
            for (int y = 0; y < 8; ++y) {
                if (y >= samples.y)
                    break;
                for (int x = 0; x < 8; ++x) {
                    if (x >= samples.x)
                        break;
                    float2 sampled = start + float2(float(x), float(y)) * stride;
                    sum += float4(changed.eval(source.eval(clamp(sampled, source_rect.xy + 0.5, source_rect.zw - 0.5))));
                }
            }
            return half4(sum / float(samples.x * samples.y));
        }
    )");
    return effect;
}

// Each sample is an offset in pixels and a weight.
static SkRuntimeEffect& blurring_effect()
{
    static auto& effect = make_effect(R"(
        uniform shader source;
        uniform float2 size;
        uniform int2 samples;
        uniform float2 samples_along_x[13];
        uniform float2 samples_along_y[13];

        half4 main(float2 position) {
            float4 sum = float4(0);
            for (int y = 0; y < 13; ++y) {
                if (y >= samples.y)
                    break;
                float4 sum_of_row = float4(0);
                for (int x = 0; x < 13; ++x) {
                    if (x >= samples.x)
                        break;
                    float2 sampled = position + float2(samples_along_x[x].x, samples_along_y[y].x);
                    float2 mirrored = size - abs(mod(sampled, 2 * size) - size);
                    sum_of_row += samples_along_x[x].y * float4(source.eval(clamp(mirrored, float2(0.5), size - 0.5)));
                }
                sum += samples_along_y[y].y * sum_of_row;
            }
            return half4(sum);
        }
    )");
    return effect;
}

static SkRuntimeEffect& enlarging_effect()
{
    static auto& effect = make_effect(R"(
        uniform shader source;
        uniform float2 size;
        uniform float2 origin;
        uniform float2 source_pixels_per_pixel;

        half4 main(float2 position) {
            return source.eval(clamp((position - origin) * source_pixels_per_pixel, float2(0.5), size - 0.5));
        }
    )");
    return effect;
}

// A picture at the top left of an image that can be larger.
struct Picture {
    sk_sp<SkImage> image;
    Gfx::IntSize size;
};

static sk_sp<SkShader> shader_of_image(SkImage const& image)
{
    return image.makeShader(SkTileMode::kClamp, SkTileMode::kClamp, SkSamplingOptions(SkFilterMode::kLinear));
}

static Picture draw_picture(SkSurface& like, Gfx::IntSize size, sk_sp<SkShader> shader)
{
    // OPTIMIZATION: Skia hands a texture that one frame is done with to the next one that wants the same size, so a
    //               backdrop that grows or shrinks bit by bit takes a few sizes only.
    auto with_room = [](int length) { return static_cast<int>(align_up_to(length, 32)); };
    auto info = like.imageInfo().makeWH(with_room(size.width()), with_room(size.height())).makeAlphaType(kPremul_SkAlphaType);
    auto* context = like.recordingContext();
    auto surface = context ? SkSurfaces::RenderTarget(context, skgpu::Budgeted::kYes, info, 0, kTopLeft_GrSurfaceOrigin, nullptr) : SkSurfaces::Raster(info);
    if (!surface)
        return {};
    SkPaint paint;
    paint.setBlendMode(SkBlendMode::kSrc);
    paint.setShader(move(shader));
    surface->getCanvas()->drawIRect(SkIRect::MakeWH(size.width(), size.height()), paint);
    return { surface->makeImageSnapshot(), size };
}

static Picture shrink(SkSurface& like, SkImage const& source, SkRect source_rect, Gfx::IntSize size, sk_sp<SkColorFilter> filter)
{
    auto pixels_per_pixel = SkV2 { source_rect.width() / static_cast<float>(size.width()), source_rect.height() / static_cast<float>(size.height()) };
    auto samples_along = [](float pixels) { return clamp(static_cast<int>(AK::ceil(pixels / 2 - 0.001f)), 1, most_shrinking_samples_per_axis); };
    SkRuntimeShaderBuilder builder { sk_ref_sp(&shrinking_effect()) };
    builder.child("source") = shader_of_image(source);
    builder.child("changed") = move(filter);
    builder.uniform("source_rect") = SkV4 { source_rect.left(), source_rect.top(), source_rect.right(), source_rect.bottom() };
    builder.uniform("source_pixels_per_pixel") = pixels_per_pixel;
    int const samples[] { samples_along(pixels_per_pixel.x), samples_along(pixels_per_pixel.y) };
    builder.uniform("samples").set(samples, 2);
    return draw_picture(like, size, builder.makeShader());
}

struct SamplesAlongAxis {
    int count { 1 };
    Array<SkV2, most_samples_per_axis> offsets_and_weights {};
};

static SamplesAlongAxis no_blur_along_axis()
{
    SamplesAlongAxis samples;
    samples.offsets_and_weights[0] = { 0, 1 };
    return samples;
}

static SamplesAlongAxis gaussian_samples(float sigma)
{
    // Less than this changes no color by as much as a level.
    if (sigma < 0.03f)
        return no_blur_along_axis();

    auto radius = clamp(static_cast<int>(AK::ceil(3 * sigma)), 1, largest_radius);
    auto weight_at = [&](int offset) { return AK::exp(-static_cast<float>(offset * offset) / (2 * sigma * sigma)); };
    float sum = 0;
    for (int offset = -radius; offset <= radius; ++offset)
        sum += weight_at(offset);

    SamplesAlongAxis samples { .count = radius + 1 };
    for (int i = 0; i <= radius; ++i) {
        auto offset = 2 * i - radius;
        auto weight = weight_at(offset);
        auto weight_of_next = offset < radius ? weight_at(offset + 1) : 0;
        auto weight_of_both = weight + weight_of_next;
        samples.offsets_and_weights[i] = { static_cast<float>(offset) + (weight_of_both > 0 ? weight_of_next / weight_of_both : 0), weight_of_both / sum };
    }
    return samples;
}

static Picture blur(SkSurface& like, Picture const& source, SamplesAlongAxis const& along_x, SamplesAlongAxis const& along_y)
{
    SkRuntimeShaderBuilder builder { sk_ref_sp(&blurring_effect()) };
    builder.child("source") = shader_of_image(*source.image);
    builder.uniform("size") = SkV2 { static_cast<float>(source.size.width()), static_cast<float>(source.size.height()) };
    int const samples[] { along_x.count, along_y.count };
    builder.uniform("samples").set(samples, 2);
    builder.uniform("samples_along_x").set(along_x.offsets_and_weights.data(), most_samples_per_axis);
    builder.uniform("samples_along_y").set(along_y.offsets_and_weights.data(), most_samples_per_axis);
    return draw_picture(like, source.size, builder.makeShader());
}

// The pixels of the small picture along one axis, and the part of the region that they cover.
struct Shrinking {
    float pixels_per_pixel { 1 };
    int first { 0 };
    int count { 0 };
    float sigma { 0 };

    float start() const { return static_cast<float>(first) * pixels_per_pixel; }
    float end() const { return static_cast<float>(first + count) * pixels_per_pixel; }
};

static Shrinking shrinking_along_axis(int length, int visible_start, int visible_end, float sigma)
{
    auto count = length;
    if (sigma > largest_sigma)
        count = clamp(static_cast<int>(AK::ceil(static_cast<float>(length) * largest_sigma / sigma)), 1, length);
    Shrinking shrinking { .pixels_per_pixel = static_cast<float>(length) / static_cast<float>(count), .count = count };
    shrinking.sigma = sigma / shrinking.pixels_per_pixel;
    // Averaging pixels together and filling in between them blur a little too.
    if (count < length)
        shrinking.sigma = AK::sqrt(shrinking.sigma * shrinking.sigma - 0.25f);

    // OPTIMIZATION: What is further from the visible part than the blur reaches does not show in it. The pixels of the
    //               small picture stay where they are in the region, so that nothing flickers as the visible part moves.
    auto reach = static_cast<int>(AK::ceil(3 * shrinking.sigma)) + 2;
    auto first = max(static_cast<int>(static_cast<float>(visible_start) / shrinking.pixels_per_pixel) - reach, 0);
    auto end = min(static_cast<int>(static_cast<float>(visible_end) / shrinking.pixels_per_pixel) + reach, count);
    if (first < end) {
        shrinking.first = first;
        shrinking.count = end - first;
    }
    return shrinking;
}

sk_sp<SkShader> blurred_region_of_surface(Gfx::PaintingSurface const& surface, Gfx::IntRect region, Gfx::IntRect visible, Gfx::FloatSize sigma, sk_sp<SkColorFilter> filter_before_blur)
{
    region.intersect(surface.rect());
    visible.intersect(region);
    if (visible.is_empty())
        return nullptr;

    auto along_x = shrinking_along_axis(region.width(), visible.left() - region.left(), visible.right() - region.left(), sigma.width());
    auto along_y = shrinking_along_axis(region.height(), visible.top() - region.top(), visible.bottom() - region.top(), sigma.height());
    auto blurred_rect = SkRect::MakeLTRB(along_x.start(), along_y.start(), along_x.end(), along_y.end()).makeOffset(region.x(), region.y());
    Gfx::IntSize const size { along_x.count, along_y.count };

    auto& sk_surface = surface.sk_surface();
    Gfx::IntPoint origin_of_image;
    auto image = surface.sk_image_to_draw_at_once(region, origin_of_image);
    if (!image)
        return nullptr;

    // One pass takes up to 16 pixels by 16 together. What is to shrink by more goes through a picture that a second
    // pass shrinks by a whole number.
    auto rest_of_shrinking = [](Shrinking const& shrinking) { return max(static_cast<int>(AK::ceil(shrinking.pixels_per_pixel / most_shrinking_per_pass - 0.001f)), 1); };
    Gfx::IntSize const rest { rest_of_shrinking(along_x), rest_of_shrinking(along_y) };
    auto picture = shrink(sk_surface, *image, blurred_rect.makeOffset(-origin_of_image.x(), -origin_of_image.y()),
        { size.width() * rest.width(), size.height() * rest.height() }, move(filter_before_blur));
    image = nullptr;
    while (picture.image && picture.size != size) {
        Gfx::IntSize next_size { max(size.width(), static_cast<int>(ceil_div(picture.size.width(), most_shrinking_per_pass))), max(size.height(), static_cast<int>(ceil_div(picture.size.height(), most_shrinking_per_pass))) };
        picture = shrink(sk_surface, *picture.image, SkRect::MakeWH(picture.size.width(), picture.size.height()), next_size, nullptr);
    }

    auto samples_along_x = gaussian_samples(along_x.sigma);
    auto samples_along_y = gaussian_samples(along_y.sigma);
    bool blurs_along_both_axes = samples_along_x.count > 1 && samples_along_y.count > 1;
    if (blurs_along_both_axes && static_cast<i64>(size.width()) * size.height() * samples_along_x.count * samples_along_y.count > most_samples_of_blur_along_both_axes) {
        if (picture.image)
            picture = blur(sk_surface, picture, samples_along_x, no_blur_along_axis());
        samples_along_x = no_blur_along_axis();
    }
    if (picture.image)
        picture = blur(sk_surface, picture, samples_along_x, samples_along_y);
    if (!picture.image)
        return nullptr;

    SkRuntimeShaderBuilder builder { sk_ref_sp(&enlarging_effect()) };
    builder.child("source") = shader_of_image(*picture.image);
    builder.uniform("size") = SkV2 { static_cast<float>(size.width()), static_cast<float>(size.height()) };
    builder.uniform("origin") = SkV2 { blurred_rect.left(), blurred_rect.top() };
    builder.uniform("source_pixels_per_pixel") = SkV2 { 1 / along_x.pixels_per_pixel, 1 / along_y.pixels_per_pixel };
    return builder.makeShader();
}

}
