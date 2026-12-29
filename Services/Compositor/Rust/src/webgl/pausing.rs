/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Why the replay of a batch of commands stops before its end, to go on later. The thread that replays also scrolls the
//! pages and presents their frames, so it neither replays for long without a break nor waits for what the driver and
//! other threads do. A page that loads a 3D view has the most of all that.

use libcompositing_rust::webgl::vocabulary::{CommandType, SyncCallType};
use std::time::{Duration, Instant};

use super::gl::GlFunctions;
use super::gl_constants::GL_COMPLETION_STATUS_KHR;
use super::object_map::ObjectMap;

/// How long a replay goes on for before what else the thread has to do goes first. A refresh of a fast display leaves
/// room for this beside a frame.
pub const LONGEST_TURN: Duration = Duration::from_millis(2);

/// A driver that has not told by then that it is done is waited for with the call that needs it to be.
const LONGEST_WAIT_WITHOUT_BLOCKING: Duration = Duration::from_secs(2);

pub const PARALLEL_SHADER_COMPILE_EXTENSION: &core::ffi::CStr = c"GL_KHR_parallel_shader_compile";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pause {
    /// The replay had its turn, and goes on after what else waits for the thread.
    TurnIsOver,
    /// The next record needs what the driver compiles or links, what another thread converts, or GL, which another thread
    /// calls.
    AwaitsWorkInBackground,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    CompilesShader(u32),
    LinksProgram(u32),
}

/// The shaders and the programs, by the ids that WebContent gave them, that the driver may still compile and link on
/// threads of its own. GL has its caller wait for them where a call needs them.
pub struct ShadersInProgress {
    /// Whether the driver works on them in the background, and tells when it is done.
    driver_tells_of_completion: bool,
    works: Vec<(Work, Instant)>,
}

/// The id of the object that a command or a call is about, which is the first field of its struct where it has one.
fn id_in(payload: &[u8]) -> Option<u32> {
    payload.first_chunk().map(|id| u32::from_ne_bytes(*id))
}

/// Whether the call only asks whether the driver is done.
fn asks_for_completion(call_type: SyncCallType, payload: &[u8]) -> bool {
    matches!(
        call_type,
        SyncCallType::GetProgramiv
            | SyncCallType::GetProgramivRobustANGLE
            | SyncCallType::GetShaderiv
            | SyncCallType::GetShaderivRobustANGLE
    ) && payload.get(size_of::<u32>()..).and_then(id_in) == Some(GL_COMPLETION_STATUS_KHR)
}

impl ShadersInProgress {
    pub fn new(driver_tells_of_completion: bool) -> Self {
        Self {
            driver_tells_of_completion,
            works: Vec::new(),
        }
    }

    pub fn note_replayed(&mut self, command_type: CommandType, payload: &[u8], now: impl FnOnce() -> Instant) {
        if !self.driver_tells_of_completion {
            return;
        }
        let work = match (command_type, id_in(payload)) {
            (CommandType::CompileShader, Some(shader)) => Work::CompilesShader(shader),
            (CommandType::LinkProgram, Some(program)) => Work::LinksProgram(program),
            _ => return,
        };
        self.works.retain(|&(other, _)| other != work);
        self.works.push((work, now()));
    }

    /// Whether GL would have the replay of the command wait for the driver.
    pub fn hold_up_command(
        &mut self,
        gl: &GlFunctions,
        objects: &ObjectMap,
        command_type: CommandType,
        payload: &[u8],
        now: impl FnOnce() -> Instant,
    ) -> bool {
        if self.works.is_empty() {
            return false;
        }
        let Some(id) = id_in(payload) else {
            return false;
        };
        match command_type {
            // NB: It is the shaders of the program that GL waits for, but a page seldom compiles others meanwhile.
            CommandType::LinkProgram => self.any_in_progress(gl, objects, now, |work| {
                matches!(work, Work::CompilesShader(_)) || work == Work::LinksProgram(id)
            }),
            CommandType::AttachShader
            | CommandType::BindAttribLocation
            | CommandType::DeleteProgram
            | CommandType::DetachShader
            | CommandType::TransformFeedbackVaryings
            | CommandType::UniformBlockBinding
            | CommandType::UseProgram
            | CommandType::ValidateProgram => {
                self.any_in_progress(gl, objects, now, |work| work == Work::LinksProgram(id))
            }
            CommandType::CompileShader => {
                self.any_in_progress(gl, objects, now, |work| work == Work::CompilesShader(id))
            }
            _ => false,
        }
    }

    /// Whether GL would have the synchronous call wait for the driver.
    pub fn hold_up_call(
        &mut self,
        gl: &GlFunctions,
        objects: &ObjectMap,
        call_type: SyncCallType,
        payload: &[u8],
        now: impl FnOnce() -> Instant,
    ) -> bool {
        if asks_for_completion(call_type, payload) {
            return false;
        }
        let Some(id) = id_in(payload) else {
            return false;
        };
        let awaited_work = match call_type {
            SyncCallType::GetActiveAttrib
            | SyncCallType::GetActiveUniform
            | SyncCallType::GetActiveUniformBlockName
            | SyncCallType::GetActiveUniformBlockivRobustANGLE
            | SyncCallType::GetActiveUniformsiv
            | SyncCallType::GetAttribLocation
            | SyncCallType::GetProgramInfoLog
            | SyncCallType::GetProgramiv
            | SyncCallType::GetProgramivRobustANGLE
            | SyncCallType::GetUniformBlockIndex
            | SyncCallType::GetUniformIndices
            | SyncCallType::GetUniformLocation
            | SyncCallType::GetUniformfvRobustANGLE
            | SyncCallType::GetUniformivRobustANGLE
            | SyncCallType::GetUniformuivRobustANGLE => Work::LinksProgram(id),
            SyncCallType::GetShaderInfoLog | SyncCallType::GetShaderiv | SyncCallType::GetShaderivRobustANGLE => {
                Work::CompilesShader(id)
            }
            _ => return false,
        };
        self.any_in_progress(gl, objects, now, |work| work == awaited_work)
    }

    pub fn is_empty(&self) -> bool {
        self.works.is_empty()
    }

    /// Asks the driver about the work that is awaited, and forgets what it is done with.
    fn any_in_progress(
        &mut self,
        gl: &GlFunctions,
        objects: &ObjectMap,
        now: impl FnOnce() -> Instant,
        is_awaited: impl Fn(Work) -> bool,
    ) -> bool {
        if !self.works.iter().any(|&(work, _)| is_awaited(work)) {
            return false;
        }
        let now = now();
        self.works.retain(|&(work, started_at)| {
            !is_awaited(work)
                || (now.saturating_duration_since(started_at) < LONGEST_WAIT_WITHOUT_BLOCKING
                    && !is_complete(gl, objects, work))
        });
        self.works.iter().any(|&(work, _)| is_awaited(work))
    }
}

fn is_complete(gl: &GlFunctions, objects: &ObjectMap, work: Work) -> bool {
    let (query, id) = match work {
        Work::CompilesShader(id) => (gl.get_shaderiv, id),
        Work::LinksProgram(id) => (gl.get_programiv, id),
    };
    let name = objects.lookup(id);
    // An object that the page deleted meanwhile is awaited by nothing.
    if name == 0 {
        return true;
    }
    let mut status = 1;
    // SAFETY: The caller made the context of the object current, and the status is room for the one value that GL writes.
    unsafe { query(name, GL_COMPLETION_STATUS_KHR, &raw mut status) };
    status != 0
}
