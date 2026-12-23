/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <LibCore/Timer.h>
#include <LibGfx/DrmRenderNode.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibIPC/TransportHandle.h>
#include <LibMediaClient/MediaServerControllerClient.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Forward.h>
#include <LibWebView/Options.h>
#include <LibWebView/WebContentClient.h>
#include <RequestServer/SiteBinding.h>

namespace WebView {

// How long a helper gets to answer a request that the browser waits for.
constexpr inline auto helper_response_timeout = AK::Duration::from_seconds(30);

// When a helper that is asked now has to have answered. A helper that the user debugs gets as long as it takes.
WEBVIEW_API MonotonicTime deadline_for_helper_response();

// Ends the helper at the other end of the connection, and closes the connection.
WEBVIEW_API void end_unresponsive_helper(IPC::ConnectionBase&);

// Asks a helper for something that the browser cannot go on without, such as a connection for another process. The
// browser's main thread waits for the response, so a helper that is running but never responds would stop the whole
// browser. Such a helper is ended instead, which is handled like a helper that crashed.
template<typename RequestType, typename ClientType, typename... Args>
OwnPtr<typename RequestType::ResponseType> send_sync_to_helper(ClientType& client, Args&&... args)
{
    auto deadline = deadline_for_helper_response();
    auto response = client.template send_sync_until<RequestType>(deadline, forward<Args>(args)...);
    // NB: A wait that ends before its deadline found the helper gone, which the connection handles by itself. A socket
    //     stays open until then, so the connection being open does not tell the two apart.
    if (!response && client.is_open() && MonotonicTime::now() >= deadline)
        end_unresponsive_helper(client);
    return response;
}

// Asks a helper as send_sync_to_helper() does, but the browser's main thread goes on meanwhile: the callback gets the
// response on that thread once it arrives, or none if the helper goes away first. This matters most for a helper that
// was just launched, which takes a while to start answering, while the browser has frames to show. A helper that does
// not respond in time is ended all the same.
template<typename RequestType, typename ClientType, typename... Args>
void send_to_helper_with_response(ClientType& client, Function<void(OwnPtr<typename RequestType::ResponseType>)> on_response, Args&&... args)
{
    auto deadline_timer = Core::Timer::create_single_shot(deadline_for_helper_response() - MonotonicTime::now(), [weak_client = client.template make_weak_ptr<ClientType>()] {
        if (auto client = weak_client.strong_ref(); client && client->is_open())
            end_unresponsive_helper(*client);
    });
    deadline_timer->start();
    client.template post_request_with_response<RequestType>([deadline_timer = move(deadline_timer), on_response = move(on_response)](auto response) mutable {
        deadline_timer->stop();
        on_response(move(response));
    },
        forward<Args>(args)...);
}

// How a helper hands out a connection to one of its clients, once it has answered.
using HelperConnectionCallback = Function<void(ErrorOr<IPC::TransportHandle>)>;

WEBVIEW_API ErrorOr<NonnullRefPtr<WebView::WebContentClient>> launch_web_content_process(BrowsingSession&, Web::PageId initial_page_id, Web::HTML::CrossProcessId root_navigable_id);

WEBVIEW_API ErrorOr<NonnullRefPtr<MediaClient::MediaServerControllerClient>> launch_media_server_process(u64 owner_child_id, IsPrivate);
WEBVIEW_API ErrorOr<NonnullRefPtr<AudioServerControlClient>> launch_audio_server_process(u64 owner_child_id, IsPrivate);
WEBVIEW_API ErrorOr<NonnullRefPtr<VideoDecoderServerControlClient>> launch_video_decoder_server_process(u64 owner_child_id, IsPrivate, Optional<Gfx::GpuDeviceIdentity> const&, Optional<Gfx::DrmRenderNode>);
WEBVIEW_API void shut_down_video_decoder_servers();
// A server that crashed or was ended by anything but the Browser counts towards keeping new VideoDecoderServers from
// launching for a while, as one found stuck does.
WEBVIEW_API void video_decoder_server_exited(u64 child_id, bool was_lost);
// The features are the Compositor's own, in the text form of PlatformFeatures::ProcessFeatures.
WEBVIEW_API ErrorOr<NonnullRefPtr<WebView::CompositorClient>> launch_compositor_process(ByteString const& platform_features);
// Serves the given site's partitions, or all partitions if site is empty.
WEBVIEW_API ErrorOr<NonnullRefPtr<Requests::RequestControlClient>> launch_request_server_process(ByteString const& cache_path, Optional<Utf16String> const& site, IsPrivate, HTTPDiskCacheMode);
WEBVIEW_API void apply_dns_settings(Requests::RequestControlClient&);

// Launches an ImageDecoder, which is listed with the given site, or with the given process if it serves no site.
WEBVIEW_API ErrorOr<NonnullRefPtr<ImageDecoderControlClient>> launch_image_decoder_process(u64 owner_child_id, IsPrivate, Optional<Utf16String> const& site);

// Launches a WebRTCClient that serves the given renderer alone, which talks to it over the returned handle, and ends any
// helper the renderer had before. The helper exits once that renderer's end of the transport is gone.
WEBVIEW_API ErrorOr<IPC::TransportHandle> launch_webrtc_client_process(WebContentClient&);

struct RequestServerClientConnection {
    IPC::TransportHandle handle;
    int client_id { -1 };
};

// A new client of the session's RequestServer with no site. The client uses the cookies of the given session, which
// must be the session of the process the client is for.
WEBVIEW_API ErrorOr<RequestServerClientConnection> connect_new_request_server_client(BrowsingSession&, RequestServer::SiteBinding);
// Names a tab's mix in the AudioServer. Every renderer and worker gets one of its own, and every process
// that plays on its behalf plays into the same mix.
WEBVIEW_API u64 allocate_audio_tab_id();
// Launches the AudioServer for a renderer if it has none, keeping its controller connection in the given slot. The
// server is listed with the renderer's process, which the owner child ID names.
WEBVIEW_API ErrorOr<void> ensure_audio_server_is_running(RefPtr<AudioServerControlClient>& controller, u64 owner_child_id, IsPrivate);
// Connects a new client to a running AudioServer as a member of the given tab's mix, or fails without launching
// another, so that whoever launched the server can tell its replacement what it needs to know first. The callback gets
// the connection once the server answers.
WEBVIEW_API void connect_new_audio_server_client(AudioServerControlClient& controller, u64 audio_tab_id, HelperConnectionCallback);
// Launches the CameraServer for a renderer if it has none, keeping its controller connection in the given slot. The
// server is listed with the renderer's process, which the owner child ID names.
WEBVIEW_API ErrorOr<void> ensure_camera_server_is_running(RefPtr<CameraServerControlClient>& controller, u64 owner_child_id, IsPrivate);
// Connects a new client to a running CameraServer as a member of the given tab, or fails without launching another, so
// that whoever launched the server can tell its replacement what it needs to know first.
WEBVIEW_API ErrorOr<IPC::TransportHandle> connect_new_camera_server_client(CameraServerControlClient& controller, u64 tab_id);
// Launches a ScreenCaptureServer for a renderer, listed with the renderer's process, which the owner child ID names. A
// headless browser, and one that runs tests, gets one whose sources are synthetic.
WEBVIEW_API ErrorOr<NonnullRefPtr<ScreenCaptureServerControlClient>> launch_screen_capture_server_process(u64 owner_child_id, IsPrivate);
// Whether the ScreenCaptureServers that this launches have synthetic sources.
WEBVIEW_API bool screen_capture_server_uses_synthetic_sources();
// Launches the MediaServer for a renderer if it has none, keeping its controller connection in the slot that the
// renderer's client gives while it is there, and connects a new client to it. The server gets its AudioServer
// connection through connect_audio_server, and its VideoDecoderServer from the Browser, which launches one for it on
// request. Both servers it launches are listed with the renderer's process, which the owner child ID names. The
// callback gets the connection once the server answers.
struct MediaServerClientConnection {
    IPC::TransportHandle handle;
    int client_id { -1 };
};
using MediaServerControllerSlot = Function<RefPtr<MediaClient::MediaServerControllerClient>*()>;
WEBVIEW_API void connect_new_media_server_client(MediaServerControllerSlot, u64 owner_child_id, IsPrivate, Function<void(HelperConnectionCallback)> connect_audio_server, Function<void(ErrorOr<MediaServerClientConnection>)> on_connected);

}
