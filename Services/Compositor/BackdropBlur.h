/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/Rect.h>
#include <LibGfx/Size.h>
#include <core/SkColorFilter.h>
#include <core/SkRefCnt.h>
#include <core/SkShader.h>

namespace Gfx {

class PaintingSurface;

}

namespace Compositor {

// The colors of the region of the surface, blurred by the sigmas as if the region were mirrored at its edges. The shader
// gives them where the region is, in the pixels of the surface, and has the colors of now even if it is drawn later. The
// filter changes the colors before they are blurred. Only the visible part of the region needs to be right.
//
// A filter of Skia gives the same picture. On a GPU it takes a render pass for the copy of the region, one for every
// time that it halves the copy, and more for a layer to draw the result in, some ten in all for the blurs that pages use.
// This takes two or three. The time that a frame spends on recording and submitting goes by their number.
sk_sp<SkShader> blurred_region_of_surface(Gfx::PaintingSurface const&, Gfx::IntRect region, Gfx::IntRect visible, Gfx::FloatSize sigma, sk_sp<SkColorFilter> filter_before_blur);

}
