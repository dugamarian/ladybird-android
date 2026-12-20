# Sign-in simulator

A made-up SAML sign-in that goes the way a Shibboleth identity provider's sign-in through an external app (such as eHealth's
through itsme) goes, to check on a phone, without a real account, what the browser does with each step:

1. The service provider (SP, the app's backend) sets its session cookie, which has no SameSite attribute, and posts an
   AuthnRequest to the identity provider (IdP) through a hidden form that submits itself (SAML HTTP-POST binding).
2. The IdP redirects (302) to `/idp/profile/SAML2/POST/SSO;jsessionid=…?execution=e1s1`, a page that offers the app.
3. The app sends the browser back to `…?execution=e1s1&_eventId_proceed`, as an ordinary link (`ACTION_VIEW`) from
   another app. The browser opens it in a new tab.
4. That address answers with Shibboleth's client-storage page: a hidden form that a script submits on load.
5. The POST answers with the SAML response page: a hidden form with `SAMLResponse` and `RelayState` that submits itself
   to the SP, a different site.
6. The SP's assertion consumer service redirects (303, 302 or 307) to a page that hands the sign-in back to the app
   (`testapp://signin/complete?code=…`).

Steps 3 to 6 happen without a tap: the pages are blank or nearly blank while they submit, as in the real sign-in. A
browser that stops on one of them shows a white page. Nothing in the simulator is real: the session, the SAML messages
and the code are random or fixed placeholders.

The variants, chosen on the start page:

| Variant   | What changes                                                                                 |
|-----------|----------------------------------------------------------------------------------------------|
| `default` | SP answers the SAML POST with 303, then hands off to `testapp://` with a 302                  |
| `302`     | SP answers with 302 (followed with GET)                                                       |
| `307`     | SP answers with 307 (the POST is repeated with its body, which the SP checks)                 |
| `blank`   | the SAML response form has `target=_blank`, so it opens a new window without a tap           |
| `intent`  | the hand-off is an `intent:` link whose fallback is a web page                                |
| `script`  | the hand-off is `location.href` set by a script on load, without user activation              |
| `button`  | the hand-off is a link that the user taps                                                     |
| `cookie`  | the SP refuses the SAML POST that comes without its session cookie                            |
| `web`     | no hand-off: the sign-in ends on a page of the SP                                             |

The server logs, and serves at `/log`, only methods, paths without values, statuses, body sizes and whether the cookies
and fields it expects came. `/reset` clears it.

## In a reference browser

```sh
python3 saml_flow_server.py --port 8800 &
node check_flow.js            # or: node check_flow.js default cookie
```

`check_flow.js` runs each variant in Playwright's Chromium: the sign-in starts in one tab, the return from the app opens
in a new tab, and the script checks the server's steps after the return and the hand-off to the app. Every variant passes
there. Chromium sends the SP's cookie with the cross-site SAML POST because the cookie is less than two minutes old
(Chromium's exception for cookies without a SameSite attribute); after that, it withholds it too.

## On the phone

The SP is `http://127.0.0.1:8800` and the IdP `http://localhost:8800`: two sites for the browser, as eHealth and the
app's backend are. With the phone connected over USB:

```sh
python3 saml_flow_server.py --port 8800
adb reverse tcp:8800 tcp:8800
```

1. In Vedalia, Settings → Sign-in diagnostics → turn on the record.
2. Open `http://127.0.0.1:8800/` and choose a variant. The page that offers the app shows the address that the app would
   send back.
3. Send it as the app would, from the computer:

   ```sh
   adb shell am start -a android.intent.action.VIEW -c android.intent.category.BROWSABLE -d '<the address>'
   ```

   (Leave out the package, so that Android chooses the default browser, as itsme's return does.)
4. Watch whether the new tab gets past the blank pages. `http://127.0.0.1:8800/log` shows how far the server got: in a
   browser that works, the last step of the `default` variant is `GET /sp/complete … 302`.
5. The hand-off back to the app comes from forms that submitted themselves, without a tap, so the browser does not open
   the app by itself: it asks, in the window it shows for the other links that open an app ("Open in …?"), and opens
   it only if the user taps **Open**. A page whose offer the user turned down gets only a message at the bottom of the
   screen after that. No app opens `testapp:`, so there is nothing to offer and the record says
   `external-offer-skipped … reason=no-app-opens-it`. To see the offer, hand back to an app that the phone has, for
   example an email app:

   ```sh
   python3 saml_flow_server.py --port 8800 --app-url 'mailto:signin@example.invalid?subject={code}'
   ```
6. Settings → Sign-in diagnostics → Share the record, then turn the record off and delete it.

The simulator runs over plain HTTP on the phone's own loopback. If the browser's HTTPS-first mode refuses it, turn that
mode off for the test. The eHealth-specific handling of the return (`AuthenticationReturn.kt`) only applies to
`https://www.ehealth.fgov.be` and to itsme's package: the simulator goes through the path that every other site and app
takes, and the record of a real sign-in shows the eHealth path.
