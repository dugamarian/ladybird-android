#!/usr/bin/env python3
#
# Copyright (c) 2026, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#
# A made-up sign-in that goes the way a Shibboleth identity provider's SAML sign-in through an external app goes, to
# reproduce on a phone, without a real account, what the browser does with it. See README.md.
#
# Two sites: the service provider (the app's backend, "SP") and the identity provider ("IdP"). Give them different
# hosts, so that the browser treats them as different sites, as it does eHealth and the app's backend: by default
# http://127.0.0.1:PORT for the SP and http://localhost:PORT for the IdP. Everything is fake: no value means anything.
#
#   1. SP  GET  /sp/start                 sets the SP's session cookie (no SameSite attribute) and posts an
#                                         AuthnRequest to the IdP with a form that submits itself (SAML HTTP-POST).
#   2. IdP POST /idp/profile/SAML2/POST/SSO
#                                         sets JSESSIONID and redirects (302) to the flow:
#   3. IdP GET  /idp/profile/SAML2/POST/SSO;jsessionid=...?execution=e1s1
#                                         the page that offers the external app. The app is simulated: the page shows
#                                         the address that the app would send back, for `adb shell am start`.
#   4. IdP GET  ...?execution=e1s1&_eventId_proceed
#                                         what the app sends back. Answers with the client-storage page, a hidden form
#                                         that a script submits on load (document.form1.submit()).
#   5. IdP POST ...?execution=e1s2        answers with the SAML response page: a hidden form with SAMLResponse and
#                                         RelayState that submits itself on load (document.forms[0].submit()) to:
#   6. SP  POST /sp/acs                   checks the response and whether the SP's cookie came with the cross-site POST,
#                                         then redirects (303) to
#   7. SP  GET  /sp/complete              which hands the sign-in back to the app at testapp://signin/complete (302).
#
# Variants, chosen on the start page (?variant=...): the SP's redirect after the ACS can be 302, 303 or 307 (307 keeps
# the POST body, which the SP checks), the SAML form can open in a new window (target=_blank), and the hand-off to the
# app can be a redirect, an intent: link with a fallback, a script without user activation, or a button, and the SP can
# refuse the SAML POST that comes without its session cookie, which the browser may withhold from a cross-site POST when
# the cookie has no SameSite attribute.
#
# The server logs, and serves at /log, only methods, paths without values, statuses, body sizes and whether the cookies
# and fields it expects were there.

import argparse
import html
import json
import secrets
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler
from http.server import ThreadingHTTPServer

VARIANTS = {
    "default": "SP answers the SAML POST with 303, then hands off to testapp:// with a 302",
    "302": "SP answers the SAML POST with 302 (the browser follows it with GET)",
    "307": "SP answers the SAML POST with 307 (the browser repeats the POST with its body)",
    "blank": "the SAML response form has target=_blank (opens a new window without a tap)",
    "intent": "hand-off with an intent: link whose fallback is a web page",
    "script": "hand-off with location.href set by a script on load, without user activation",
    "button": "hand-off with a button that the user taps",
    "web": "no app hand-off: the sign-in ends on a page of the SP",
    "cookie": "the SP refuses the SAML POST without its own session cookie (set without a SameSite attribute)",
}

FAKE_SAML_RESPONSE = "PHNhbWxwOlJlc3BvbnNlIElEPSJmYWtlIi8+"  # <samlp:Response ID="fake"/>, base64


class Flow:
    def __init__(self, sp_origin, idp_origin, app_url):
        self.sp_origin = sp_origin.rstrip("/")
        self.idp_origin = idp_origin.rstrip("/")
        self.app_url = app_url
        self.lock = threading.Lock()
        self.events = []
        # The variant of each fake IdP session, which the IdP keeps on its side as a real one keeps its flow.
        self.sessions = {}

    def log(self, **event):
        event["time"] = round(time.time(), 3)
        with self.lock:
            self.events.append(event)
        print(json.dumps(event), flush=True)

    def reset(self):
        with self.lock:
            self.events.clear()


def describe_path(path):
    """The path with only the names of path parameters and query fields: the same idea as the browser's record."""
    parsed = urllib.parse.urlsplit(path)
    segments = []
    for segment in parsed.path.split("/"):
        name, _, parameters = segment.partition(";")
        if parameters:
            name += "".join(";" + parameter.split("=")[0] + "=<redacted>" for parameter in parameters.split(";"))
        segments.append(name)
    described = "/".join(segments)
    if parsed.query:
        fields = []
        for field in parsed.query.split("&"):
            field_name, equals, value = field.partition("=")
            keep = field_name == "execution" or field_name == "variant"
            fields.append(field_name + (("=" + (value if keep else "*")) if equals else ""))
        described += "?" + "&".join(fields)
    return described


def page(title, body, head="", onload=None):
    onload_attribute = f' onload="{html.escape(onload)}"' if onload else ""
    return f"""<!DOCTYPE html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>{html.escape(title)}</title>{head}</head>
<body{onload_attribute}>{body}</body></html>""".encode()


class Handler(BaseHTTPRequestHandler):
    flow: Flow = None
    server_version = "SignInSimulator/1"

    def log_message(self, format, *args):
        pass

    # --- helpers ---

    def cookies(self):
        jar = {}
        for part in self.headers.get("Cookie", "").split(";"):
            name, _, value = part.strip().partition("=")
            if name:
                jar[name] = value
        return jar

    def body(self):
        length = int(self.headers.get("Content-Length") or 0)
        return self.rfile.read(length) if length else b""

    def send(self, status, content=b"", content_type="text/html; charset=utf-8", headers=()):
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        if content or status == 200:
            self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(content)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(content)

    def record(self, status, **details):
        cookies = self.cookies()
        self.flow.log(method=self.command, host=self.headers.get("Host", ""), path=describe_path(self.path), status=status,
                      cookies=sorted(cookies.keys()), **details)

    def query(self):
        return urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query, keep_blank_values=True)

    def path_only(self):
        return urllib.parse.urlsplit(self.path).path

    # --- routing ---

    def do_GET(self):
        self.route()

    def do_POST(self):
        self.route()

    def route(self):
        path = self.path_only()
        if path == "/":
            return self.index()
        if path == "/log":
            return self.send(200, json.dumps(self.flow.events, indent=1).encode(), "application/json")
        if path == "/reset":
            self.flow.reset()
            return self.send(200, b"reset\n", "text/plain")
        if path == "/sp/start":
            return self.sp_start()
        if path.startswith("/idp/profile/SAML2/POST/SSO"):
            return self.idp_sso()
        if path in ("/sp/acs", "/sp/acs-again"):
            return self.sp_acs()
        if path == "/sp/complete":
            return self.sp_complete()
        if path == "/sp/done":
            self.record(200, cookie_present="sp_session" in self.cookies())
            return self.send(200, page("Signed in", "<h1>Signed in (simulated)</h1><p>The sign-in reached the service provider.</p>"))
        self.record(404)
        return self.send(404, b"not found\n", "text/plain")

    def index(self):
        links = "".join(
            f'<li><a href="{self.flow.sp_origin}/sp/start?variant={name}">{html.escape(name)}</a>: {html.escape(text)}</li>'
            for name, text in VARIANTS.items())
        body = f"""<h1>Sign-in simulator</h1>
<p>Each link starts a made-up SAML sign-in at the service provider ({html.escape(self.flow.sp_origin)}), which goes through the
identity provider ({html.escape(self.flow.idp_origin)}) and a simulated external app.</p><ul>{links}</ul>
<p><a href="/log">What the server saw</a> · <a href="/reset">Clear it</a></p>"""
        self.send(200, page("Sign-in simulator", body))

    # 1. The SP starts the sign-in: its session cookie, and an AuthnRequest posted to the IdP by a form that submits itself.
    def sp_start(self):
        variant = self.query().get("variant", ["default"])[0]
        if variant not in VARIANTS:
            variant = "default"
        relay_state = "ss:mem:" + secrets.token_hex(8)
        authn_request = "PHNhbWxwOkF1dGhuUmVxdWVzdCBJRD0iZmFrZSIvPg=="  # <samlp:AuthnRequest ID="fake"/>, base64
        body = f"""<noscript><p>Scripts are off. <button form="saml">Continue</button></p></noscript>
<form id="saml" method="post" action="{self.flow.idp_origin}/idp/profile/SAML2/POST/SSO">
<input type="hidden" name="RelayState" value="{relay_state}">
<input type="hidden" name="SAMLRequest" value="{authn_request}">
<input type="hidden" name="variant" value="{variant}">
</form>"""
        self.record(200, variant=variant)
        self.send(200, page("Redirecting", body, onload="document.forms[0].submit()"),
                  headers=[("Set-Cookie", "sp_session=fake-sp-session; Path=/; HttpOnly")])

    # 2. to 5. The IdP.
    def idp_sso(self):
        raw_path = urllib.parse.urlsplit(self.path).path
        session = raw_path.partition(";jsessionid=")[2] or self.cookies().get("JSESSIONID", "")
        query = self.query()
        execution = query.get("execution", [None])[0]

        if self.command == "POST" and execution is None:
            # 2. The AuthnRequest. A real IdP keeps the request; this one keeps the variant.
            fields = urllib.parse.parse_qs(self.body().decode(errors="replace"))
            variant = fields.get("variant", ["default"])[0]
            session = "FAKE" + secrets.token_hex(6).upper()
            self.flow.sessions[session] = variant
            location = f"{self.flow.idp_origin}/idp/profile/SAML2/POST/SSO;jsessionid={session}?execution=e1s1"
            self.record(302, saml_request="SAMLRequest" in fields, relay_state="RelayState" in fields, variant=variant)
            return self.send(302, headers=[("Location", location),
                                           ("Set-Cookie", f"JSESSIONID={session}; Path=/idp; HttpOnly")])

        variant = self.flow.sessions.get(session)
        if variant is None:
            self.record(400, known_session=False)
            return self.send(400, page("Session expired", "<h1>Unknown or expired session</h1><p>Start again from the simulator.</p>"))

        if self.command == "GET" and execution == "e1s1" and "_eventId_proceed" not in query:
            # 3. The page that offers the external app.
            return_url = f"{self.flow.idp_origin}/idp/profile/SAML2/POST/SSO;jsessionid={session}?execution=e1s1&_eventId_proceed"
            body = f"""<h1>Choose how to sign in</h1>
<p>In the real sign-in, the app (itsme) opens now and sends the browser back to the address below once you confirm.</p>
<p>Simulate the app with:</p>
<pre style="white-space:pre-wrap;word-break:break-all">adb shell am start -a android.intent.action.VIEW -c android.intent.category.BROWSABLE -d '{html.escape(return_url)}'</pre>
<p>or open the address from another app (a note or a message with the link in it):</p>
<p><a id="return" href="{html.escape(return_url)}" style="word-break:break-all">{html.escape(return_url)}</a></p>"""
            self.record(200, page="choose-app", variant=variant)
            return self.send(200, page("Choose how to sign in", body))

        if self.command == "GET" and execution == "e1s1":
            # 4. The external app sent the browser back. Shibboleth's client-storage page: a hidden form that a script
            #    submits on load, after it tried the page's local storage.
            body = f"""<noscript><p>Scripts are off. <button form="form1">Continue</button></p></noscript>
<form name="form1" id="form1" method="post" action="{self.flow.idp_origin}/idp/profile/SAML2/POST/SSO;jsessionid={session}?execution=e1s2">
<input type="hidden" name="csrf_token" value="_{secrets.token_hex(8)}">
<input type="hidden" name="shib_idp_ls_exception.shib_idp_session_ss" value="">
<input type="hidden" name="shib_idp_ls_success.shib_idp_session_ss" value="false">
<input type="hidden" name="_eventId_proceed" value="">
</form>
<script>
function doLoad() {{
  var success = false;
  try {{ localStorage.setItem("shib_idp_session_ss", "fake"); success = true; }} catch (e) {{
    document.form1["shib_idp_ls_exception.shib_idp_session_ss"].value = e.message; }}
  document.form1["shib_idp_ls_success.shib_idp_session_ss"].value = success;
  document.form1.submit();
}}
</script>"""
            self.record(200, page="client-storage", jsessionid_cookie="JSESSIONID" in self.cookies(), variant=variant)
            return self.send(200, page("Loading", body, onload="doLoad()"))

        if self.command == "POST" and execution == "e1s2":
            # 5. The SAML response, posted to the SP by a form that submits itself.
            fields = urllib.parse.parse_qs(self.body().decode(errors="replace"), keep_blank_values=True)
            target = ' target="_blank"' if variant == "blank" else ""
            body = f"""<noscript><p>Scripts are off. <button form="saml">Continue</button></p></noscript>
<form id="saml" method="post" action="{self.flow.sp_origin}/sp/acs?variant={variant}"{target}>
<input type="hidden" name="RelayState" value="ss:mem:{secrets.token_hex(8)}">
<input type="hidden" name="SAMLResponse" value="{FAKE_SAML_RESPONSE}">
</form>"""
            self.record(200, page="saml-response", storage_form="shib_idp_ls_success.shib_idp_session_ss" in fields,
                        csrf="csrf_token" in fields, variant=variant)
            return self.send(200, page("Loading", body, onload="document.forms[0].submit()"))

        self.record(400, unexpected=True)
        return self.send(400, page("Unexpected", "<h1>Unexpected request</h1>"))

    # 6. The SP's assertion consumer service.
    def sp_acs(self):
        variant = self.query().get("variant", ["default"])[0]
        content = self.body() if self.command == "POST" else b""
        fields = urllib.parse.parse_qs(content.decode(errors="replace"))
        has_response = "SAMLResponse" in fields and "RelayState" in fields
        cookie_present = "sp_session" in self.cookies()
        if self.path_only() == "/sp/acs" and variant == "307":
            self.record(307, saml_response=has_response, cookie_present=cookie_present, body_bytes=len(content), variant=variant)
            return self.send(307, headers=[("Location", f"{self.flow.sp_origin}/sp/acs-again?variant={variant}")])
        if self.command != "POST" or not has_response:
            self.record(400, saml_response=has_response, cookie_present=cookie_present, body_bytes=len(content), variant=variant)
            return self.send(400, page("No SAML response", "<h1>The SAML response did not arrive</h1>"))
        if variant == "cookie" and not cookie_present:
            # A service provider that keeps the sign-in's state in its own session: without the cookie it cannot match
            # the response to the request it made.
            self.record(400, saml_response=True, cookie_present=False, body_bytes=len(content), variant=variant)
            return self.send(400, page("Session lost", "<h1>The service provider's session cookie did not come with the SAML response</h1>"))
        status = 302 if variant == "302" else 303
        self.record(status, saml_response=True, cookie_present=cookie_present, body_bytes=len(content), variant=variant)
        return self.send(status, headers=[("Location", f"{self.flow.sp_origin}/sp/complete?variant={variant}")])

    # 7. The hand-off back to the app.
    def sp_complete(self):
        variant = self.query().get("variant", ["default"])[0]
        cookie_present = "sp_session" in self.cookies()
        app_url = self.flow.app_url.replace("{code}", secrets.token_hex(6))
        if variant == "web":
            self.record(302, cookie_present=cookie_present, variant=variant)
            return self.send(302, headers=[("Location", f"{self.flow.sp_origin}/sp/done")])
        if variant == "intent":
            fallback = urllib.parse.quote(f"{self.flow.sp_origin}/sp/done", safe="")
            scheme = urllib.parse.urlsplit(app_url).scheme or "testapp"
            location = f"intent://signin/complete#Intent;scheme={scheme};package=org.example.signin.simulator;S.browser_fallback_url={fallback};end"
            self.record(302, cookie_present=cookie_present, variant=variant)
            return self.send(302, headers=[("Location", location)])
        if variant == "script":
            body = f"""<p>Returning to the app...</p><script>window.onload = function() {{ location.href = {json.dumps(app_url)}; }};</script>"""
            self.record(200, cookie_present=cookie_present, variant=variant)
            return self.send(200, page("Returning to the app", body))
        if variant == "button":
            body = f"""<h1>Signed in</h1><p><a id="open-app" href="{html.escape(app_url)}" style="font-size:2em">Return to the app</a></p>"""
            self.record(200, cookie_present=cookie_present, variant=variant)
            return self.send(200, page("Return to the app", body))
        self.record(302, cookie_present=cookie_present, variant=variant)
        return self.send(302, headers=[("Location", app_url)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8800)
    parser.add_argument("--bind", default="0.0.0.0")
    parser.add_argument("--sp-origin", help="the SP's origin as the phone reaches it (default http://127.0.0.1:PORT)")
    parser.add_argument("--idp-origin", help="the IdP's origin as the phone reaches it (default http://localhost:PORT)")
    parser.add_argument("--app-url", default="testapp://signin/complete?code={code}",
                        help="where the sign-in hands back to the app; {code} becomes a random code. On a phone, a scheme "
                             "that an installed app opens shows the browser's offer to open it, e.g. "
                             "'mailto:signin@example.invalid?subject={code}'")
    arguments = parser.parse_args()
    Handler.flow = Flow(arguments.sp_origin or f"http://127.0.0.1:{arguments.port}",
                        arguments.idp_origin or f"http://localhost:{arguments.port}", arguments.app_url)
    server = ThreadingHTTPServer((arguments.bind, arguments.port), Handler)
    print(f"Sign-in simulator on port {arguments.port}: SP {Handler.flow.sp_origin}, IdP {Handler.flow.idp_origin}", file=sys.stderr, flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
