/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>

// ANGLE draws for every WebGL context through a single context of the system's OpenGL ES, which is current on one thread
// at a time, and compiles a shader before the call for it returns. A call that takes long is made on the thread here,
// for the compositor's thread to go on scrolling and presenting. From run() on, the compositor's thread may use neither
// ANGLE nor OpenGL ES before the call is done.
namespace Compositor::OtherGLThread {

bool is_busy();
void wait_until_idle();

// Answers false where there is no other thread, and the call was not made.
bool run(Function<void()> call);

}
