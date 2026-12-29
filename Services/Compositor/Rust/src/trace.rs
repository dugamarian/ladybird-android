/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Sections of the Compositor's work in system traces, such as the ones Android's System Tracing records, so that a trace
//! of a page that stutters shows what each frame spent its time on. Elsewhere, and while nothing records a trace, they
//! cost a check of a flag. The compositor layers overlay names those that take long too.

use crate::long_work::{self, WorkUnderWay};
use std::ffi::CStr;

/// A section of work on this thread, which ends as it is dropped.
#[must_use]
pub struct Section {
    began: bool,
    work: Option<(WorkUnderWay, &'static CStr)>,
}

impl Drop for Section {
    fn drop(&mut self) {
        if self.began {
            platform::end_section();
        }
        if let Some((work, name)) = self.work.take() {
            work.end(|| {
                let name = name.to_string_lossy();
                name.strip_prefix("Compositor: ").unwrap_or(&name).into()
            });
        }
    }
}

/// Begins a section of work named `name` on this thread.
pub fn section(name: &'static CStr) -> Section {
    Section {
        began: platform::begin_section(name),
        work: Some((long_work::begin(), name)),
    }
}

/// Begins a section of work on this thread, named by `name` only while a trace is recorded.
pub fn section_named(name: impl FnOnce() -> String) -> Section {
    let began =
        platform::is_enabled() && std::ffi::CString::new(name()).is_ok_and(|name| platform::begin_section(&name));
    Section { began, work: None }
}

/// Records the value of a counter of the process, such as the tiles that a frame rastered.
pub fn counter(name: &CStr, value: i64) {
    platform::set_counter(name, value);
}

#[cfg(target_os = "android")]
mod platform {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::sync::OnceLock;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    const RTLD_NOW: c_int = 2;

    struct Functions {
        is_enabled: unsafe extern "C" fn() -> bool,
        begin_section: unsafe extern "C" fn(*const c_char),
        end_section: unsafe extern "C" fn(),
        set_counter: unsafe extern "C" fn(*const c_char, i64),
    }

    // NB: The functions are looked up, so that a library which uses this links on its own.
    fn functions() -> Option<&'static Functions> {
        static FUNCTIONS: OnceLock<Option<Functions>> = OnceLock::new();
        FUNCTIONS
            .get_or_init(|| {
                // SAFETY: The names are of functions of libandroid.so with these signatures, since API level 29.
                unsafe {
                    let library = dlopen(c"libandroid.so".as_ptr(), RTLD_NOW);
                    if library.is_null() {
                        return None;
                    }
                    let look_up = |name: &CStr| {
                        let function = dlsym(library, name.as_ptr());
                        (!function.is_null()).then_some(function)
                    };
                    Some(Functions {
                        is_enabled: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> bool>(look_up(
                            c"ATrace_isEnabled",
                        )?),
                        begin_section: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char)>(
                            look_up(c"ATrace_beginSection")?,
                        ),
                        end_section: std::mem::transmute::<*mut c_void, unsafe extern "C" fn()>(look_up(
                            c"ATrace_endSection",
                        )?),
                        set_counter: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char, i64)>(
                            look_up(c"ATrace_setCounter")?,
                        ),
                    })
                }
            })
            .as_ref()
    }

    pub(super) fn is_enabled() -> bool {
        // SAFETY: The function takes nothing.
        functions().is_some_and(|functions| unsafe { (functions.is_enabled)() })
    }

    pub(super) fn begin_section(name: &CStr) -> bool {
        let Some(functions) = functions() else {
            return false;
        };
        // SAFETY: The name is a string that lasts the call.
        unsafe {
            if !(functions.is_enabled)() {
                return false;
            }
            (functions.begin_section)(name.as_ptr());
        }
        true
    }

    pub(super) fn end_section() {
        if let Some(functions) = functions() {
            // SAFETY: A section that began on this thread ends.
            unsafe { (functions.end_section)() };
        }
    }

    pub(super) fn set_counter(name: &CStr, value: i64) {
        let Some(functions) = functions() else {
            return;
        };
        // SAFETY: The name is a string that lasts the call.
        unsafe {
            if (functions.is_enabled)() {
                (functions.set_counter)(name.as_ptr(), value);
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
mod platform {
    use std::ffi::CStr;

    pub(super) fn is_enabled() -> bool {
        false
    }

    pub(super) fn begin_section(_name: &CStr) -> bool {
        false
    }

    pub(super) fn end_section() {}

    pub(super) fn set_counter(_name: &CStr, _value: i64) {}
}
