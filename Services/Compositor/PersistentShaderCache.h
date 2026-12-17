/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/ByteBuffer.h>
#include <AK/HashMap.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>

#include <core/SkData.h>
#include <core/SkRefCnt.h>
#include <gpu/ganesh/GrContextOptions.h>

class GrDirectContext;

namespace Gfx {

// Keeps what the shaders of the GPU are compiled to from one run of the Compositor to the next: the SPIR-V that Skia
// compiles its shaders to, and the pipeline cache of Vulkan, where the driver of the GPU keeps the code that it compiled
// from them. Without it, the first frame of a run that draws something new, such as a blur, a mask or a video, waits
// for its shaders to be compiled, which takes tens of milliseconds on a phone.
//
// The cache is one file, which is opened before the sandbox keeps the Compositor from opening files, and written through
// that descriptor from then on, by a thread of its own, so that drawing does not wait for the disk. Only the thread of
// the GPU's context uses the cache otherwise.
class PersistentShaderCache final : public GrContextOptions::PersistentCache {
    AK_MAKE_NONCOPYABLE(PersistentShaderCache);
    AK_MAKE_NONMOVABLE(PersistentShaderCache);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Opens the cache in the directory, with what this build of the Compositor wrote to it in an earlier run.
    static void open_in(StringView directory);
    // The cache, once it is open.
    static PersistentShaderCache* the();

    sk_sp<SkData> load(SkData const& key) override;
    void store(SkData const& key, SkData const& data, SkString const& description) override;

    enum class WhileDrawing {
        No,
        Yes,
    };
    // Writes what Skia compiled since the cache was last written, with the pipeline cache of the driver. While the GPU
    // still draws, it waits a while after the last time it wrote, as taking the pipeline cache from the driver takes a
    // few milliseconds.
    void write_if_changed(GrDirectContext&, WhileDrawing);

private:
    struct Write;

    PersistentShaderCache(int fd, u64 build_identity);

    void read_file();
    bool read_entries(ReadonlyBytes);
    static void* write_in_background(void*);
    bool write_file(Vector<sk_sp<SkData>> const& entries, size_t size_of_entries) const;

    int const m_fd { -1 };
    u64 const m_build_identity { 0 };
    // Each entry as the file holds it: the sizes of its key and of its data, followed by both.
    HashMap<ByteBuffer, sk_sp<SkData>> m_entries;
    size_t m_size_of_entries { 0 };
    bool m_has_unwritten_entries { false };
    i64 m_shaders_compiled { 0 };
    i64 m_shaders_read { 0 };
    // Another Compositor that writes the file keeps this one from writing it, as does a write that failed.
    bool m_may_write { false };
    Optional<MonotonicTime> m_last_written_time;
    Atomic<bool> m_is_writing { false };
    Atomic<bool> m_could_not_write { false };
};

}
