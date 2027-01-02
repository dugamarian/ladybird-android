/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Has the messages of a client wait while its WebGL commands are replayed in turns, between which the pages of every
//! client go on being scrolled and shown.

use super::CompositorCore;
use crate::host::{Timer, WebContentClientId};
use crate::webgl::host::WebGLHost;
use crate::webgl::pausing::Pause;
use ak::time::Duration;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{CreateWebglContext, WebglSyncCall};
use libipc_rust::wire::decode_message_header;
use libipc_rust::{Decoder, EndpointMessage};

/// How long it takes to look again for whether the driver or another thread is done.
const TIME_BETWEEN_LOOKS_AT_WORK_IN_BACKGROUND: Duration = Duration::from_milliseconds(1);

impl CompositorCore {
    /// Whether the next message of the client has to wait for WebGL. The host is woken for the client later if so.
    pub fn webgl_holds_up_message(&self, client: WebContentClientId, message_id: i32, bytes: &[u8]) -> bool {
        if self.webgl_contexts().is_replaying(client) {
            return true;
        }
        if self.raster().other_thread_calls_gl()
            && (message_id == CreateWebglContext::MESSAGE_ID || self.webgl_contexts().has_contexts(client))
        {
            self.webgl_goes_on_after(client, Some(Pause::AwaitsWorkInBackground));
            return true;
        }
        if message_id != WebglSyncCall::MESSAGE_ID || !self.sync_call_has_to_wait(client, bytes) {
            return false;
        }
        self.webgl_goes_on_after(client, Some(Pause::AwaitsWorkInBackground));
        true
    }

    fn sync_call_has_to_wait(&self, client: WebContentClientId, bytes: &[u8]) -> bool {
        let mut contexts = self.webgl_contexts();
        if !contexts.has_shaders_in_progress(client) {
            return false;
        }
        let mut decoder = Decoder::new(bytes, []);
        // NB: What cannot be decoded is dealt with as the message is handled.
        if decode_message_header(&mut decoder).is_err() {
            return false;
        }
        decoder.decode().is_ok_and(|message: WebglSyncCall| {
            contexts.sync_call_has_to_wait(self.raster(), client, message.canvas_id, &message.request)
        })
    }

    pub(super) fn webgl_goes_on_after(&self, client: WebContentClientId, pause: Option<Pause>) {
        let delay = match pause {
            None => return,
            Some(Pause::TurnIsOver) => Duration::default(),
            Some(Pause::AwaitsWorkInBackground) => TIME_BETWEEN_LOOKS_AT_WORK_IN_BACKGROUND,
        };
        self.host.schedule(Timer::WebGLGoesOn(client), delay);
    }

    pub(super) fn go_on_with_webgl(&self, client: WebContentClientId) {
        let _trace = crate::trace::section(c"Compositor: go on with WebGL");
        let result = self.webgl_contexts().go_on_replaying(self.raster(), client);
        self.webgl_context_was_used();
        match result {
            Ok(None) => self.client_work_queue_host.wake_client(client),
            Ok(pause) => self.webgl_goes_on_after(client, pause),
            Err(error) => self.host.web_content_misbehaved(client, error.0),
        }
    }

    pub fn forget_webgl_of_client(&self, client: WebContentClientId) {
        self.webgl_contexts().forget_client(client);
        self.host.destroy_timers(|timer| *timer == Timer::WebGLGoesOn(client));
    }
}
