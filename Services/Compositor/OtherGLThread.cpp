/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ConditionVariable.h>
#include <AK/Mutex.h>
#include <AK/Types.h>
#include <Compositor/OtherGLThread.h>

#include <pthread.h>
#include <stdlib.h>

namespace Compositor::OtherGLThread {

struct State {
    Mutex mutex;
    ConditionVariable changed { mutex };
    // Null once the thread took it.
    Function<void()> call;
    bool is_busy { false };
};

// NB: The thread uses this for as long as the process runs, so it is never destroyed.
static State& state()
{
    static auto& state = *new State;
    return state;
}

static void* make_calls(void*)
{
    pthread_setname_np(pthread_self(), "WebGL calls");
    auto& state = OtherGLThread::state();
    while (true) {
        Function<void()> call;
        {
            MutexLocker locker { state.mutex };
            while (!state.call)
                state.changed.wait();
            call = move(state.call);
            state.call = nullptr;
        }
        call();
        call = nullptr;
        MutexLocker locker { state.mutex };
        state.is_busy = false;
        state.changed.broadcast();
    }
}

static bool start_thread()
{
    pthread_attr_t attributes;
    pthread_attr_init(&attributes);
    pthread_attr_setdetachstate(&attributes, PTHREAD_CREATE_DETACHED);
    // Compilers recurse, and drivers are used to the stack of a main thread.
    pthread_attr_setstacksize(&attributes, 8 * MiB);
    pthread_t thread;
    auto result = pthread_create(&thread, &attributes, make_calls, nullptr);
    pthread_attr_destroy(&attributes);
    if (result != 0)
        return false;
    // What the driver tears down as the process exits must not be in use then.
    atexit(wait_until_idle);
    return true;
}

bool is_busy()
{
    MutexLocker locker { state().mutex };
    return state().is_busy;
}

void wait_until_idle()
{
    MutexLocker locker { state().mutex };
    while (state().is_busy)
        state().changed.wait();
}

bool run(Function<void()> call)
{
    static bool has_thread = start_thread();
    if (!has_thread)
        return false;
    wait_until_idle();
    MutexLocker locker { state().mutex };
    state().call = move(call);
    state().is_busy = true;
    state().changed.broadcast();
    return true;
}

}
