/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <AK/LexicalPath.h>
#include <AK/NumericLimits.h>
#include <AK/OwnPtr.h>
#include <Compositor/PersistentShaderCache.h>
#include <LibCore/System.h>

#include <core/SkString.h>
#include <gpu/ganesh/GrDirectContext.h>

#include <android/trace.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <string.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

namespace Gfx {

static PersistentShaderCache* s_the { nullptr };

// "LBSC", for Ladybird's shader cache. The version changes with the layout of the file.
static constexpr u32 file_magic = 0x4353424c;
static constexpr u32 file_version = 1;

// The most that the entries take up in the file. The shaders of the pages that a phone shows and the pipeline cache of
// its driver stay well below it. Nothing more is stored once the entries reach it, and a larger file is not read.
static constexpr size_t maximum_size_of_entries = 24 * MiB;
// The most of the pipeline cache of the driver that is kept. Vulkan gives a larger one in part, which it can still read.
static constexpr size_t maximum_size_of_pipeline_cache = 16 * MiB;
// While the GPU still draws, the cache is written at most this often.
static constexpr auto interval_between_writes_while_drawing = AK::Duration::from_seconds(30);

// Skia keys the pipeline cache of Vulkan with this number alone. It reads the header of the cache, which tells whether
// the cache is of this device and driver, without checking that the data holds one.
static constexpr u32 vulkan_pipeline_cache_key = 1;
static constexpr size_t size_of_vulkan_pipeline_cache_header = 16 + 16;

struct FileHeader {
    u32 magic { 0 };
    u32 version { 0 };
    u64 build_identity { 0 };
    u64 size_of_entries { 0 };
    u64 checksum { 0 };
};
static_assert(sizeof(FileHeader) == 32);

// Each entry is the sizes of its key and its data, followed by both.
static constexpr size_t size_of_entry_sizes = 2 * sizeof(u32);

struct PersistentShaderCache::Write {
    AK_ALLOC_WITH_KMALLOC;

    PersistentShaderCache& cache;
    Vector<sk_sp<SkData>> entries;
    size_t size_of_entries { 0 };
};

static ReadonlyBytes bytes_of(SkData const& data)
{
    return { data.bytes(), data.size() };
}

static size_t size_of_entry(size_t key_size, size_t data_size)
{
    return size_of_entry_sizes + key_size + data_size;
}

static ReadonlyBytes data_of_entry(SkData const& entry, size_t key_size)
{
    return bytes_of(entry).slice(size_of_entry_sizes + key_size);
}

static sk_sp<SkData> make_entry(ReadonlyBytes key, ReadonlyBytes data)
{
    auto entry = SkData::MakeUninitialized(size_of_entry(key.size(), data.size()));
    auto* bytes = static_cast<u8*>(entry->writable_data());
    u32 const sizes[2] { static_cast<u32>(key.size()), static_cast<u32>(data.size()) };
    memcpy(bytes, sizes, sizeof(sizes));
    memcpy(bytes + sizeof(sizes), key.data(), key.size());
    memcpy(bytes + sizeof(sizes) + key.size(), data.data(), data.size());
    return entry;
}

static auto find_entry(HashMap<ByteBuffer, sk_sp<SkData>>& entries, ReadonlyBytes key)
{
    return entries.find(Traits<ReadonlyBytes>::hash(key), [&](auto& candidate) { return candidate.key.bytes() == key; });
}

static bool is_vulkan_pipeline_cache_key(ReadonlyBytes key)
{
    if (key.size() != sizeof(vulkan_pipeline_cache_key))
        return false;
    u32 value;
    memcpy(&value, key.data(), sizeof(value));
    return value == vulkan_pipeline_cache_key;
}

// Tells a file that the Compositor stopped writing partway, or that changed otherwise, from one it wrote whole.
static u64 checksum_of(ReadonlyBytes bytes)
{
    static constexpr u64 prime = 0x100000001b3ULL;
    u64 hash = 0xcbf29ce484222325ULL ^ bytes.size();
    size_t offset = 0;
    for (; offset + sizeof(u64) <= bytes.size(); offset += sizeof(u64)) {
        u64 word;
        memcpy(&word, bytes.data() + offset, sizeof(word));
        hash = (hash ^ word) * prime;
        hash ^= hash >> 32;
    }
    for (; offset < bytes.size(); ++offset)
        hash = (hash ^ bytes[offset]) * prime;
    return hash;
}

// Names the build of Skia that compiled the shaders. Another build of Ladybird with the same Skia compiles them alike, so
// they hold for it too: otherwise, the pages that each new version of Ladybird shows first stutter while the GPU compiles
// their shaders again. Skia's key of a shader names everything that it is compiled from, and the driver checks that the
// pipeline cache is its own.
static u64 identity_of_this_build()
{
#ifdef SKIA_BUILD_IDENTITY
    return SKIA_BUILD_IDENTITY;
#else
    // NB: Without a name for the build of Skia, the build of the Compositor names it. Installing another build replaces
    //     its executable.
    auto path = Core::System::current_executable_path();
    if (path.is_error())
        return 0;
    auto status = Core::System::stat(path.value());
    if (status.is_error())
        return 0;
    static constexpr u64 prime = 0x100000001b3ULL;
    u64 identity = static_cast<u64>(status.value().st_size);
    identity = (identity * prime) ^ static_cast<u64>(status.value().st_mtime);
    identity = (identity * prime) ^ static_cast<u64>(status.value().st_ino);
    return identity;
#endif
}

static bool read_exactly(int fd, Bytes buffer, off_t offset)
{
    while (!buffer.is_empty()) {
        auto count = pread(fd, buffer.data(), buffer.size(), offset);
        if (count < 0 && errno == EINTR)
            continue;
        if (count <= 0)
            return false;
        buffer = buffer.slice(static_cast<size_t>(count));
        offset += count;
    }
    return true;
}

static bool write_exactly(int fd, ReadonlyBytes buffer, off_t offset)
{
    while (!buffer.is_empty()) {
        auto count = pwrite(fd, buffer.data(), buffer.size(), offset);
        if (count < 0 && errno == EINTR)
            continue;
        if (count <= 0)
            return false;
        buffer = buffer.slice(static_cast<size_t>(count));
        offset += count;
    }
    return true;
}

void PersistentShaderCache::open_in(StringView directory)
{
    VERIFY(!s_the);
    auto path = LexicalPath::join(directory, "ShaderCache"sv).string();
    auto fd = Core::System::open(path, O_RDWR | O_CREAT | O_CLOEXEC, 0600);
    if (fd.is_error()) {
        dbgln("Could not open the shader cache at {}: {}", path, fd.error());
        return;
    }
    s_the = new PersistentShaderCache(fd.value(), identity_of_this_build());
    s_the->read_file();
}

PersistentShaderCache* PersistentShaderCache::the()
{
    return s_the;
}

PersistentShaderCache::PersistentShaderCache(int fd, u64 build_identity)
    : m_fd(fd)
    , m_build_identity(build_identity)
    // A Compositor that runs at the same time, such as one that started as another was ending, only reads the file.
    , m_may_write(flock(fd, LOCK_EX | LOCK_NB) == 0)
{
}

void PersistentShaderCache::read_file()
{
    auto status = Core::System::fstat(m_fd);
    if (status.is_error())
        return;
    auto file_size = static_cast<u64>(status.value().st_size);
    if (file_size < sizeof(FileHeader) || file_size > sizeof(FileHeader) + maximum_size_of_entries)
        return;
    auto contents = ByteBuffer::create_uninitialized(file_size);
    if (contents.is_error() || !read_exactly(m_fd, contents.value().bytes(), 0))
        return;

    FileHeader header;
    memcpy(&header, contents.value().data(), sizeof(header));
    auto entries = contents.value().bytes().slice(sizeof(FileHeader));
    if (header.magic != file_magic || header.version != file_version || header.build_identity != m_build_identity
        || header.size_of_entries != entries.size() || header.checksum != checksum_of(entries))
        return;

    // A file that the checksum let through but that does not hold entries is not trusted with any of them.
    if (!read_entries(entries)) {
        m_entries.clear();
        m_size_of_entries = 0;
    }
}

bool PersistentShaderCache::read_entries(ReadonlyBytes entries)
{
    while (!entries.is_empty()) {
        u32 sizes[2];
        if (entries.size() < sizeof(sizes))
            return false;
        memcpy(sizes, entries.data(), sizeof(sizes));
        auto [key_size, data_size] = sizes;
        if (key_size == 0 || data_size == 0 || static_cast<u64>(key_size) + data_size > entries.size() - sizeof(sizes))
            return false;
        auto size = size_of_entry(key_size, data_size);
        auto key = entries.slice(sizeof(sizes), key_size);
        if (is_vulkan_pipeline_cache_key(key) && data_size < size_of_vulkan_pipeline_cache_header)
            return false;
        if (find_entry(m_entries, key) != m_entries.end())
            return false;
        auto key_copy = ByteBuffer::copy(key);
        if (key_copy.is_error())
            return false;
        m_entries.set(key_copy.release_value(), SkData::MakeWithCopy(entries.data(), size));
        m_size_of_entries += size;
        entries = entries.slice(size);
    }
    return true;
}

sk_sp<SkData> PersistentShaderCache::load(SkData const& key)
{
    auto key_bytes = bytes_of(key);
    auto entry = find_entry(m_entries, key_bytes);
    // NB: A system trace shows when Skia compiles a shader anew, which takes long, and when it reads one that it compiled
    //     before. It asks only for those that it does not hold already.
    if (!is_vulkan_pipeline_cache_key(key_bytes)) {
        if (entry == m_entries.end())
            ATrace_setCounter("Compositor: shaders compiled", ++m_shaders_compiled);
        else
            ATrace_setCounter("Compositor: shaders read from the cache", ++m_shaders_read);
    }
    if (entry == m_entries.end())
        return nullptr;
    auto offset = size_of_entry_sizes + key_bytes.size();
    return entry->value->shareSubset(offset, entry->value->size() - offset);
}

void PersistentShaderCache::store(SkData const& key, SkData const& data, SkString const&)
{
    auto key_bytes = bytes_of(key);
    auto data_bytes = bytes_of(data);
    if (key_bytes.is_empty() || data_bytes.is_empty() || key_bytes.size() > NumericLimits<u32>::max() || data_bytes.size() > NumericLimits<u32>::max())
        return;
    if (is_vulkan_pipeline_cache_key(key_bytes) && data_bytes.size() < size_of_vulkan_pipeline_cache_header)
        return;

    auto existing_entry = find_entry(m_entries, key_bytes);
    size_t size_of_existing_entry = 0;
    if (existing_entry != m_entries.end()) {
        if (data_of_entry(*existing_entry->value, key_bytes.size()) == data_bytes)
            return;
        size_of_existing_entry = existing_entry->value->size();
    }
    auto size_of_new_entry = size_of_entry(key_bytes.size(), data_bytes.size());
    if (m_size_of_entries - size_of_existing_entry + size_of_new_entry > maximum_size_of_entries)
        return;

    auto entry = make_entry(key_bytes, data_bytes);
    if (existing_entry != m_entries.end()) {
        existing_entry->value = move(entry);
    } else {
        auto key_copy = ByteBuffer::copy(key_bytes);
        if (key_copy.is_error())
            return;
        m_entries.set(key_copy.release_value(), move(entry));
    }
    m_size_of_entries = m_size_of_entries - size_of_existing_entry + size_of_new_entry;
    m_has_unwritten_entries = true;
}

void PersistentShaderCache::write_if_changed(GrDirectContext& context, WhileDrawing while_drawing)
{
    if (m_could_not_write.load())
        m_may_write = false;
    // What changed since the thread that still writes took its entries waits for the next time.
    if (!m_may_write || m_is_writing.load())
        return;
    auto now = MonotonicTime::now();
    if (while_drawing == WhileDrawing::Yes && m_last_written_time.has_value() && now - *m_last_written_time < interval_between_writes_while_drawing)
        return;

    // Skia stores the pipeline cache only when asked, and the driver only adds to it when Skia makes a pipeline.
    if (context.hasNewVkPipelineCacheData())
        context.storeVkPipelineCacheData(maximum_size_of_pipeline_cache);
    if (!m_has_unwritten_entries)
        return;
    m_has_unwritten_entries = false;
    m_last_written_time = now;

    // An entry does not change once it is made, so the thread writes the ones that the cache holds now while the cache
    // goes on replacing them.
    auto write = adopt_own(*new Write { .cache = *this, .entries = {}, .size_of_entries = m_size_of_entries });
    write->entries.ensure_capacity(m_entries.size());
    for (auto const& entry : m_entries)
        write->entries.unchecked_append(entry.value);

    m_is_writing.store(true);
    auto* write_for_thread = write.leak_ptr();
    pthread_attr_t attributes;
    pthread_attr_init(&attributes);
    pthread_attr_setdetachstate(&attributes, PTHREAD_CREATE_DETACHED);
    pthread_t thread;
    auto result = pthread_create(&thread, &attributes, write_in_background, write_for_thread);
    pthread_attr_destroy(&attributes);
    if (result != 0)
        write_in_background(write_for_thread);
}

void* PersistentShaderCache::write_in_background(void* argument)
{
    auto write = adopt_own(*static_cast<Write*>(argument));
    if (!write->cache.write_file(write->entries, write->size_of_entries)) {
        dbgln("Could not write the shader cache: {}", strerror(errno));
        // The device may be out of space, which the next write would find as well.
        write->cache.m_could_not_write.store(true);
    }
    write->cache.m_is_writing.store(false);
    return nullptr;
}

bool PersistentShaderCache::write_file(Vector<sk_sp<SkData>> const& entries, size_t size_of_entries) const
{
    auto contents = ByteBuffer::create_uninitialized(sizeof(FileHeader) + size_of_entries);
    if (contents.is_error()) {
        errno = ENOMEM;
        return false;
    }
    // The header goes in last, so that a file that the Compositor stopped writing partway has none, and is not read.
    memset(contents.value().data(), 0, sizeof(FileHeader));
    size_t offset = sizeof(FileHeader);
    for (auto const& entry : entries) {
        memcpy(contents.value().data() + offset, entry->data(), entry->size());
        offset += entry->size();
    }
    VERIFY(offset == contents.value().size());

    auto payload = contents.value().bytes().slice(sizeof(FileHeader));
    FileHeader header {
        .magic = file_magic,
        .version = file_version,
        .build_identity = m_build_identity,
        .size_of_entries = payload.size(),
        .checksum = checksum_of(payload),
    };
    return write_exactly(m_fd, contents.value().bytes(), 0)
        && ftruncate(m_fd, static_cast<off_t>(contents.value().size())) == 0
        && write_exactly(m_fd, { reinterpret_cast<u8 const*>(&header), sizeof(header) }, 0);
}

}
