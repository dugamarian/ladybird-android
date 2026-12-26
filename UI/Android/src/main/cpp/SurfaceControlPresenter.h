/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include "TimesOfShownFrames.h"
#include <AK/AtomicRefCounted.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Forward.h>
#include <LibGfx/Size.h>
#include <LibIPC/File.h>

struct AHardwareBuffer;
struct ANativeWindow;
struct ASurfaceControl;
struct ASurfaceTransactionStats;

namespace Ladybird {

// Shows frames that the GPU painted into hardware buffers by handing the buffers themselves to the system's compositor,
// in a layer over the tab's window. Nothing copies a frame. The system's compositor reads a buffer for as long as it
// shows it, and for a little while after it is replaced, so a buffer only goes back to the Compositor to be painted into
// again once the system's compositor has let go of it, which this tells of.
class SurfaceControlPresenter {
    AK_MAKE_NONCOPYABLE(SurfaceControlPresenter);
    AK_MAKE_NONMOVABLE(SurfaceControlPresenter);

public:
    // A backing store of a page, as the Compositor knows it.
    struct BufferID {
        u64 page_id { 0 };
        i32 bitmap_id { -1 };

        bool operator==(BufferID const&) const = default;
    };

    // Runs on_buffer_released on the main thread once the system's compositor no longer reads the buffer.
    SurfaceControlPresenter(TimesOfShownFrames&, Function<void(BufferID)> on_buffer_released);
    ~SurfaceControlPresenter();

    // Shows the frames over this window from now on, or nowhere while it is null.
    void set_window(ANativeWindow*);

    // Shows the buffer's top left `visible_size`, which the caller keeps alive until it is released, once the acquire
    // fence signals. A buffer that is ready has none. A frame with a frame timeline is shown at the refresh of the display
    // that is for, if it is ready by then, and otherwise as soon as it can be.
    void show(BufferID, AHardwareBuffer*, Gfx::IntSize visible_size, IPC::File acquire_fence = {}, Optional<i64> frame_timeline = {});
    // Stops showing a buffer, so the window's own contents show instead.
    void hide();

    // Whether the system's compositor may still read the buffer.
    bool may_read(BufferID buffer) const { return m_buffers_in_use.contains_slow(buffer); }

    // What a transaction's completion needs, which can come after the presenter is gone.
    struct SharedState : public AtomicRefCounted<SharedState> {
        explicit SharedState(NonnullRefPtr<Core::WeakEventLoopReference>);

        NonnullRefPtr<Core::WeakEventLoopReference> event_loop;
        // Only the main thread touches this, and clears it as the presenter goes.
        SurfaceControlPresenter* presenter { nullptr };
    };

private:
    static void did_complete_transaction(void* completion, ASurfaceTransactionStats*);

    bool create_surface_control();
    void remove_surface_control();
    void release_once_signalled(BufferID, int release_fence);
    void release(BufferID);

    TimesOfShownFrames& m_times_of_shown_frames;
    Function<void(BufferID)> m_on_buffer_released;
    NonnullRefPtr<SharedState> m_shared_state;
    ANativeWindow* m_window { nullptr };
    ASurfaceControl* m_surface_control { nullptr };
    Optional<BufferID> m_shown;
    Gfx::IntSize m_shown_visible_size;
    Vector<BufferID> m_buffers_in_use;
    Vector<NonnullRefPtr<Core::Notifier>> m_release_fence_notifiers;
};

}
