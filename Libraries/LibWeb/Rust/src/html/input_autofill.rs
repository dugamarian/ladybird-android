/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A password manager filling an input element, which counts as the user changing its value.

use crate::dom::node::NodeCell;
use crate::editing::history::forget_steps_for;
use crate::html::input_interaction::UserInputValue;
use crate::html::input_interaction::commit_pending_changes;
use crate::html::input_interaction::user_interaction_did_change_input_value;
use crate::html::text_control::INPUT_HAS_UNCOMMITTED_CHANGES;
use crate::html::text_control::set_value_was_last_changed_by_user_edit;
use crate::html::text_control::text_control_core;

crate::stage::main_thread_ffi_entries!(without_host);

/// Forgets the undo history of `input`, an input element, which a password manager is about to fill.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_will_autofill(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
    // INTEROP: Browsers forget the undo history of a text control that they fill.
    forget_steps_for(&mut main_thread, input);
}

/// Fires the events of a value that a password manager filled into `input`, an input element, once the value is set.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_did_autofill(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
    set_value_was_last_changed_by_user_edit(&mut main_thread, input, true);

    // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
    // NB: Filling a field changes its value and commits the change at once.
    text_control_core(&input).set(INPUT_HAS_UNCOMMITTED_CHANGES, true);
    user_interaction_did_change_input_value(&mut main_thread, input, UserInputValue::NotTyped);
    commit_pending_changes(&mut main_thread, input);
}
