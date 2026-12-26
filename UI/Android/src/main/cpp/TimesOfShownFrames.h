/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibIPC/File.h>

namespace Ladybird {

// When the display showed the frames of a view, for the frame rate overlay of the developer tools. The Compositor tells
// how it keeps up with the display, and this how its frames came out on it. Nothing is kept while the overlay is hidden.
class TimesOfShownFrames {
public:
    static void set_kept(bool);
    static bool are_kept();

    // Takes in a frame that the system's compositor has put on its way to the display, whose present fence signals once
    // the display shows it. A device without present fences only tells when the system's compositor took the frame, which
    // is about as long before that for each frame.
    void add_frame_with_present_fence(IPC::File present_fence, i64 taken_at);
    // Takes in a frame that was copied into the window just now.
    void add_frame_shown_now();

    // When the display showed the frames since this was last asked, in nanoseconds of the monotonic clock. Frames with
    // the same time came with the same refresh, which showed only the last of them.
    Vector<i64> take();

private:
    void add_frames_shown_by_now();
    void add(i64 time);

    // Of the frames on their way to the display, the earliest first.
    Vector<IPC::File> m_present_fences;
    Vector<i64> m_times;
};

}
