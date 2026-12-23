/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The requests that the Android port added to HubServer.ipc. Every platform builds them, as the endpoint has them,
//! but only the Android UI sends them. Operations.cpp and ViewAndroid.cpp supply their native operations.

unsafe extern "C" {
    pub fn hub_android_view_page_content_unavailable(view_id: u64, request_id: u64);
    pub fn hub_android_view_full_screenshot_unavailable(view_id: u64, request_id: u64);
}

/// The handlers of these requests, for the `Handler` implementation in `commands`, where the other commands' macros
/// are.
macro_rules! android_commands {
    () => {
        fn site_permission_decisions(
            &mut self,
            message: messages::SitePermissionDecisions,
        ) -> Result<messages::SitePermissionDecisionsResponse, Misbehavior> {
            Ok(message.apply())
        }

        application_commands! {
            set_site_permission_decision => SetSitePermissionDecision,
            clear_browsing_data => ClearBrowsingData,
            media_pause_all => MediaPauseAll,
            media_resume_paused => MediaResumePaused,
            set_upgrades_to_https => SetUpgradesToHttps,
            platform_authenticator_set_state => PlatformAuthenticatorSetState,
            platform_authenticator_user_verified => PlatformAuthenticatorUserVerified,
        }

        view_commands! { find {
            view_allow_host_without_https => ViewAllowHostWithoutHttps,
            view_did_return_from_authentication_app => ViewDidReturnFromAuthenticationApp,
            view_autofill => ViewAutofill,
            view_download_url => ViewDownloadUrl,
        }}

        fn view_set_shown_above_viewport(
            &mut self,
            message: messages::ViewSetShownAboveViewport,
        ) -> Result<(), Misbehavior> {
            if message.height < 0 {
                return Ok(());
            }
            if let Some(view) = self.browser.find(message.view_id) {
                message.apply(view);
            }
            Ok(())
        }

        // The UI waits for an answer to these, which it gets even where the view is gone.
        fn view_request_page_content(&mut self, message: messages::ViewRequestPageContent) -> Result<(), Misbehavior> {
            if let Some(view) = self.browser.find(message.view_id) {
                message.apply(view);
            } else {
                // SAFETY: The call only sends a message to the UI.
                unsafe {
                    crate::android::hub_android_view_page_content_unavailable(message.view_id, message.request_id)
                };
            }
            Ok(())
        }

        fn view_take_full_screenshot(&mut self, message: messages::ViewTakeFullScreenshot) -> Result<(), Misbehavior> {
            if let Some(view) = self.browser.find(message.view_id) {
                message.apply(view);
            } else {
                // SAFETY: The call only sends a message to the UI.
                unsafe {
                    crate::android::hub_android_view_full_screenshot_unavailable(message.view_id, message.request_id)
                };
            }
            Ok(())
        }
    };
}
