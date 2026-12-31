# Profiling Android scrolling

This branch already uses Choreographer frame times. It waits briefly for touch input and forwards the preferred Android frame timeline when available. A fling samples its trajectory at the frame time, the clock that the finger's steps moved the page by: Android has the finger in each frame where it was 5 ms before the frame's time, so the UI sends the time of the finger's last step plus that, and the fling goes on from there. Sampled at the expected presentation time instead, it would lead the finger by the 2 to 4 refreshes that frames take to be shown, and the page would leap by that as the finger lifts. The integration keeps those paths and validates the VSYNC timestamp before caching the refresh. A nonpositive timestamp or one in the future falls back to the callback time. See [VSyncSchedulerAndroid.cpp](../Services/Compositor/VSyncSchedulerAndroid.cpp) and [the scheduler tests](../Tests/Compositor/TestVSyncScheduler.cpp).

The [original investigation](https://github.com/dugamarian/ladybird-android/blob/a952b46a72b/Documentation/AndroidScrollPacing.md) studied a different engine revision. Its callback-time baseline and synthetic admission counts do not measure a gain on this branch. For measurements here, compare the same fork, site content, device, refresh rate and thermal conditions. Use one active page and repeat each gesture at least three times. Check slow dragging, rapid dragging and kinetic scrolling.

## Build and capture

Run the **Android build** workflow manually with **frame_tracing** enabled to get the ARM64 debug APK and matching native symbols. Ordinary push builds leave the extra probes disabled. For a local build follow [the Android prerequisites](BuildInstructionsAndroid.md) and run these commands from the repository root.

```sh
LADYBIRD_ANDROID_FRAME_TRACING=ON UI/Android/build-native.sh arm64-v8a
(cd UI/Android && ./gradlew --no-daemon assembleDebug -PladybirdNativeBuildDir=../../Build/android-arm64-v8a)
adb install -r UI/Android/build/outputs/apk/debug/Ladybird-debug.apk
```

Use a test installation with a compatible signing key. Keep the matching unstripped libraries from `UI/Android/build/helpers/arm64-v8a` and `UI/Android/build/prebuilt-jni/arm64-v8a` for Simpleperf. To return to an ordinary build, rerun the native build with the setting OFF before packaging.

The [Perfetto config](../UI/Android/profiling/scroll.pbtxt) records 20 seconds of system activity. It enables app tracing across processes to include the native helpers. Close unrelated apps, avoid private data and review traces before sharing. Start with the page loaded and scroll continuously through the capture.

```sh
profile=UI/Android/profiling
run=article-slow-01
adb shell perfetto --txt -c - -o "/data/misc/perfetto-traces/$run.pftrace" < "$profile/scroll.pbtxt"
adb pull "/data/misc/perfetto-traces/$run.pftrace" .
for query in frames counters threads submits slow-submits
do
    trace_processor_shell -q "$profile/$query.sql" "$run.pftrace" > "$run-$query.csv"
done
```

## Reading a trace

- `frames.sql` derives intervals from FrameTimeline display frames for the direct `Ladybird page` layer. Check missing matches and trace data loss. Use the late_60hz, late_90hz or late_120hz column matching the actual display mode. Each counts gaps exceeding 1.5 refresh periods. Split captures at refresh-rate changes. Compare the count divided by presented minus one across runs of the same gesture.
- `Ladybird.CallbackDelayNs` measures delay on the Choreographer thread. `TickIntervalNs` measures the gaps between refreshes processed on the event loop, including coalescing. `TickAgeNs` includes the wait for input. A long gap can also mean the scheduler was idle.
- `Ladybird.InputToTickNs` measures the time from the most recent input notification in the compositor to the tick consuming it. It excludes touch delivery to the compositor and downstream presentation. Compare its median and p95 alongside the presentation intervals.
- Match `Ladybird.FrameTimelineId` in the compositor and UI when present. A value of -1 indicates an unavailable timeline. `FrameToken` tracks GPU work within the compositor. `Page` and `Bitmap` identify a store until reuse. Several inputs can contribute to one frame.
- `FramePresent` spans a new buffer transaction up to OnComplete. Check actual presentation in FrameTimeline. `PendingTransactions`, `BuffersInFlight`, `ReleaseFenceWait` and `NoFreeStore` help distinguish pending consumption from buffer starvation. Replacing a pending request can be normal coalescing.
- `FullRepaints` and `PartialRepaints` classify composition damage against the shown rectangle. Use the tile counters to check how much rasterization occurred. Existing `Compositor:` sections can enclose the added `Ladybird.` sections.
- `Compositor: put off the next stack` marks a frame that goes on scrolling what was painted last. Scroll anchoring moved the viewport along with the content of the page's newest layout, as while a header folds, and showing that layout takes as many tiles as the section names, more than fit in a refresh. The frames that follow raster a few of them each in `Compositor: raster tile ahead of scroll`. One of them shows the layout once few are left, after 100 ms at most, and only then does the page get its next rendering opportunity. `Compositor: show the next stack at once` names why a frame could not wait. See [next_stack.rs](../Services/Compositor/Rust/src/presenting/layers/next_stack.rs).
- `submits.sql` groups submission time by caller. `slow-submits.sql` splits long main-thread submits by thread state. Avoid adding driver QueueSubmit durations to enclosing GPUSubmit durations. Confirm suspected waits with fences and CPU profiles. Repeat with ordinary builds to check tracing overhead.

## Reading the layers overlay

The overlay tells on the phone itself which tiles a frame rastered and why. Tap **Version** five times under **Settings → About**, and turn on **Show compositor layers** in the **Developer tools** that appear. **Show frame rate** adds a pill with the frames that the display showed in the last second and its refresh rate. Load the page, let it settle, tap **Reset** at the top of the overlay to leave loading out of the counts, and scroll. Nothing is collected while the overlay is off. While it is on, each frame is painted in full, so times come out a little higher than without it.

The tables have a column each for the last second, the last five seconds and the time since the reset. The first two end with the latest frame. Times are the 50th, 95th and 99th percentile.

- `on screen` is what the display showed, by the present fences of Android. `fps` and `interval ms` tell how evenly frames came. `unseen` counts frames that the next one replaced before a refresh showed them.
- The table below it is the compositor's. `missed` counts the refreshes that were due a frame and had none, and `janky` is the share of frames that came after such a refresh. The line `missed since reset` tells what the compositor was waiting for.
- `long work since reset` names what kept the compositor's thread for 4 ms or more at a time, without what took long inside it, such as a message of the page or a single WebGL command. Shaders are compiled on the thread `WebGL calls`, which only a trace shows. Refreshes missed `as the compositor was busy` pass during such work. If what it names takes much less time in all than these refreshes, the thread was at work that has no name, or waited for a processor.
- `frame ms` is how long the compositor's event loop took over a frame, with `raster ms`, `composite ms` and `submit ms` in it. `gpu ms` runs from the submission until the GPU was done, polled about every millisecond. At 120 Hz each of these two has 8.3 ms, at 90 Hz 11.1 ms and at 60 Hz 16.7 ms, and the one that takes longer holds the frame rate back. `page ms` runs from telling the page to draw until what it drew arrived. Scrolling doesn't wait for the page, so there a long time only makes what the page changes come late.
- `tiles shown`, `reused`, `rastered` and `Mpx rastered` are per frame. `ahead` counts tiles that were rastered after a frame was on its way, for what is about to scroll into view or for a layout that the frames have put off. `made/evicted` counts the surfaces made for tiles and the tiles given up in the whole span. `effects` are the groups that a frame draws by themselves, and `backdrops` those of them that filter the page below, with the pixels they read in `Mpx below`.

Each layer below the tables tells how many tiles it had rastered, and why.

- `newly shown`: nothing was held there. New content scrolls into view, and needs a row of tiles every 510 pixels. This is all that scrolling a page should take.
- `key changed`: what the tile draws is something else than before. `keys changed since reset` names what differs. `drawn content` is a page that painted something new. `s12 moved` is an element that moves by itself inside a layer. It would need a layer of its own, and a line `no layer for …` can tell why it has none.
- `held less than needed`: the tile held only a part of its cell, as the layer reached no farther then. A layer has this again and again when what it draws moves over the tiles of a space that it doesn't move with.
- `painted straight into the frame`: no tile was rastered. The page has changed what the cell shows three times in a row, each within 100 ms of the last, as an animation does that a script runs. The raster of such a tile would serve one frame. So where four or more tiles are like that, and no more others lie between them, the frame draws that part of the page from the display list, once for all layers. The tiles are rastered once the page has skipped about four of its changes, 33 to 100 ms.
- `held pixels invalidated`: rastering the tile failed before. `held on another backend`: the page went from drawing on the GPU to drawing in memory, or back.

A line `no layer for …` names an element that moves by itself and is still rastered with what is around it, and why. Seven scrollers in use, 32 sticky boxes and 32 boxes with an animated transform get layers at once, and up to 16 of the latter can be boxes that a script keeps moving. When a script moves more, those nearest to the viewport get layers, and when more than 16 are in view at once, no more do. Up to 16 elements whose clip a script keeps changing, such as by `clip-path` or by the size or the corners of a box that hides what overflows it, get layers for what is inside them too, whose names say `clip@c94`. Frames then cut these layers rather than the tiles in them. The nodes `s12` and `e7` have the names of the elements that made them where the page still has these. A clip such as `c5` only has its number.

## Test pages

Each of [these pages](../UI/Android/profiling/pages) holds one kind of thing that can make scrolling expensive, without the scripts and animations of a real site around it. Serve them from the computer that the phone is connected to, and open `http://localhost:8000/` in the browser.

```sh
adb reverse tcp:8000 tcp:8000
python3 -m http.server 8000 --directory UI/Android/profiling/pages
```

Use the same page, gesture and refresh rate for the builds that you compare, with the overlay on in both or in neither. Try slow and fast drags, flicks, turns back and forth, what was scrolled past already, a page zoomed by a pinch, and a turn of the phone.

## Measuring without a phone

The tests of the compositor hold simulated pages in [whole_frame_tests.rs](../Services/Compositor/Rust/src/presenting/whole_frame_tests.rs). They run the same plans of layers, tile keys and pool of tiles as the browser does, over pages of plain boxes, and compare the pixels of each frame with the page drawn whole. `random_pages.rs` does so for pages put together at random, and checks as many as `SEED_COUNT` says from `FIRST_SEED` on when `check_many_random_pages` is asked for. `measure_scrolling` counts what the frames of each page raster at the size of a phone's screen, 1344 by 2992 pixels, at 40 pixels a frame. `SCENARIO` picks a page by a part of its name, and `SHOW_LAYERS` and `SHOW_FRAMES_OF_MANY_TILES` tell more about it.

```sh
CARGO_TARGET_DIR=Build/release/cargo/tests cargo test --release -p compositor_core --lib -- measure_scrolling --ignored --nocapture
```

These counts are the same in each run, so they show what a change does to one cause of rastering. They don't tell how much faster a real site gets. In one trace of a phone each tile took a frame about 0.7 ms longer. The numbers before are of the engine as of commit ecd12520a9. Since then frosted elements, sticky boxes in sticky boxes and what a script keeps moving, fading or clipping have got layers that keep their tiles.

| Page | Frames | Tiles before | Tiles after | Most in a frame before | After | Frames of over six tiles before | After |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| page nobody touches | 20 | 0 | 0 | 0 | 0 | 0 | 0 |
| long page | 748 | 106 | 106 | 2 | 2 | 0 | 0 |
| controls stuck in a clipped section | 448 | 1338 | 62 | 10 | 4 | 24 | 0 |
| controls stuck in a stuck stage | 598 | 840 | 67 | 12 | 3 | 17 | 0 |
| pills in a scroller without a space | 448 | 2510 | 2373 | 14 | 8 | 47 | 24 |
| gallery of cards with pills | 417 | 454 | 47 | 10 | 5 | 6 | 0 |
| sticky frosted bar | 448 | 58 | 58 | 2 | 2 | 0 | 0 |
| fixed frosted bar | 448 | 58 | 58 | 2 | 2 | 0 | 0 |
| panel with pills moved by script | 299 | 3869 | 43 | 23 | 3 | 271 | 0 |
| panel with pills moved in a page at rest | 60 | 413 | 0 | 7 | 0 | 59 | 0 |
| panel with pills animated in a page at rest | 70 | 133 | 0 | 7 | 0 | 18 | 0 |
| section faded by script | 299 | 1986 | 70 | 14 | 16 | 154 | 2 |
| section revealed by script | 299 | 1094 | 61 | 13 | 10 | 103 | 2 |
| pills faded in by script | 448 | 88 | 82 | 6 | 6 | 0 | 0 |
| texts revealed by script without a word | 598 | 1634 | 196 | 8 | 14 | 11 | 6 |
| slides cross-faded in a stuck stage | 972 | 2618 | 232 | 10 | 22 | 307 | 8 |
| cards moved by script without a word | 299 | 1477 | 84 | 14 | 28 | 128 | 2 |
| last of many cards moved by script | 149 | 301 | 27 | 12 | 10 | 4 | 1 |
| many cards around a section faded by script | 299 | 1318 | 67 | 11 | 14 | 102 | 2 |
| boxes faded by the compositor | 448 | 78 | 78 | 3 | 3 | 0 | 0 |
| cards moved in a stage moved by script | 448 | 4548 | 118 | 14 | 19 | 407 | 2 |
| boxes moved by script between rests | 1200 | 2236 | 148 | 10 | 16 | 275 | 10 |
| pictures moved by script all down the page | 1346 | 14029 | 403 | 12 | 20 | 1346 | 2 |
| section widened by script | 299 | 1088 | 52 | 10 | 12 | 100 | 1 |

The pills in the scroller without a space are what is left of the most expensive pages: the eighth scroller in use at once gets no space of its own, so each step of the page moves its pills over the tiles that hold them.

The pages of the next table show what a benchmark such as MotionMark does. A script moves, turns and colors each text anew in each of 60 frames. Before, a few such texts got a layer each and had all of its tiles rastered in each frame, and more of them had each tile of the page rastered and then drawn into the frame. Now the frames draw them from the display list after the first three or four.

| Texts | Tiles rastered a frame before | After, in the first frames | After that |
| --- | ---: | ---: | ---: |
| 4 | 31.2 | 60 in all | 0 |
| 16 | 123.5 | 130 in all | 0 |
| 40 | 11.8 | 24 in all | 0 |
