/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef LADYBIRD_ANDROID_FRAME_TRACING
#    include <AK/Noncopyable.h>
#    include <android/trace.h>

namespace Core {

class AndroidTrace {
    AK_MAKE_NONCOPYABLE(AndroidTrace);
    AK_MAKE_NONMOVABLE(AndroidTrace);

public:
    explicit AndroidTrace(char const* name, bool enabled = true)
        : m_started(enabled && ATrace_isEnabled())
    {
        if (m_started)
            ATrace_beginSection(name);
    }

    ~AndroidTrace()
    {
        if (m_started)
            ATrace_endSection();
    }

private:
    bool m_started;
};

}
#endif
