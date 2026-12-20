#!/usr/bin/env node
//
// Copyright (c) 2026, the Ladybird developers.
//
// SPDX-License-Identifier: BSD-2-Clause
//
// Runs the simulated sign-in of saml_flow_server.py in a reference browser (Playwright's Chromium), the way the phone
// goes through it: the sign-in starts in one tab, the external app sends the browser back to the identity provider in a
// NEW tab, and that tab has to go on by itself through the hidden forms to the service provider and the app. It checks
// what the server saw at each step, so that a run in Ladybird on the phone can be compared with it step by step.
//
//   python3 saml_flow_server.py --port 8800 &
//   node check_flow.js [--port 8800] [variant ...]
//
// Needs the playwright module (require("playwright")) and its Chromium.

const { chromium } = require("playwright");

const arguments_ = process.argv.slice(2);
let port = 8800;
const variants = [];
for (let i = 0; i < arguments_.length; ++i) {
    if (arguments_[i] === "--port") port = Number(arguments_[++i]);
    else variants.push(arguments_[i]);
}
const sp = `http://127.0.0.1:${port}`;
const idp = `http://localhost:${port}`;

// What the server must see, in order, once the external app has sent the browser back. Each step: method, the start of
// the described path, status, and fields of the server's record that must hold.
const sso = "/idp/profile/SAML2/POST/SSO;jsessionid=<redacted>";
const afterReturn = {
    default: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage", jsessionid_cookie: true }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response", storage_form: true }],
        ["POST", "/sp/acs?variant=default", 303, { saml_response: true }],
        ["GET", "/sp/complete?variant=default", 302, {}],
    ],
    302: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage" }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response" }],
        ["POST", "/sp/acs?variant=302", 302, { saml_response: true }],
        ["GET", "/sp/complete?variant=302", 302, {}],
    ],
    307: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage" }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response" }],
        ["POST", "/sp/acs?variant=307", 307, { saml_response: true }],
        ["POST", "/sp/acs-again?variant=307", 303, { saml_response: true }],
        ["GET", "/sp/complete?variant=307", 302, {}],
    ],
    blank: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage" }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response" }],
        ["POST", "/sp/acs?variant=blank", 303, { saml_response: true }],
        ["GET", "/sp/complete?variant=blank", 302, {}],
    ],
    intent: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage" }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response" }],
        ["POST", "/sp/acs?variant=intent", 303, { saml_response: true }],
        ["GET", "/sp/complete?variant=intent", 302, {}],
    ],
    script: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage" }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response" }],
        ["POST", "/sp/acs?variant=script", 303, { saml_response: true }],
        ["GET", "/sp/complete?variant=script", 200, {}],
    ],
    button: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage" }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response" }],
        ["POST", "/sp/acs?variant=button", 303, { saml_response: true }],
        ["GET", "/sp/complete?variant=button", 200, {}],
    ],
    cookie: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage" }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response" }],
        ["POST", "/sp/acs?variant=cookie", 303, { saml_response: true, cookie_present: true }],
        ["GET", "/sp/complete?variant=cookie", 302, {}],
    ],
    web: [
        ["GET", `${sso}?execution=e1s1&_eventId_proceed`, 200, { page: "client-storage" }],
        ["POST", `${sso}?execution=e1s2`, 200, { page: "saml-response" }],
        ["POST", "/sp/acs?variant=web", 303, { saml_response: true }],
        ["GET", "/sp/complete?variant=web", 302, {}],
        ["GET", "/sp/done", 200, {}],
    ],
};

async function serverLog() {
    const response = await fetch(`${sp}/log`);
    return response.json();
}

function matches(event, [method, path, status, fields]) {
    if (event.method !== method || event.status !== status || !event.path.startsWith(path)) return false;
    return Object.entries(fields).every(([name, value]) => event[name] === value);
}

async function waitFor(condition, timeout = 8000) {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
        if (await condition()) return true;
        await new Promise(resolve => setTimeout(resolve, 100));
    }
    return false;
}

async function run(browser, variant) {
    await fetch(`${sp}/reset`);
    const context = await browser.newContext();
    const handOffs = [];
    // Hand-offs to the app: navigations to a scheme that is not the web's, which the browser gives to the system.
    const watch = page => {
        page.on("request", request => {
            const url = request.url();
            if (!url.startsWith("http")) handOffs.push(url.split(":")[0]);
        });
        page.on("framenavigated", frame => {
            const url = frame.url();
            if (url && !url.startsWith("http") && !url.startsWith("about:") && !url.startsWith("chrome-error:")) handOffs.push(url.split(":")[0]);
        });
    };
    context.on("page", watch);

    // The sign-in starts in a tab of its own, as when the app opens the browser.
    const first = await context.newPage();
    await first.goto(`${sp}/sp/start?variant=${variant}`);
    await first.waitForURL(/execution=e1s1$/, { timeout: 8000 });
    const returnUrl = await first.getAttribute("#return", "href");
    const failures = [];
    if (!returnUrl || !returnUrl.startsWith(idp)) failures.push("the identity provider did not offer the app");

    // The external app sends the browser back: a new tab, without any user activation in it.
    const back = await context.newPage();
    await back.goto(returnUrl, { waitUntil: "commit" });

    const expected = afterReturn[variant];
    const reached = await waitFor(async () => {
        const events = await serverLog();
        const start = events.findIndex(event => event.path.includes("_eventId_proceed"));
        return start >= 0 && events.length - start >= expected.length;
    });
    if (variant === "button") {
        await waitFor(async () => (await serverLog()).some(event => event.path.startsWith("/sp/complete")));
        const pages = context.pages();
        await pages[pages.length - 1].click("#open-app").catch(() => {});
    }
    await new Promise(resolve => setTimeout(resolve, 1000));

    const events = await serverLog();
    const start = events.findIndex(event => event.path.includes("_eventId_proceed"));
    const after = start >= 0 ? events.slice(start) : [];
    if (!reached) failures.push(`only ${after.length} of ${expected.length} steps after the return`);
    expected.forEach((step, index) => {
        if (!after[index] || !matches(after[index], step))
            failures.push(`step ${index + 1}: expected ${step[0]} ${step[1]} ${step[2]}, saw ${after[index] ? `${after[index].method} ${after[index].path} ${after[index].status}` : "nothing"}`);
    });
    const acs = after.find(event => event.path.startsWith("/sp/acs"));
    const spCookie = acs ? acs.cookies.includes("sp_session") : null;
    const leaks = JSON.stringify(events).match(/PHNhbWxw|ss:mem:|FAKE[0-9A-F]{6}/g);
    if (leaks) failures.push(`the server's record holds values: ${[...new Set(leaks)].join(", ")}`);

    const handOff = [...new Set(handOffs)].join(",") || "none";
    // In the target=_blank variant the hand-off happens in the new window, which Chromium closes as soon as it has given
    // the address to the system, before Playwright sees it: there the server's steps are what count.
    if (["default", "302", "307", "script", "button", "cookie"].includes(variant) && !handOffs.includes("testapp"))
        failures.push("no hand-off to testapp: was seen");
    if (variant === "intent" && !handOffs.includes("intent"))
        failures.push("no intent: hand-off was seen");

    await context.close();
    return { variant, ok: failures.length === 0, steps: after.length, spCookieOnCrossSitePost: spCookie, handOff, failures };
}

(async () => {
    const browser = await chromium.launch();
    const names = variants.length ? variants : Object.keys(afterReturn);
    let failed = 0;
    for (const variant of names) {
        if (!afterReturn[variant]) {
            console.log(`${variant}: unknown variant`);
            ++failed;
            continue;
        }
        let result;
        try {
            result = await run(browser, variant);
        } catch (error) {
            result = { variant, ok: false, failures: [String(error.message || error).split("\n")[0]] };
        }
        if (!result.ok) ++failed;
        console.log(`${result.ok ? "PASS" : "FAIL"} ${variant}: steps after return=${result.steps}, SP cookie on the cross-site POST=${result.spCookieOnCrossSitePost}, hand-off=${result.handOff}`);
        for (const failure of result.failures) console.log(`    ${failure}`);
    }
    await browser.close();
    process.exit(failed ? 1 : 0);
})();
