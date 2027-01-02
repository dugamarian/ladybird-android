# Changelog

All notable changes to Ladybird for Android, the unofficial Android port of the [Ladybird](https://ladybird.org)
browser. Versions follow `major.minor.patch`, with a fourth number for a fix between two of them, and stay below 1.0
while the port is in alpha. [Documentation/BuildInstructionsAndroid.md](../../Documentation/BuildInstructionsAndroid.md)
explains how releases are made.

## Unreleased

### Added
- **Summarize** shows a Romanian or English summary in a panel over the page, which you can leave open, drag up or
  shrink to its header while you read. It's made for scientific articles: question, methods and sample, results with
  their figures, limitations and conclusion. It uses Google's Gemini API, free with a key from Google AI Studio, and
  shows the summary while Gemini writes it. If a model is slow or overloaded, or its free requests are used up, the
  browser asks the next one, and goes with the first to answer. Tap a point to read the article's own words for it,
  and **Show in the page** to go there. The browser marks the points whose quote or figures it doesn't find in the
  article. Below the summary, you can ask Gemini more about the article, one question after another. The answers have
  quotes to tap too, and a mark where they're general knowledge rather than from the article. The panel also says when
  an article is a preprint, and when the page showed only the abstract, for which it looks for the full text in Europe
  PMC by DOI. Gemma 4 E2B can summarize on the device instead (a 2.6 GB download), even offline, but takes minutes for
  a long article, and doesn't answer questions. The panel's menu switches between the two, and changes or removes the
  key and the model. Summaries and answers can still be wrong and can't read figures or PDF files.
- The new tab page shows your favorites. Add the current page from the menu or enter an address with the + tile.
  Long-press a favorite to edit or remove it.
- Favorites that match what you type in the address bar appear before bookmarks and history in regular tabs.
  You can turn off **Suggest favorites as you type** in **Settings → General**.
- **Settings → General → Keep address bar visible** keeps the page at the same height as you scroll.
- Ladybird hides common cookie banners by default without clicking a consent button. Turn off **Hide cookie
  banners** in **Settings → Privacy and security** to choose for yourself. To disable filtering just for the
  current site, tap the icon by the address. This also pauses ad and tracker blocking on that site.
- The developer tools can show the compositor's layers. **Show compositor layers** outlines each layer on the page and
  flashes the parts that each frame draws again. A box in the corner says why a page has a single layer and which
  layers were drawn again most often, names the elements that made them, and says why they had to be drawn again. It
  also tells how evenly frames reach the display, how many came late, and what each part of drawing them took, over
  the last second, the last five seconds and since you tapped **Reset**, and names what kept the browser from drawing.
- A system trace, such as one recorded with **System Tracing** in Android's developer options, shows what the
  compositor does for each frame, and which refresh of the display each frame is for.
- Downloads go on when you switch to another app. A notification shows how they go, with buttons to pause or cancel
  them, and while you're in another app, one says when a file is ready, or a download failed or paused. **Download
  settings**, at the bottom of the downloads page, lead to these notifications and to the connections per download.

### Changed
- **Translate page** works on every phone, with a translator that comes with the app (Google's ML Kit) instead of the one
  that only some phones have. That one could keep asking to download a language it already had. The app downloads the
  languages a page takes itself, about 30 MB each, and translates the page as soon as they're there. Pages are still
  translated on the phone, and the text isn't sent anywhere. A sentence with links or bold words in it is translated as
  a whole, rather than in pieces.
- The message that offers to undo closing a tab goes after 2 seconds rather than 5. **Recently closed tabs** in the menu
  still opens the tab again after that.
- Pages from your browsing history appear as suggestions only once you start typing in the address bar.
- The address bar is at the bottom of the screen, in reach of the thumb, as in Safari. The menu opens up from it, and
  the suggestions list up from it too, the best one nearest to it. The keyboard covers it while you type into the page.
- The address bar has a plainer look. It takes the color of the page area, light or dark, instead of indigo, with thinner
  icons and a flat address field, and is a little lower, which leaves more room for the page. It shows only the site,
  such as `example.org`. Tap it for the whole address. Sites that set a color still color the bar, and incognito keeps
  its own.
- The address bar slides away as you scroll down and returns when you scroll up. It stays in view on pages that
  fit the screen or have a bar pinned to the bottom, such as a checkout panel.
- Pages start below the clock and battery. When a site's header stays pinned to the top, its background color fills
  the status bar. When there's no pinned header, content scrolls under the clock and battery.
- Pages scroll more smoothly. Each frame waits a moment for the finger's newest movement, so that none shows no movement
  and the next one twice as much.
- A flick scrolls on in the process that draws the page, in step with the display, rather than by steps that the app
  sends it. Another flick in the same direction while the page still scrolls makes it go faster still, more so the
  faster it went, as in Safari.
- A finger that touches a page that still scrolls on from a flick moves it at once, as in Android's own lists. The page
  used to stand still for two or three refreshes of the display in the middle of one flick after another, until the
  finger had gone far enough to tell a scroll from a tap.
- Scrolling feels as it does in Safari on an iPhone. A flick glides on for longer and slows down gently to a stop.
- Pages, and the boxes in them that scroll, stretch past their edges as you pull them there, harder the further you
  pull, and spring back once you let go. A flick that reaches an edge bounces off it. A page only stretches sideways if
  it scrolls sideways.
- Pulling down a page at its top to refresh it stretches the page down, with the indicator in the space above it. The
  phone ticks once you have pulled far enough.
- The display refreshes as fast as it can while you scroll, and until a flick has come to rest.
- Scrolling moves evenly from one refresh of the display to the next. Each frame is drawn for one refresh and shown at
  that one, where frames used to be shown as soon as they were ready, some a refresh early and some a refresh late.
  As in other apps, what you see follows the finger one refresh later than it could.
- What is about to scroll into view is drawn ahead, a part after each frame. Frames were late when a new row of the page
  came into view, about ten times a second.
- Pages where a lot moves as you scroll, such as those that present a product, have far less of them drawn again.
  Buttons and bars of frosted glass, boxes that stick inside others that stick, boxes that a script moves, scales or
  fades, and sections that it widens or uncovers bit by bit keep what was drawn of them. Each step of a scroll used to
  draw them again, along with what is around them, which could take longer than a display leaves for a frame that
  refreshes 120 times a second.
- Animations that a script runs over much of a page take far less drawing. The page used to be drawn into the squares that
  scrolling reuses, and then onto the screen, though the next picture of the animation needed other squares. It's now
  drawn onto the screen at once, until the animation rests.
- Pages that draw many arcs and circles into a canvas, or that keep reading its pixels, changing them and putting them
  back, take far less time for it. On recent Pixel phones the processor used to draw each arc and other round shapes, and
  a page waited for the graphics chip each time it read pixels that it had only just put there itself.
- Pages with many pictures or shapes that fade, or that are cut to a shape, scroll and animate with far less work for the
  graphics chip. Each of them used to be drawn on a sheet of its own first, and so was the page as a whole. Now they're
  drawn into the page at once wherever that looks the same.
- Pages with frosted glass, such as the buttons over the pictures of a product that scroll along with them, take far
  less work for each frame to draw. The blur behind the glass is as exact as before. What a page moves below frosted
  glass is no longer drawn twice, and what it moves by less than shows is not drawn again.
- A page that animates has more of each refresh of the display to draw its next frame in. It used to hear of the refresh
  only once the browser was done drawing the frame before, often 3 ms late. Working out the styles of what moves waits
  less for the slow cores of a phone, too, as no thread takes on much at once.
- Pages whose scripts move, fade or recolor many elements in every frame take less work for each of them. The numbers a
  script writes into a style are read straight from its text, and an element that only moves or fades no longer has
  everything else about its place on the page worked out again.
- **Show frame rate** in the developer tools counts the frames that the display showed, rather than those that the
  page drew, and tells how often the display refreshes.
- The processes that load, lay out and draw pages use memory as the app does. They used to clear each block of memory
  before using it, and hand a large one back to Android as soon as they freed it, only to ask for it again for the next
  one. The threads that lay out a page also wait less for each other to get memory.
- The processes that run each site's pages and decode its images run on the processor cores of the app on screen, as
  the rest of the browser does. They used to run with foreground work, which a phone may keep off its fastest cores.
- **Block new code in pages** is off by default, so pages run JavaScript and WebAssembly faster. It turns off the
  engines that compile them as they run, where most attacks on browsers are found, so turn it on under **Settings →
  Advanced** for more protection. A choice you made before stays.
- The downloads page shows downloads while they go, with their progress, size and time left, and pauses, resumes,
  cancels or retries them. It groups them by day, searches them by name or site, and filters them by kind, such as
  videos, images or documents. A file that was moved or deleted since shows as not found, and each download's menu
  opens, shares or deletes the file, copies its link, or downloads it again. When notifications are off, the page
  offers to turn them on.
- Ladybird asks whether to keep a file that can install an app, or a page's second download, as soon as the download
  starts, rather than once it is done.
- **Download link** downloads with the site's cookies, as a download that the page starts does, so a link that needs
  you to be signed in to the site gets the file.
- A vertical drag scrolls immediately, without waiting for the page to answer.
- The Ladybird engine as of the evening of 22 December 2026, which frees the memory of hidden tabs sooner.
- The fixes of Ladybird 2026.52.1, released on 27 December 2026. Drawings in a page, such as charts, are only made once
  something shows them, which saves work on pages that redraw them often.

### Fixed
- Page content stays out of the clock and battery area when a site pins a toolbar inside a collapsed or
  screen-sized container, leaves only its navigation row visible or lets taps pass through the toolbar.
- Swiping sideways changes slides in galleries controlled by JavaScript. Swiping up or down over the same gallery
  still scrolls the page.
- What you look at stays where it is on the screen when something above it on the page changes its height, as in Chrome.
  On sites whose header folds up as you scroll down and unfolds as you scroll up, text and pictures jumped by the height
  of what folds each time you turned around, and seemed to shake as you scrolled up and down quickly. A page can opt out
  with the CSS property `overflow-anchor`.
- Pages keep up with the finger while a site's header folds or unfolds. Each step of it moves the whole page, so that all
  that shows was drawn again in one go, for which the page stood still for two or three refreshes of the display and then
  leapt, several times until the header was folded. The browser now goes on scrolling what it drew before, while it draws
  the page anew a few parts at a time.
- Pages with 3D graphics, or with moving backgrounds and effects drawn with WebGL, no longer stutter and shake while
  these run. For each of their pictures, the process that scrolls the page waited until the graphics chip had drawn it,
  and then copied it out of the chip's memory and back in, for which the page stood still for two or three refreshes of
  the display. It now shows the picture that the chip drew, once it is done, and goes on scrolling until then. What the
  browser draws also goes ahead of WebGL on the chip, where the phone can do that.
- Pages scroll evenly past a 3D view, such as a product that turns as you scroll or drag. Each time it began to move or
  came to rest, a few frames in a row had everything around it drawn again.
- A page scrolls more evenly while a 3D view on it loads. The process that scrolls the page prepared the view's pictures
  and waited for the graphics driver to build its shaders, all in one go. Both now happen in the background, and the rest
  is done a little at a time between the frames of the page.
- In dark mode, a light site that Ladybird darkens no longer shows a white strip behind the clock and battery as you
  scroll it, where the site has no background of its own. The clock and battery turn light over such a site.
- A tab stays loaded while you use a window that it opened, such as one to sign in with Google. With many tabs open, the
  tab could be unloaded after two seconds, and the window then had nowhere to hand the sign-in to and stayed blank.
- When itsme returns to an eHealth sign-in, the browser keeps the waiting tab when available. It can
  ask to reopen the requesting app, such as Helena, even if Android or the sign-in page opened a
  new tab for the SAML form.
- When an article pins a reading progress indicator to the top, text stays out of the clock and battery
  area. The status bar follows the color of a pinned panel below the indicator, or the track when it is alone.
- A link to a site whose app is installed, such as YouTube, or itsme when you sign in with it, asks to open the app.
  Cancel to stay in the browser. Links within a site, and addresses you type, stay in the browser.
- Links to apps open the app when it's installed. Android hid most apps from the browser, so a link that names a web
  page to fall back on, as those of WhatsApp, YouTube or Maps do, opened that page instead, and the browser couldn't
  name the app it asked about. A link to an app that isn't installed and names no page opens the app's store page.
- A link that leads to a page that then opens an app, such as a wa.me link, asks to open the app. The page was
  stopped from opening it, as nothing had been tapped on it.
- Cloudflare's "Verifying you are human" check no longer reloads itself without end. The User-Agent names
  Ladybird again next to Chrome, so the check no longer sees a Chrome that does not behave like Chrome.
- Scrolling up or down over a row of cards that scrolls sideways, such as the galleries on apple.com/iphone, scrolls
  the page. The finger used to move the cards instead, and the page only scrolled from a part of it without them. A
  finger that starts off close to straight up or down, or straight across, now keeps to that direction until it lifts,
  as in Firefox.
- Pages with effects, canvases and videos scroll more smoothly. Once such a page held more than the 96 MiB that
  Ladybird keeps for drawing on the GPU, each frame freed the textures it had drawn with and the next frame made them
  again, which sometimes took a frame 10 to 20 ms. The limit now grows with what the page holds, up to 256 MiB, and
  shrinks back after the page lets go.
- A flick could skip a refresh while a frame was waiting to be handed to Android.
- A plain panel that a site moves no longer shows a thin line across it that comes and goes.
- Blurred parts of a page look right where something cuts them off. They are blurred up to that edge, blur what is
  right beyond it as well, and keep smooth rounded corners.
- The page no longer flashes or stretches when the address bar slides in or out while scrolling.
- When a site slides a fixed or sticky header off the top of the page, the menu no longer shows behind the
  clock and battery. The article can still scroll through that area.
- A badge that pulses or blinks forever no longer keeps a still page drawing frames. Android leaves these
  CSS decorations still during scrolling too. Videos and animations tied to scrolling keep playing.
- Scrolling past text and images takes less work when a header icon pulses or a picture updates. The browser
  reuses its calculations for parts of the page that stay the same.
- A page that hides something that keeps moving, such as a loading indicator, by making it transparent no longer has the
  display draw frames all the time that look the same.
- A page that you zoomed no longer has the whole screen drawn again when nothing on it changed.
- A page no longer jumps as the finger starts to scroll it.
- A page that you zoomed follows the finger, rather than move more or less than it.
- A page at rest is no longer drawn over and over because something moves out of view, such as a carousel that
  scrolls by itself further down the page.
- Other motion on a page at rest, such as a script that animates, is drawn up to 60 times a second so Android
  can slow the display down and save battery. The page is still drawn at every refresh while you scroll, and
  for a second after.
- A finger that scrolls right after a tap scrolls the page.
- A tap on a page that still scrolls on from a flick only stops it, rather than also tap what is under the finger, and
  a finger held there to stop it no longer selects text or opens a menu.
- On pages with large image galleries, the browser draws independent parts of the page directly into their tiles,
  saving a temporary texture and a copy. When a picture fades on a separate layer, the browser can reuse the
  tile calculations for the picture and the page underneath.
- Decoded images leave more room in the GPU cache for textures that effects and video frames reuse.
- An effect or a video that a page shows for the first time since Ladybird started no longer stutters as it appears,
  once Ladybird has shown it before. The code that the GPU compiles for it is kept between runs.
- Pages that fade and slide boxes into view as you scroll, such as apple.com/iphone, no longer stutter. A box that the
  page says will move, with `will-change: transform`, is drawn apart from the page, as in Safari and Chrome. Moving it
  or fading it in only moves or fades what was drawn of it, where the part of the page around it used to be drawn again
  at each step.
- A flick on a display that refreshes 120 times a second, on pages such as apple.com/airpods-pro, stutters less.
  Ladybird tells Android how long the compositor may take for each frame and how long it took, as Android's own apps
  do. Android then runs the compositor fast enough to keep up. It used to run it at about two thirds of its speed,
  and many frames missed their refresh.
- A flick on pages whose scripts change them as they scroll, such as apple.com/airpods-pro, stutters less. Each change
  that such a page made while it scrolled on got a frame of its own between two refreshes of the display. Android
  dropped those frames, and drawing them often made the frame for the next refresh late. A change now waits for the
  next refresh.
- After an update of Ladybird, pages no longer stutter the first time they show an effect while the GPU compiles its
  shaders again. Compiled shaders are kept as long as the update builds with the same version of Skia.
- A flick on pages that change as they scroll, such as apple.com/airpods-pro, no longer misses refreshes while the GPU
  sets aside memory. Ladybird draws each changed part of the page straight into its tile. It used to draw several
  parts together into a scratch image, which needed new memory of another size nearly every time. A new tile reuses
  the memory of a tile that scrolled away, and the address bar sliding away no longer replaces every drawing buffer.
- Pages with videos or animations stutter less when a video starts to play, and when one plays after half a minute
  without any. The browser keeps showing frames while the processes that decode video and play sound start. It used
  to stop for up to a fifth of a second for each of them.
- Pages crashed with **Block new code in pages** turned off on many phones, whose Android gives each process 512 GiB
  of addresses. Each of the two threads that compile a page's scripts set aside 64 GiB of them, and each of those that
  compile its WebAssembly, one for each core but one, 17 GiB, which with the rest of the page's process could come to
  more than there was. A thread for scripts now sets aside 16 GiB while it compiles, and none once it is idle, and two
  threads compile WebAssembly, with 5 GiB each.
- A file that the browser said it was downloading could not be found afterwards. Downloads went to a folder that only
  the app can see, and were copied to Downloads once done, but only while the app was open and once you had answered
  its questions. When Android stopped the app in the background, or the question about a file that can install an app
  was dismissed, the file was lost, and a download that had stopped never showed again. Downloads now go to a folder
  that Android doesn't clear and go on in the background. One that stopped shows again when the app restarts, ready
  to resume, and a file that finished without being copied is copied then.
- Copying a large download into Downloads no longer freezes the app.
- Closing the last incognito tab says how many incognito downloads it canceled.
- The app rarely closed itself right after it was opened, most likely on the first start after an update.

### Security
- Fixes of known vulnerabilities: a page's font could make FreeType read past its memory or use up the memory, and the
  library that **Translate page** downloads through could accept another site's certificate. Articles that are summarized
  could use up the memory too.
- ANGLE, the library that draws what pages ask for with WebGL, moves from Chrome's version of August 2025 to that of
  Chrome 160, with the fixes made since. When the graphics driver gives up on a page's 3D view, the page now learns of it
  and can draw the view again.

## 0.4.1.9 (2026-12-22)

### Added
- Extensions, in a first version, for those made for Firefox. "Extensions" in the menu installs one from its `.xpi` file,
  lists the ones installed and opens their popups in a sheet over the page. Before one is installed, the app shows what it
  may do and whether Mozilla signed it. "Manage extensions" turns them off, removes them and lets them run in incognito
  tabs, which they otherwise stay out of.
  - Tried: uBlock Origin 1.78.0, which blocks requests and opens its popup and dashboard, and Dark Reader 4.9.138, which
    darkens pages and can be switched off in its popup. Other extensions may not work.
  - The `.xpi` file has to be downloaded first: Mozilla's add-ons site has no button that installs it in this app.
  - An extension's popup needs a page: it doesn't open over the new tab page.
  - Sidebars don't open, and an extension that asks for the history, the bookmarks or the recently closed tabs gets none.
  - An extension can switch to another tab, but can't move or pin tabs, nor open or change windows.
  - "Manage extensions" is the engine's page, which is only in English, as is the list of what an extension may do.
  - Each extension with a background page keeps a process of its own running, which takes memory.

### Changed
- The page shown when a tab crashes has the app's icon on a plain background, rather than Ladybird's old mark on a
  violet glow, and buttons such as its Reload are a flat accent color rather than a gradient.
- The band of the new tab page deepens toward the bottom, with a violet light in its corner, in the light theme as in
  the dark one.
- The incognito page's band is flat, in the color of its toolbar, rather than a gradient, and the page shows the app's
  icon rather than Ladybird's old mark.

### Fixed
- A link opened from another app shows its page also when a list, the settings, the menu or the tab switcher was open in
  this one. Before, the page loaded behind it.
- A tap elsewhere on a page clears the text selected on it, as in other mobile browsers. Before, it stayed selected until
  the page was reloaded or other text was selected. A tap on a button leaves the selection, as pages may act on it.

## 0.4.1.8 (2026-12-22)

### Fixed
- Selected text shows in a translucent blue in either theme. Before, pages in the app's own theme were selected in a
  near black in the dark theme, so that a selection on such pages as GitHub's could not be seen, and in a dark red in
  the light theme.

## 0.4.1.7 (2026-12-22)

### Changed
- The app is called "Vedalia (Ladybird)" under its icon and in Android's settings, rather than "Vedalia · Ladybird for
  Android", which was too long to show whole.
- The Ladybird engine as of 22 December 2026.

### Fixed
- The app starts on phones whose Linux kernel is older than 5.9, rather than saying it couldn't start its browser
  processes.
- With the Light theme while the phone is in dark mode and Android's expanded dark theme is on, the app starts in its
  light colors, rather than with them inverted.
- Sites behind Cloudflare's check, such as printables.com, open rather than checking for bots over and over. The app
  tells sites it's Ladybird, as Ladybird does on computers, rather than only Chrome, which Cloudflare saw it isn't.
- A tap on a star rating, such as those of Microsoft Forms, chooses it, rather than only lighting the stars until the
  next tap, which made the ratings of a form seem to cancel each other.

## 0.4.1.6 (2026-12-21)

### Added
- Recently closed tabs, in the menu and the tab switcher's menu: the last 25 tabs you closed, to open again after the
  message offering to undo it is gone. Incognito tabs aren't kept, and clearing your history clears them too.
- Page zoom, in Settings › General: how big text and images show on every site you haven't zoomed yourself, from 75%
  to 200%. Open tabs change at once.

### Fixed
- In dark mode, a page that opens in a new tab is dark while it loads, rather than white.
- On a zoomed page, the page moves with your finger, rather than slower, and pulling down at its top refreshes it.
- The menu's zoom shows the zoom a site keeps from before, rather than 100%.
- With the Light theme while the phone is in dark mode, the app starts in light colors, rather than a mix of light and
  dark ones.

## 0.4.1.3 (2026-12-20)

### Added
- AdGuard's Cookie Notices and Annoyances lists, in Settings › Filter lists, to hide more cookie banners, pop-ups and
  widgets. They're off until you turn them on.
- Videos in H.265 (HEVC) play, decoded by the phone.

### Changed
- VP9 videos, which YouTube and many other sites use, are decoded by the phone where it can, as H.264 videos already
  were, rather than by the app itself. That takes less battery.
- Sites are told that the phone has a touchscreen, as Chrome tells them, rather than a mouse. They lay themselves out
  for fingers, and no longer hide menus behind hovering.

### Fixed
- A download whose server stops sending on one of its connections goes on over fewer, rather than giving up once that
  connection stalled a few times.
- The buttons of a video, such as Full screen, work by touch. They stay shown for 3 seconds after a tap, rather than
  hiding after a second, and a tap where they were while they're hidden shows them again rather than pausing the video.
- A YouTube video in full screen goes on playing, rather than leaving full screen and pausing at once.
- A page that follows a finger's drag gets it, rather than the drag scrolling the page. Dragging along a YouTube
  video's progress bar moves through the video.
- Pages are told the screen's orientation as it is. A phone held upright is in portrait, where pages were told it was in
  landscape.

## 0.4.1 (2026-12-19)

This release brings the changes of the 0.3.5.1, 0.4.0 and 0.4.0.1 prereleases.

### Added
- New tab and New incognito tab, when you long-press the app's icon.
- A notification while incognito tabs are open. Tapping it closes them all.
- Delete all, in the downloads.
- The app in Dutch, Greek, German, French, Spanish, Italian, Portuguese, Polish, Russian, Hindi, Chinese (simplified)
  and Arabic, besides English. It follows the language of the phone, or the one you choose for the app in Android's
  settings.
- The first time it opens after an update from an earlier version, the app says that it's called Vedalia now.

### Changed
- The app is called Vedalia, after the ladybird brought to California in the 1880s to save the citrus crop from pests.
  It's still the Ladybird browser for Android, and updates over the versions before, keeping your tabs and settings.
  Under its icon, and in Android's settings, it's "Vedalia · Ladybird for Android", so that searching for Ladybird
  finds it.
- A new icon: Ladybird's mark in indigo on flat lilac.
- The new tab page and About show the new icon, and the new tab page's tiles are lilac. About says what Vedalia is and
  where its name comes from, and its links open in a new tab.
- The APK is called Vedalia-<version>-arm64-v8a.apk.
- The Ladybird engine as of 18 December 2026, which decodes video and audio with new code.

### Fixed
- Translate page translates the page. On Android 14 and later it couldn't open Android's download of the languages it
  needs, and it could fail to start translating once they were there.
- The bottom corners of the page previews in the tab switcher follow the card's rounded outline (#13).
- Licenses, in About, opened its page behind the settings.

## 0.4.0.1 (2026-12-19)

### Added
- The first time it opens after an update from an earlier version, the app says that it's called Vedalia now.

### Changed
- Under its icon, and in Android's settings, the app is called "Vedalia (Ladybird for Android)".

## 0.4.0 (2026-12-19)

### Changed
- The app is called Vedalia, after the ladybird brought to California in the 1880s to save the citrus crop from pests.
  It's still the Ladybird browser for Android, and updates over the versions before, keeping your tabs and settings.
- A new icon: Ladybird's mark in indigo on flat lilac.
- The new tab page and About show the new icon, and the new tab page's tiles are lilac. About says what Vedalia is and
  where its name comes from, and its links open in a new tab.
- The APK is called Vedalia-<version>-arm64-v8a.apk.
- The Ladybird engine as of 18 December 2026.

### Fixed
- Licenses, in About, opened its page behind the settings.

## 0.3.5.1 (2026-12-18)

This is a test prerelease.

### Added
- New tab and New incognito tab, when you long-press the app's icon.
- A notification while incognito tabs are open. Tapping it closes them all.
- Delete all, in the downloads.
- The app in Dutch, Greek, German, French, Spanish, Italian, Portuguese, Polish, Russian, Hindi, Chinese (simplified)
  and Arabic, besides English. It follows the language of the phone, or the one you choose for Ladybird in Android's
  settings.

### Changed
- The Ladybird engine as of 17 December 2026, which decodes video and audio with new code.

### Fixed
- Translate page translates the page. On Android 14 and later it couldn't open Android's download of the languages it
  needs, and it could fail to start translating once they were there.
- The bottom corners of the page previews in the tab switcher follow the card's rounded outline (#13).

## 0.3.5 (2026-12-17)

This release brings the changes of the 0.3.4.1, 0.3.4.2, 0.3.4.3 and 0.3.4.4 prereleases.

### Added
- Connections per download, in the advanced settings. Large files download over up to 4 connections at once; over
  networks that stall some of them, such as some VPNs, 1 or 2 lets a download finish rather than pause again and again.

### Changed
- Pages never run as Ladybird itself while the sandbox is on. When Android hadn't made an isolated process ready in
  time, a page ran as the app, which could read the app's data if it broke the engine.
- Turning the sandbox off asks first, and says what it exposes. The setting shows when a change waits for Ladybird to
  be opened again.
- The part of the browser that draws pages can no longer make memory both writable and executable, which would make
  code that got into it easy to run. A graphics driver that asks for such memory fails to start WebGL instead.
- A page that goes full screen is named on the screen, as it could draw an address bar of its own.
- The alerts and questions of a page in a tab that isn't on screen wait until you go to the tab, rather than show over
  another page. From a page's second one on, you can stop it from showing more.
- The Allow buttons of a site's requests, such as for your location, ignore taps for half a second, so a page can't
  have you tap one by accident.
- Ladybird asks before a page downloads a second file, and before it saves a file that can install an app.
- Incognito tabs are kept out of screenshots and screen recordings on every Android version, not only out of the
  recent apps.
- Other apps can no longer pass a link for one of your home screen shortcuts, which opened it outside of incognito
  when links from other apps open in incognito.
- The log of the engine's processes is emptied once it grows past 8 MB, as it can name the pages you visit.

### Fixed
- A download that stops by itself, as when its connections stall, says why and offers to resume, rather than stopping
  without a word.
- The keyboard of a field on one page no longer stays up over the next tab, such as one that another app opens. A
  field that a page focuses by itself waits for your tap before it brings up the keyboard.
- When the part of the browser that draws pages kept crashing, even while painting on the CPU, the browser closed. It
  now turns WebGL off, and then keeps trying again, at most a minute apart.

## 0.3.4.4 (2026-12-16)

This is a test prerelease.

### Added
- Connections per download, in the advanced settings. Large files download over up to 4 connections at once; over
  networks that stall some of them, such as some VPNs, 1 lets a download finish rather than pause again and again.

## 0.3.4.3 (2026-12-15)

This is a test prerelease.

### Fixed
- A download that stops by itself, as when its connections stall, says why and offers to resume, rather than stopping
  without a word.

## 0.3.4.2 (2026-12-15)

This is a test prerelease.

### Changed
- A page that goes full screen is named on the screen, as it could draw an address bar of its own.
- The alerts and questions of a page in a tab that isn't on screen wait until you go to the tab, rather than show over
  another page. From a page's second one on, you can stop it from showing more.
- The Allow buttons of a site's requests, such as for your location, ignore taps for half a second, so a page can't
  have you tap one by accident.
- Ladybird asks before a page downloads a second file, and before it saves a file that can install an app.
- Incognito tabs are kept out of screenshots and screen recordings on every Android version, not only out of the
  recent apps.
- Other apps can no longer pass a link for one of your home screen shortcuts, which opened it outside of incognito
  when links from other apps open in incognito.
- The log of the engine's processes is emptied once it grows past 8 MB, as it can name the pages you visit.

### Fixed
- The keyboard of a field on one page no longer stays up over the next tab, such as one that another app opens. A
  field that a page focuses by itself waits for your tap before it brings up the keyboard.

## 0.3.4.1 (2026-12-13)

This is a test prerelease.

### Changed
- Pages never run as Ladybird itself while the sandbox is on. When Android hadn't made an isolated process ready in
  time, a page ran as the app, which could read the app's data if it broke the engine.
- Turning the sandbox off asks first, and says what it exposes. The setting shows when a change waits for Ladybird to
  be opened again.
- The part of the browser that draws pages can no longer make memory both writable and executable, which would make
  code that got into it easy to run. A graphics driver that asks for such memory fails to start WebGL instead.

### Fixed
- When the part of the browser that draws pages kept crashing, even while painting on the CPU, the browser closed. It
  now turns WebGL off, and then keeps trying again, at most a minute apart.

## 0.3.4 (2026-12-13)

This release brings the changes of the 0.3.2, 0.3.3 and 0.3.3.1 prereleases.

### Added
- The developer tools can turn off WebGL. Tap Version in Settings five times to show them.
- When a part of the browser crashes, its crash report goes to the system log, under the tag `Serenity`.

### Fixed
- Pages such as ebay.de could make the browser close on phones with an Adreno GPU, such as the Shiftphone 8, unless the
  sandbox was turned off.
- iDEAL payments ended at "Sorry, something went wrong": pages were told that the screen was 0 by 0 pixels.
- Password managers could fill the password into the user name field of login forms that don't label their fields,
  or save the password as the user name.
- Rendering on the CPU, in the developer tools, had stopped doing anything. It now takes effect when the app is opened
  again.
- No crash reports were kept for the parts of the browser that run apart from the app, and one that stopped itself was
  reported as a sandbox violation.

## 0.3.3.1 (2026-12-13)

This is a test prerelease.

### Fixed
- Pages could make the browser close on phones whose graphics run on older vendor software, such as the Shiftphone 8
  with its Adreno GPU, unless the sandbox was turned off.
- A part of the browser that stopped itself was reported as a sandbox violation, without the reason it stopped.

## 0.3.3 (2026-12-12)

This is a test prerelease.

### Added
- The developer tools can turn off WebGL. Tap Version in Settings five times to show them.
- When a part of the browser crashes, its crash report goes to the system log, under the tag `Serenity`.

### Fixed
- iDEAL payments ended at "Sorry, something went wrong": pages were told that the screen was 0 by 0 pixels.
- Rendering on the CPU, in the developer tools, had stopped doing anything. It now takes effect when the app is opened
  again.
- No crash reports were kept for the parts of the browser that run apart from the app.

## 0.3.2 (2026-12-12)

This is a test prerelease.

### Fixed
- Pages with WebGL animations, such as ebay.de, could make the browser close on phones with an Adreno GPU, such as
  the Shiftphone 8. A page whose WebGL can't start now goes on without it.
- Password managers could fill the password into the user name field of login forms that don't label their fields,
  or save the password as the user name.

## 0.3.1 (2026-12-10)

### Changed
- The Ladybird engine as of 10 December 2026, which plays video with FFmpeg 9.1.

### Fixed
- Picture-in-picture squeezed the video out of shape on phones that paint pages on the GPU, such as Samsung's Galaxy A
  models. It now fills its small window.

## 0.3.0 (2026-12-09)

This release brings the changes of the 0.2.9 and 0.2.10 prereleases.

### Changed
- Scrolling keeps up with the display on phones that paint pages on the GPU: frames go to the screen as the GPU painted
  them, without being copied, and nine in ten come at the display's full refresh rate, where it was half of that before.
- A new look, closer to ladybird.org: an indigo toolbar with white icons, a new tab page with a search field and the
  most visited sites as cards, black pages and menus in the dark theme, and charcoal incognito tabs.

### Fixed
- Phones with a Mali GPU, such as Samsung's Galaxy A and Exynos models, now paint pages on the GPU instead of the CPU.
- Scrolling takes less than half the work per frame, which keeps the phone cooler.
- The menu now scrolls when it's taller than the room below its button, so its last items can be reached with a large
  font or display size.

## 0.2.10 (2026-12-09)

### Changed
- On phones that paint pages on the GPU, frames go to the screen as the GPU painted them, without being copied, and
  scrolling keeps up with the display: nine frames in ten come at its full refresh rate, where it was half of that
  before.

### Fixed
- Phones with a Mali GPU, such as Samsung's Galaxy A and Exynos models, now paint pages on the GPU. A message that the
  GPU's driver prints when it starts kept Ladybird from recognizing the GPU, so pages were painted on the CPU.
- Scrolling takes less than half the work it took to put each frame together, so it keeps the phone cooler and leaves
  more of it for the page.

## 0.2.9 (2026-12-09)

### Changed
- A new look, closer to ladybird.org and with more colour: the toolbar is Ladybird's indigo with white icons, and the
  new tab page opens with the site's indigo band, a search field, a light heading and the most visited sites as cards
  with letters in the brand's colours. The menu is a plain card with a hairline border, as the site's are. In the dark
  theme pages and menus are black and the toolbar a deeper indigo. Incognito tabs are charcoal, to stand apart.

### Fixed
- The menu now scrolls when it's taller than the room below its button, as on a phone with a large font or display
  size. Before, its last items were cut off and couldn't be reached.

## 0.2.8 (2026-12-09)

### Changed
- Updated to Ladybird's code of December 9, 2026.

### Fixed
- A tap in a text field now puts the cursor where it was tapped, so typed text can be corrected in place. Pressing and
  holding text in a text field selects the word under the finger and shows Cut, Copy, Paste and Select all next to it.
- The app now starts every time. Before, it now and then said that it couldn't start its browser process, most often
  when opened after the phone had slept for a long time, and started the next time it was opened.

## 0.2.7 (2026-12-07)

### Changed
- Updated to Ladybird's code of December 7, 2026.

### Fixed
- Pages that try to open their app while they load, as Instagram's do, now finish loading. Before, the "See this post
  in the app" dialog of an Instagram post couldn't be closed, and the post's picture didn't show.

## 0.2.6 (2026-12-06)

### Changed
- Updated to Ladybird's code of December 6, 2026. Pages now load through Ladybird's new network service, written in
  Rust, which keeps the port's protection against pages reaching the local network and its Certificate Transparency
  check.

## 0.2.5 (2026-12-04)

### Added
- Closing a tab in the tab switcher can be undone for a few seconds, as in Chrome, from the message that shows. Tabs
  closed one after the other, or with their group, come back together.

## 0.2.4 (2026-12-04)

### Added
- Tab groups, as in Chrome: touch and hold a tab in the tab switcher to put it in a group with a name and a color.
  A group shows as one card, which opens to its tabs, and links opened from a tab in a group join it.
- Tabs can be put in another order by dragging them in the tab switcher, and dropping a tab on another makes a group
  of the two.

### Fixed
- The keyboard didn't come up for a text field that a page selects by itself, such as the next step of a login, so
  pasting into it from the keyboard didn't work either.

## 0.2.3 (2026-12-04)

### Added
- Ladybird can be your default browser: it asks when it starts, and Settings has a button for it.
- Apps that open pages in a custom tab can use Ladybird, with the app's colour and a button back to the app.
- Links that other apps share open in Ladybird.
- Copy image and Share image, in the menu of an image.
- Password managers can fill and save addresses and payment cards.
- A faster JavaScript engine for pages, once you turn off "Block new code in pages" in Settings. It stays on by
  default, as that's where most attacks on browsers are found.

### Changed
- The toolbar has a new tab button. The home button is gone.
- Desktop site shows pages as on a computer. Sites used to send their pages for phones all the same.
- The download is 3 MB smaller.
- The Ladybird engine as of 3 December 2026.

### Fixed
- Sites served their pages for computers until Desktop site had been switched on and off.
- A page that asked for the camera and the microphone at once got only one of the two prompts.

## 0.2.2 (2026-12-03)

### Added
- Passkeys, confirmed with your fingerprint, face or screen lock.
- Install sites as apps that open without the address bar, from Add to home screen.
- Reader view, from the menu.
- Select text on pages with a long press, then copy, share or search for it.
- Links to other apps (phone, mail, maps…) open those apps.
- Translate pages, on phones that offer apps a translator (not Samsung's).

### Security
- Pages and pictures are handled in isolated processes, which can't open the app's files.

## 0.2.1 (2026-12-02)

### Added
- Sound plays on when you leave the app or turn the screen off, with controls in the notification and on the lock
  screen.
- Videos play in full screen, and go on in a small window when you leave the app (picture-in-picture).
- WebGL, which pages use for 3D graphics and maps.
- Print or save as PDF, from the menu. It needs Android's Print Spooler, which some phones have turned off.
- Add to home screen, from the menu: an icon that opens the page.

### Security
- Sound, the microphone and the camera run in the sandbox too.

### Fixed
- History's Clear button erased all history at once. It now asks what to clear, and from when.

## 0.2.0 (2026-12-02)

### Added
- Sites can use the camera and the microphone, send notifications and know your location, once you allow them.
- Site permissions, in Settings, shows what each site may use and changes it. Page info shows the same for the site
  you're on, and can turn ad blocking off for it.
- Clear browsing data: history, cookies and site data, and cached files, of the last hour, day, week or all time.
- Uploading files, and pickers for colours and dates.
- A downloaded APK installs when you tap it.

### Changed
- Settings are one page, with sections and switches. Advanced settings are folded away, and developer tools appear
  when you tap the version 5 times.

### Security
- Media and graphics run in the sandbox too.

### Fixed
- Every page crashed on phones whose system gives apps less memory space, such as the Galaxy A15.

## 0.1.10 (2026-12-02)

### Changed
- The app is smaller: the download is 77 MB instead of 97 MB, and it takes about 45 MB less space on the phone.

## 0.1.9 (2026-12-01)

### Security
- Pages, images, the network and WebRTC run in a sandbox: a page that breaks into the engine can't read your cookies,
  history or files. Media and graphics don't yet. Settings › Privacy & security › Advanced protection turns it off.
- The sandbox's network processes can't connect to local sockets of the browser and the system, except the one that
  Android's networking needs.
- Addresses of pages no longer end up in Android's system log.

### Fixed
- Android closed the app with many tabs open, as it limits processes. Tabs in the background are unloaded before that.
- Unloading background tabs after a while didn't work.
- The app could crash when the system's colors change, or when another app opens a link while the browser runs.
- The toolbar could end up under the status bar after a switch to or from dark mode, or after coming back to the app.
- Settings and lists could show light text on a light background after a switch to or from dark mode.
- What you type into the address bar or look for in a page stays when the screen turns or dark mode changes.
- A background tab is asked once more whether it's busy, such as playing sound, before it's unloaded.
- Unloaded tabs keep what their pages put into sessionStorage.

## 0.1.8 (2026-11-30)

### Security
- Websites can't reach devices on your home network.
- Certificates must be in public logs (Certificate Transparency).
- Processes of pages can't make new code, so WebAssembly is interpreted.
- Memory tagging, on phones that support it (experimental, off by default).
- Each can be changed in Settings › Privacy & security › Advanced protection.

## 0.1.7 (2026-11-30)

### Security
- Secure connections first: addresses and links use HTTPS, and the browser asks before it goes on without it.
- The address bar marks pages without a secure connection.
- More protection against memory errors in the engine.

### Fixed
- The app could fail to start, since 0.1.6.
- Pages that fail to load no longer show a lock or end up in the history.

### Added
- Settings to close all tabs on exit, and to open links from other apps in incognito tabs.

### Changed
- Global Privacy Control is on unless you turn it off.

## 0.1.6 (2026-11-30)

### Security
- Other apps can only open web addresses in the browser, not its own files.
- Certificate authorities that Android or you stopped trusting aren't trusted from the next start on.
- The address bar shows the end of long hosts, and no user names.
- Incognito stays out of the pictures of recent apps and the list of downloads.
- Downloads don't tell other sites which page they come from.
- Cookies and history aren't copied to a new device.

## 0.1.5 (2026-11-30)

### Added
- Password managers: the one chosen in Android's settings fills login forms, and offers to save new passwords. In
  incognito tabs, it fills but doesn't save.
- Long press a text field to paste, copy, select all, or have it filled.
- The keyboard suits the field: it knows passwords, so as not to suggest or learn them, and email, phone, number and
  address fields get their own layouts.

### Fixed
- Long pressing links and images opens their menu again.

## 0.1.4 (2026-11-30)

### Added
- Sound: until now, the app played none at all.
- Pages pause for calls and for other apps that play sound, and resume after a call. They also pause when headphones are
  unplugged.

### Changed
- The search engine is DuckDuckGo unless you choose another one in Settings.

### Fixed
- Videos in the H.264 format with AAC sound, which most sites use, play: Android's own decoders decode them.

## 0.1.3 (2026-11-29)

### Changed
- The Ladybird engine as of 29 November 2026.
- The app no longer contains Android Studio's default launcher icons, which no supported phone showed.

### Known limitations
- Sites can't use passkeys or security keys: such requests are refused.

## 0.1.2 (2026-11-27)

### Changed
- About says that the app is a hobby project, made with Claude Code.

## 0.1.1 (2026-11-27)

### Fixed
- About › Licenses opens the licenses of Ladybird and the software it includes, and their notice now says that the
  source code of this app is in this repository.

## 0.1.0 (2026-11-27)

The first public alpha. It runs the Ladybird engine as of November 2026, with a browser interface made for Android.

### Browsing
- Tabs with a tab switcher, incognito tabs, and swiping sideways on the browser bar to go to the tab before or after.
- A new tab page with your most visited sites, plus history, bookmarks, downloads, find in page, sharing and zoom.
- Pull down a page at its top to reload it.
- Scrolling with Android's own fling, pinch to zoom, and frames timed to the display's refresh.
- Text in every script, with Android's system fonts for the characters a page's fonts lack.
- The keyboard for every kind of text field, including email and number fields and fields in embedded frames.

### Appearance
- Light and dark themes. In dark mode, sites with a dark theme of their own use it, and others are darkened.
- The browser bar takes a page's theme colour.

### Settings
- Search engine, theme, and desktop or mobile sites.
- Ad and tracker blocking with EasyList, EasyPrivacy and other filter lists, lists of your own, your own rules, and
  sites to leave alone.
- Global Privacy Control, and encrypted DNS with Cloudflare, Quad9, Google or a server of your own.
- When to unload tabs in the background, whether tabs share a process, and autoplay.

### Fixes in the engine
- Large messages between the browser's processes no longer fail on Linux kernels older than 6.7, which crashed pages.
- Taps on text fields in frames from another site focus them.
- Email and number fields bring up the keyboard.

### Known limitations
- This is alpha software. Expect sites that don't work, and crashes.
- Heavy pages scroll at 30 to 45 frames a second on a phone, depending on the site.
- Only 64-bit ARM phones running Android 11 or later are supported.
- The app doesn't update itself. Install new releases from GitHub over the old one.
