/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Thread-local Perfetto sections for Android profiling builds. The caller links libandroid.

use std::ffi::{CStr, c_char};
use std::marker::PhantomData;

unsafe extern "C" {
    fn ATrace_isEnabled() -> bool;
    fn ATrace_beginSection(name: *const c_char);
    fn ATrace_endSection();
    fn ATrace_setCounter(name: *const c_char, value: i64);
}

#[inline]
pub fn enabled() -> bool {
    // SAFETY: The NDK trace API is thread-safe and available at our minimum API level.
    unsafe { ATrace_isEnabled() }
}

#[must_use]
pub struct Section {
    active: bool,
    // ATrace sections have to end on the same thread.
    _thread: PhantomData<*mut ()>,
}

impl Drop for Section {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: This guard ends exactly the section opened on this thread.
            unsafe { ATrace_endSection() }
        }
    }
}

#[inline]
pub fn section(name: &CStr) -> Section {
    let active = enabled();
    if active {
        // SAFETY: The API consumes the NUL-terminated name during this call.
        unsafe { ATrace_beginSection(name.as_ptr()) }
    }
    Section {
        active,
        _thread: PhantomData,
    }
}

#[inline]
pub fn counter(name: &CStr, value: i64) {
    if enabled() {
        // SAFETY: The API consumes the NUL-terminated name during this call.
        unsafe { ATrace_setCounter(name.as_ptr(), value) }
    }
}

/// Count occurrences while tracing, independently for each call site.
#[macro_export]
macro_rules! count_trace_event {
    ($name:expr) => {{
        use std::sync::atomic::{AtomicI64, Ordering};
        static COUNT: AtomicI64 = AtomicI64::new(0);
        if $crate::android_trace::enabled() {
            $crate::android_trace::counter($name, COUNT.fetch_add(1, Ordering::Relaxed) + 1);
        }
    }};
}
