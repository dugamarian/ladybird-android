/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "TimesOfShownFrames.h"
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <android/sync.h>

namespace Ladybird {

// The display has at most a few frames ahead of it. A fence that has not signalled for longer than that never will.
static constexpr size_t MAXIMUM_PRESENT_FENCE_COUNT = 16;
// The overlay asks once a second. This is more than the frames of two seconds on the fastest displays.
static constexpr size_t MAXIMUM_TIME_COUNT = 512;

static bool s_are_kept { false };

void TimesOfShownFrames::set_kept(bool are_kept)
{
    s_are_kept = are_kept;
}

bool TimesOfShownFrames::are_kept()
{
    return s_are_kept;
}

void TimesOfShownFrames::add(i64 time)
{
    if (m_times.size() == MAXIMUM_TIME_COUNT)
        m_times.take_first();
    m_times.append(time);
}

void TimesOfShownFrames::add_frame_shown_now()
{
    if (s_are_kept)
        add(MonotonicTime::now().nanoseconds());
}

void TimesOfShownFrames::add_frame_with_present_fence(IPC::File present_fence, i64 taken_at)
{
    if (present_fence.fd() < 0) {
        add(taken_at);
        return;
    }
    if (m_present_fences.size() == MAXIMUM_PRESENT_FENCE_COUNT)
        m_present_fences.take_first();
    m_present_fences.append(move(present_fence));
    add_frames_shown_by_now();
}

void TimesOfShownFrames::add_frames_shown_by_now()
{
    while (!m_present_fences.is_empty()) {
        auto* info = sync_file_info(m_present_fences.first().fd());
        ScopeGuard free_info = [&] {
            if (info)
                sync_file_info_free(info);
        };
        static constexpr int HAS_NOT_SIGNALLED = 0;
        static constexpr int HAS_SIGNALLED = 1;
        if (info && info->status == HAS_NOT_SIGNALLED)
            return;
        // NB: A fence that failed tells of no frame.
        if (info && info->status == HAS_SIGNALLED) {
            // The fence of a frame that went to several displays signals with the last of them.
            u64 shown_at = 0;
            auto const* fences = sync_get_fence_info(info);
            for (size_t i = 0; i < info->num_fences; ++i)
                shown_at = max(shown_at, static_cast<u64>(fences[i].timestamp_ns));
            add(static_cast<i64>(shown_at));
        }
        m_present_fences.take_first();
    }
}

Vector<i64> TimesOfShownFrames::take()
{
    add_frames_shown_by_now();
    return move(m_times);
}

}
