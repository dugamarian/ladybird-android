/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "SurfaceControlPresenter.h"
#include <AK/Atomic.h>
#include <AK/ByteString.h>
#include <AK/Format.h>
#include <AK/OwnPtr.h>
#include <AK/kmalloc.h>
#include <LibCore/AndroidTrace.h>
#include <LibCore/Notifier.h>
#include <android/data_space.h>
#include <android/hardware_buffer.h>
#include <android/native_window.h>
#include <android/surface_control.h>
#include <android/trace.h>
#include <dlfcn.h>
#include <unistd.h>

namespace Ladybird {

SurfaceControlPresenter::SharedState::SharedState(NonnullRefPtr<Core::WeakEventLoopReference> event_loop)
    : event_loop(move(event_loop))
{
}

SurfaceControlPresenter::SurfaceControlPresenter(TimesOfShownFrames& times_of_shown_frames, Function<void(BufferID)> on_buffer_released)
    : m_times_of_shown_frames(times_of_shown_frames)
    , m_on_buffer_released(move(on_buffer_released))
    , m_shared_state(adopt_ref(*new SharedState(Core::EventLoop::current_weak())))
{
    m_shared_state->presenter = this;
}

SurfaceControlPresenter::~SurfaceControlPresenter()
{
    m_shared_state->presenter = nullptr;
    // NB: Whoever the buffers would go back to is going too.
    m_on_buffer_released = nullptr;
    remove_surface_control();
    set_window(nullptr);
    for (auto& notifier : m_release_fence_notifiers) {
        notifier->set_enabled(false);
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
        ATrace_endAsyncSection("Ladybird.ReleaseFenceWait", notifier->fd());
#endif
        ::close(notifier->fd());
    }
}

void SurfaceControlPresenter::set_window(ANativeWindow* window)
{
    if (window == m_window)
        return;
    remove_surface_control();
    if (m_window)
        ANativeWindow_release(m_window);
    m_window = window;
    if (m_window)
        ANativeWindow_acquire(m_window);
}

bool SurfaceControlPresenter::create_surface_control()
{
    VERIFY(!m_surface_control);
    if (!m_window)
        return false;
    m_surface_control = ASurfaceControl_createFromWindow(m_window, "Ladybird page");
    if (!m_surface_control) {
        warnln("Could not create a layer over the page's window");
        return false;
    }
    return true;
}

// What a transaction's completion needs. It comes on a thread of the system's, and may come after the presenter is gone.
struct TransactionCompletion {
    AK_ALLOC_WITH_KMALLOC;

    NonnullRefPtr<SurfaceControlPresenter::SharedState> state;
    // The buffer that the transaction replaced on screen, if any.
    Optional<SurfaceControlPresenter::BufferID> replaced;
    // Whether the transaction shows a frame, and when the display does so is kept.
    bool keeps_time_of_frame { false };
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    Optional<i32> trace_cookie {};
#endif
};

#ifdef LADYBIRD_ANDROID_FRAME_TRACING
static Atomic<i64> s_outstanding_transactions { 0 };
#endif

void SurfaceControlPresenter::did_complete_transaction(void* raw_completion, ASurfaceTransactionStats* stats)
{
    auto completion = adopt_own(*static_cast<TransactionCompletion*>(raw_completion));
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    if (completion->trace_cookie.has_value()) {
        ATrace_endAsyncSection("Ladybird.FramePresent", *completion->trace_cookie);
        ATrace_setCounter("Ladybird.PendingTransactions", --s_outstanding_transactions);
    }
#endif

    // NB: The system's compositor may still be reading the replaced buffer: it tells when it is done with the fence.
    int release_fence = -1;
    if (completion->replaced.has_value()) {
        ASurfaceControl** surface_controls = nullptr;
        size_t surface_control_count = 0;
        ASurfaceTransactionStats_getASurfaceControls(stats, &surface_controls, &surface_control_count);
        for (size_t i = 0; i < surface_control_count; ++i) {
            auto fence = ASurfaceTransactionStats_getPreviousReleaseFenceFd(stats, surface_controls[i]);
            if (fence < 0)
                continue;
            if (release_fence >= 0)
                ::close(release_fence);
            release_fence = fence;
        }
        ASurfaceTransactionStats_releaseASurfaceControls(surface_controls);
    }

    IPC::File present_fence;
    i64 taken_at = 0;
    if (completion->keeps_time_of_frame) {
        present_fence = IPC::File::adopt_fd(ASurfaceTransactionStats_getPresentFenceFd(stats));
        taken_at = ASurfaceTransactionStats_getLatchTime(stats);
    }

    auto event_loop = completion->state->event_loop;
    auto posted = event_loop->deferred_invoke([completion = move(completion), release_fence, present_fence = move(present_fence), taken_at]() mutable {
        auto* presenter = completion->state->presenter;
        if (presenter && completion->keeps_time_of_frame)
            presenter->m_times_of_shown_frames.add_frame_with_present_fence(move(present_fence), taken_at);
        if (!presenter || !completion->replaced.has_value()) {
            if (release_fence >= 0)
                ::close(release_fence);
            return;
        }
        presenter->release_once_signalled(*completion->replaced, release_fence);
    });
    if (!posted && release_fence >= 0)
        ::close(release_fence);
}

// Has the system's compositor hold the transaction until the refresh of the display that the frame timeline is for. It
// otherwise applies a transaction the next time it composites, which for frames that took about as long as that allows is
// sometimes the one refresh and sometimes the next, so that a page which scrolls evenly is seen to stutter. See
// VSyncSchedulerAndroid.cpp in Services/Compositor, which picks the refresh.
// NB: Transactions stay in order, so one that comes after this one waits along with it.
static void set_frame_timeline(ASurfaceTransaction* transaction, i64 frame_timeline)
{
    // NB: Android has this since API level 33, and the app runs on older versions too.
    static auto* const function = [] {
        auto* library = dlopen("libandroid.so", RTLD_NOW);
        return library ? reinterpret_cast<void (*)(ASurfaceTransaction*, int64_t)>(dlsym(library, "ASurfaceTransaction_setFrameTimeline")) : nullptr;
    }();
    if (function)
        function(transaction, frame_timeline);
}

void SurfaceControlPresenter::show(BufferID buffer_id, AHardwareBuffer* buffer, Gfx::IntSize visible_size, IPC::File acquire_fence, Optional<i64> frame_timeline)
{
    if (visible_size.is_empty()) {
        hide();
        return;
    }
    // NB: A buffer that is shown already was painted before it was, so its fence is not waited for.
    bool const replaces_buffer = m_shown != buffer_id;
    if (!replaces_buffer && m_shown_visible_size == visible_size)
        return;
    bool const is_new_layer = !m_surface_control;
    if (is_new_layer && !create_surface_control())
        return;

#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    Core::AndroidTrace trace { "Ladybird.SurfaceTransaction" };
#endif
    auto* transaction = ASurfaceTransaction_create();
    if (is_new_layer) {
        ASurfaceTransaction_setBufferTransparency(transaction, m_surface_control, ASURFACE_TRANSACTION_TRANSPARENCY_OPAQUE);
        ASurfaceTransaction_setBufferDataSpace(transaction, m_surface_control, ADATASPACE_SRGB);
        ASurfaceTransaction_setVisibility(transaction, m_surface_control, ASURFACE_TRANSACTION_VISIBILITY_SHOW);
    }
    // NB: A system trace shows when the frame for each refresh went to the system's compositor.
    if (ATrace_isEnabled()) {
        auto name = ByteString::formatted("Ladybird: show frame of refresh {}", frame_timeline.value_or(-1));
        ATrace_beginSection(name.characters());
        ATrace_endSection();
    }
    auto* completion = new TransactionCompletion { m_shared_state, {} };
    if (replaces_buffer) {
        ASurfaceTransaction_setBuffer(transaction, m_surface_control, buffer, acquire_fence.take_fd());
        if (frame_timeline.has_value())
            set_frame_timeline(transaction, *frame_timeline);
        completion->replaced = m_shown;
        completion->keeps_time_of_frame = TimesOfShownFrames::are_kept();
        if (!m_buffers_in_use.contains_slow(buffer_id))
            m_buffers_in_use.append(buffer_id);
        m_shown = buffer_id;
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
        if (ATrace_isEnabled()) {
            // This measures submission to OnComplete. Only FrameTimeline knows which buffers were displayed.
            static u32 next_cookie = 0;
            completion->trace_cookie = static_cast<i32>(++next_cookie);
            ATrace_setCounter("Ladybird.BuffersInFlight", m_buffers_in_use.size());
            ATrace_setCounter("Ladybird.FrameTimelineId", frame_timeline.value_or(-1));
            ATrace_setCounter("Ladybird.PendingTransactions", ++s_outstanding_transactions);
            ATrace_beginAsyncSection("Ladybird.FramePresent", *completion->trace_cookie);
        }
#endif
    }
    // NB: A backing store can be larger than the page, so that it need not be replaced while a window is resized.
    ARect const visible_rect { 0, 0, visible_size.width(), visible_size.height() };
    ASurfaceTransaction_setGeometry(transaction, m_surface_control, visible_rect, visible_rect, ANATIVEWINDOW_TRANSFORM_IDENTITY);
    m_shown_visible_size = visible_size;
    ASurfaceTransaction_setOnComplete(transaction, completion, did_complete_transaction);
    ASurfaceTransaction_apply(transaction);
    ASurfaceTransaction_delete(transaction);
}

void SurfaceControlPresenter::hide()
{
    remove_surface_control();
}

// NB: The layer goes away as the system's compositor next composites, and with it the buffer it shows. That buffer goes
//     back right away rather than after that, as the frame it would hold for a moment is no longer shown.
void SurfaceControlPresenter::remove_surface_control()
{
    if (!m_surface_control)
        return;
    auto* transaction = ASurfaceTransaction_create();
    ASurfaceTransaction_reparent(transaction, m_surface_control, nullptr);
    ASurfaceTransaction_apply(transaction);
    ASurfaceTransaction_delete(transaction);
    ASurfaceControl_release(m_surface_control);
    m_surface_control = nullptr;
    m_shown = {};
    m_shown_visible_size = {};

    auto buffers = move(m_buffers_in_use);
    m_buffers_in_use.clear();
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    ATrace_setCounter("Ladybird.BuffersInFlight", 0);
#endif
    if (m_on_buffer_released) {
        for (auto buffer : buffers)
            m_on_buffer_released(buffer);
    }
}

void SurfaceControlPresenter::release_once_signalled(BufferID buffer, int release_fence)
{
    if (release_fence < 0) {
        release(buffer);
        return;
    }
    // NB: A release fence reads as readable once it signals.
    auto notifier = Core::Notifier::construct(release_fence, Core::Notifier::Type::Read);
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    ATrace_beginAsyncSection("Ladybird.ReleaseFenceWait", release_fence);
#endif
    notifier->on_activation = [this, buffer, notifier = notifier.ptr()] {
        notifier->set_enabled(false);
        if (auto index = m_release_fence_notifiers.find_first_index_if([&](auto const& candidate) { return candidate.ptr() == notifier; }); index.has_value()) {
            auto finished = m_release_fence_notifiers.take(*index);
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
            ATrace_endAsyncSection("Ladybird.ReleaseFenceWait", finished->fd());
#endif
            ::close(finished->fd());
            // NB: This runs inside the notifier, which goes once it has returned.
            Core::deferred_invoke([finished = move(finished)] {});
        }
        release(buffer);
    };
    m_release_fence_notifiers.append(move(notifier));
}

void SurfaceControlPresenter::release(BufferID buffer)
{
    // NB: A buffer that was shown again since it was replaced is still on screen.
    if (m_shown == buffer)
        return;
    if (!m_buffers_in_use.remove_first_matching([&](auto const& candidate) { return candidate == buffer; }))
        return;
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    Core::AndroidTrace trace { "Ladybird.BufferRelease" };
    if (ATrace_isEnabled()) {
        ATrace_setCounter("Ladybird.BuffersInFlight", m_buffers_in_use.size());
        ATrace_setCounter("Ladybird.ReleasedBitmap", buffer.bitmap_id);
    }
#endif
    if (m_on_buffer_released)
        m_on_buffer_released(buffer);
}

}
