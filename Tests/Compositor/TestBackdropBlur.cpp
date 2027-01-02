/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/Vector.h>
#include <Compositor/BackdropBlur.h>
#include <Compositor/PaintingSurface.h>
#include <LibGfx/Bitmap.h>
#include <LibTest/TestCase.h>

#include <core/SkCanvas.h>
#include <core/SkPaint.h>

static constexpr Gfx::IntSize surface_size { 260, 220 };

static NonnullRefPtr<Gfx::Bitmap> make_picture()
{
    auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, surface_size));
    for (int y = 0; y < bitmap->height(); ++y) {
        for (int x = 0; x < bitmap->width(); ++x) {
            bool is_in_box = (x / 23 + y / 17) % 2 == 0;
            bitmap->set_pixel(x, y, Gfx::Color(is_in_box ? 230 : 20, (x * 255) / bitmap->width(), (y * 7) % 256));
        }
    }
    return bitmap;
}

static Vector<float> weights_of_gaussian(float sigma, int length, int position)
{
    Vector<float> weights;
    weights.resize(length);
    auto reach = static_cast<int>(AK::ceil(4 * sigma));
    float sum = 0;
    for (int offset = -reach; offset <= reach; ++offset) {
        // The mirror image of the region repeats at twice its length.
        auto mirrored = (position + offset) % (2 * length);
        if (mirrored < 0)
            mirrored += 2 * length;
        if (mirrored >= length)
            mirrored = 2 * length - 1 - mirrored;
        auto weight = AK::exp(-static_cast<float>(offset * offset) / (2 * sigma * sigma));
        weights[mirrored] += weight;
        sum += weight;
    }
    for (auto& weight : weights)
        weight /= sum;
    return weights;
}

static Array<float, 3> exactly_blurred(Gfx::Bitmap const& picture, Gfx::IntRect region, float sigma, Gfx::IntPoint position)
{
    auto along_x = weights_of_gaussian(sigma, region.width(), position.x() - region.x());
    auto along_y = weights_of_gaussian(sigma, region.height(), position.y() - region.y());
    Array<float, 3> sum {};
    for (int y = 0; y < region.height(); ++y) {
        for (int x = 0; x < region.width(); ++x) {
            auto weight = along_x[x] * along_y[y];
            auto color = picture.get_pixel(region.x() + x, region.y() + y);
            sum[0] += weight * color.red();
            sum[1] += weight * color.green();
            sum[2] += weight * color.blue();
        }
    }
    return sum;
}

static void expect_blur_of_region(Gfx::IntRect region, Gfx::IntRect visible, float sigma, float most_difference, bool swaps_red_and_blue = false)
{
    auto picture = make_picture();
    auto shown = MUST(picture->clone());
    auto surface = Gfx::PaintingSurface::wrap_bitmap(*shown);

    sk_sp<SkColorFilter> filter;
    if (swaps_red_and_blue) {
        float const matrix[20] { 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0 };
        filter = SkColorFilters::Matrix(matrix);
    }
    auto shader = Compositor::blurred_region_of_surface(*surface, region, visible, { sigma, sigma }, move(filter));
    EXPECT(shader);
    if (!shader)
        return;
    // The shader has the colors that the surface had when it was made.
    surface->canvas().clear(SK_ColorGREEN);
    SkPaint paint;
    paint.setShader(move(shader));
    surface->canvas().drawIRect(SkIRect::MakeXYWH(visible.x(), visible.y(), visible.width(), visible.height()), paint);

    float largest_difference = 0;
    for (int y = visible.top(); y < visible.bottom(); y += 9) {
        for (int x = visible.left(); x < visible.right(); x += 11) {
            auto expected = exactly_blurred(*picture, region, sigma, { x, y });
            if (swaps_red_and_blue)
                swap(expected[0], expected[2]);
            auto color = shown->get_pixel(x, y);
            EXPECT_EQ(color.alpha(), 255);
            largest_difference = max(largest_difference, AK::abs(expected[0] - color.red()));
            largest_difference = max(largest_difference, AK::abs(expected[1] - color.green()));
            largest_difference = max(largest_difference, AK::abs(expected[2] - color.blue()));
        }
    }
    if (largest_difference > most_difference)
        FAIL(MUST(String::formatted("A blur by {} of {} is off by {} levels", sigma, region, largest_difference)));
}

TEST_CASE(blurs_region_as_if_mirrored_at_its_edges)
{
    Gfx::IntRect const region { 30, 20, 190, 150 };
    expect_blur_of_region(region, region, 2, 3);
    expect_blur_of_region(region, region, 4, 3);
    expect_blur_of_region(region, region, 10, 3);
    expect_blur_of_region(region, region, 20, 3);
}

TEST_CASE(blurs_wider_than_one_pass_shrinks_by)
{
    Gfx::IntRect const region { 0, 0, 260, 220 };
    expect_blur_of_region(region, region, 80, 3);
}

TEST_CASE(blurs_visible_part_of_region_alike)
{
    expect_blur_of_region({ 30, 20, 190, 150 }, { 120, 90, 40, 30 }, 10, 3);
}

TEST_CASE(changes_colors_before_blurring)
{
    Gfx::IntRect const region { 30, 20, 190, 150 };
    expect_blur_of_region(region, region, 10, 3, true);
}

TEST_CASE(region_outside_of_surface_has_no_blur)
{
    auto picture = make_picture();
    auto surface = Gfx::PaintingSurface::wrap_bitmap(*picture);
    EXPECT(!Compositor::blurred_region_of_surface(*surface, { 300, 10, 50, 50 }, { 300, 10, 50, 50 }, { 5, 5 }, nullptr));
}
