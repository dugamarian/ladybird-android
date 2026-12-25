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
