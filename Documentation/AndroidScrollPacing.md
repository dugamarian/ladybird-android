# Vedalia Android scrolling investigation

## Finding and scope

The Android scheduler used the time its Choreographer callback **ran** for the display tick. Variable wakeup delay therefore changed the clock used to pace WebContent and sample animations. A controlled replay reproduced a lost rendering opportunity on a perfectly regular display clock. The patch passes Android's monotonic frame timestamp to the existing scheduler. **The share of Pixel jank caused by this defect remains unknown.** The supplied trace summary has no native stacks, and the original trace file and phone were unavailable.

I used the requested `kleops9/ladybird-android` repository's `android` branch at `2211f495aca` (Vedalia 0.4.0.1). The supplied workspace was a different fork, `dugamarian/ladybird-android` at `1ba2fde82cf`. Its frame timeline targeting, input waits, tile changes and native fling code differ. The investigation and patch use a separate worktree of the requested repository. The build that produced the supplied trace has no known commit ID. Source locations below refer to the patched tree.

## Evidence

| Pixel 10 Pro XL, Android 17, ARM64 GPU, 120 Hz | Supplied observation | Patched device |
|---|---:|---:|
| Trace length | 19.77 s | Unmeasured |
| Classified page frames / no jank | 1,951 / 1,799 | Unmeasured |
| App deadline missed / buffer stuffing / dropped | 56 / 49 / 41 | Unmeasured |
| SurfaceFlinger scheduling / non-animating | 5 / 1 | Unmeasured |
| Observed FPS | 110.6 | Unmeasured |
| Median / P90 / P95 / P99 | 8.34 / 8.41 / 16.59 / 16.87 ms | Unmeasured |
| Intervals over 12.5 ms | 100, including repeated gaps near 33.37 ms | Unmeasured |
| QueueSubmit count / mean / median | 2,339 / 1.04 / 1.01 ms | Unmeasured |
| QueueSubmit P95 / P99 / max | 2.22 / 4.74 / 11.15 ms | Unmeasured |

The 152 other classifications are 7.79% of the classified frames. At 120 Hz the P95 is nearly two intervals. The FPS is as reported. Dividing classified frames by the entire trace duration would use a different denominator. CPU execution totaled 17.361 s for render, 14.217 s for GPU, 7.847 s for SurfaceFlinger, 4.080 s for UI, 1.534 s for Hub and 0.622 s for image decoding. Process CPU can overlap.

Compositor main-thread execution in approximately 16.6 ms windows rose from 9.82 ms in normal windows to 12.45 / 13.15 / 13.57 ms for deadline misses / stuffing / drops. These windows may overlap. The 38% difference does not identify a function. Two long QueueSubmit slices overlapped deadline misses. A call can spend wall time executing driver code, waiting or runnable. Neither these overlaps nor the number of submissions proves GPU saturation, unnecessary submits or excessive buffering. No measured memory, GPU busy time or input latency comparison is available.

## Timing defect and correction

`Services/Compositor/VSyncSchedulerAndroid.cpp:44–69,129–147` receives the frame timestamp, saves the most recent tick and posts a callback to the compositor event loop. Previously both used a new sample of `MonotonicTime::now()`. For a period T and callback delays d₁ and d₂, apparent elapsed time was T + d₂ − d₁. At 120 Hz a first callback 5 ms late followed by an on-time one appears only 3.33 ms apart. At full rate, `Services/Compositor/Rust/src/presenting/pacing.rs:41–65` requires at least T/2, or about 4.17 ms. A requested rendering, worker or clock tick can then be deferred another refresh. A late cached tick could also appear fresh too long. Compositor-only scrolling can still present on a tick that loses a WebContent opportunity.

The patch uses the same validated VSYNC value for the cached and deferred times. `Services/Compositor/AndroidFrameTime.h:15–18` falls back to callback time for zero, negative or future timestamps. Both clocks use CLOCK_MONOTONIC (`AK/Time.cpp:469`). The current execution time still reaches Rust separately. Missed intervals remain gaps. There is no catch-up loop, new delay, refresh cap, change to wheel handling, or change to GPU, buffer or security policy in the normal build.

A host replay passed 120 consecutive ticks per rate through the actual Rust `PacedTickRequest::deliver_if_due` and the C++ timestamp helper. Each even callback arrived ¾ of a period late and each odd callback on time. Requests were kept active. This deliberately stresses the half-period boundary.

| Synthetic rate | Opportunities accepted with callback time | With VSYNC time |
|---|---:|---:|
| 60 Hz | 60 / 120 | 120 / 120 |
| 90 Hz | 60 / 120 | 120 / 120 |
| 120 Hz | 60 / 120 | 120 / 120 |

These are synthetic admission counts. They do not predict FPS, missed deadlines or the frequency of such delays on a phone. An 11 ms submit on the compositor main thread need not delay the separate Choreographer thread. It can delay dispatch on the main thread even after this fix.

## Input to display

1. **UI and JNI.** In `UI/Android/src/main/java/org/serenityos/ladybird/`, `WebView.kt:269–332,378–405` converts Android gestures to deltas. OverScroller momentum runs via UI `postOnAnimation`. `WebViewImplementation.kt:31–40,109` initializes the maximum same-resolution display rate and forwards gestures. In `UI/Android/src/main/cpp/`, `WebViewImplementationNativeJNI.cpp:296–307` synchronously calls `RemoteViewAndroid.cpp:492–505`. It posts precise phased wheel input to Hub asynchronously.
2. **Hub and compositor.** `Services/Hub/ConnectionFromUI.cpp:147–154` and `Libraries/LibWebView/ViewImplementation.cpp:1635–1744` scale, sequence and route eligible events to the compositor. Pending input can wait behind a dispatch decision. IPC I/O and wakeups are separate from main-thread handlers (`Libraries/LibIPC/Rust/src/transport.rs:300–453`). In `Services/Compositor/Rust/src/`, `core/input.rs:136–214` and `core/wheel.rs:28–159` consult listener gates, latching and nested scrollers. Accepted offsets can be composited without waiting for JavaScript. Updates precede forwarded events. Cancelable or unresolved input can require a page decision.
3. **WebContent.** `Services/WebContent/ConnectionFromClient.cpp:1124–1177` can merge wheel events. `PageClient.cpp:676` dispatches them. Under `Libraries/LibWeb/`, `Compositor/CompositorConnection.cpp:551–581,653–680` consumes pushed offsets or synchronously asks for current state or wheel routing. These waits can include unrelated work on the GPU event loop. `HTML/EventLoop/EventLoop.cpp:1125,1273,1422,1483,1541` runs scroll steps, updates layout as needed and requests paint. `DOM/Document.cpp:4998` dispatches scroll events. Handlers can invalidate style, force layout or request new content.
4. **Render and Paint.** `HTML/LocalNavigable.cpp:4576–4628,4750–4777,4865` can join a previous recording, reuse an unchanged list or commit a new one. Render-state jobs and style/layout workers can run alongside JS until an observation needs their result. `Rust/src/paint_stage.rs:7–12` serializes Paint jobs. `DOM/Document.cpp:9066–9140` handles recording and requests image decodes at drawn sizes. No unconditional decode or full-document repaint was found for each gesture.
5. **Scheduling.** `Services/Hub/View.cpp:115` and `Libraries/LibWebView/ViewImplementation.cpp:1441–1465,4635` propagate display metadata. `Services/Compositor/VSyncScheduler.cpp:858–865` selects native Choreographer with timer fallback. The looper coalesces requests. The compositor uses actual display callbacks, while the metadata is a maximum sampled at view creation. UI momentum and compositor callbacks have separate phases. A late UI/IPC update may miss a tick. The port does not explicitly target a SurfaceControl timeline here. Dynamic mode changes, particularly changes in resolution or display, still need physical testing.
6. **Frame work.** In `Services/Compositor/Rust/src/`, `core/presenting.rs:288–315,498–617,1297–1340,1407–1518` schedules pending work and delivers opportunities. `core/mod.rs:988–1030` advances scrolling. Stack preparation can also finish and present between ticks (`core/presenting.rs:344–370`). `client_work_queues.rs:61–92,165–190` uses worker queues with mutex and condition variable coordination. `presenting/mod.rs:936,1121,1183,1253–1396` holds one replaceable pending frame per context. Rendering, missing stores and stack preparation can block it. `presenting/layers.rs:1966–2039,2197–2280` reuses keyed tiles and composites accumulated per-store damage. A full viewport composition can reuse rasterized tiles. A changing effect or invalidated tile can require more work. No cache or invalidation policy was changed.
7. **GPU.** Under `Services/Compositor/`, `main.cpp:137–142` and `SkiaBackendContext.cpp:351–377,503–546` select Skia Ganesh Vulkan when GPU painting succeeds. `BackingStoreFactory.cpp:129–137,154–179` and `PaintingSurface.cpp:169–178` allocate and wrap reusable AHardwareBuffers. `CompositorState.cpp:1470–1556,1595–1630` and `SkiaBackendContext.cpp:131–237` flush, submit with CPU sync off, and export a per-frame semaphore as a sync FD. Host calls still run inline. The GPU executes asynchronously. With a fence, handoff is deferred to the next event-loop turn. Without one it waits for completion. The 1 ms polling timer checks outstanding work. Skia cleans up the semaphore on completion. Cache pressure can trigger additional flushes and at the critical watermark a synchronous submit (`SkiaPainter.cpp:151–155`, `SkiaBackendContext.cpp:239–270`). Canvas and WebGL have separate synchronous paths. Their incidence in the trace is unknown.
8. **Publication and backpressure.** `Rust/src/backing_stores.rs:253–273,496–517,635–680` starts with four published Android stores. The generic ceiling of eight does not mean eight queued direct frames. Direct stores have neither of the extra use-tracking handles required by the surplus-store path (`BackingStoreFactory.cpp:169–176`). `Rust/src/core/presenting.rs:621–738` prevents double delivery and sends the fence before frame metadata. `Libraries/LibWebView/CompositorPresentationClient.cpp:51–81`, `Services/Hub/ViewAndroid.cpp:14–18` and `UI/Android/src/main/cpp/HubConnection.cpp:328–348` forward them to the UI.
9. **Display and release.** In the same Android C++ directory, `RemoteViewAndroid.cpp:522–589,663–701` pairs page and bitmap, then calls `SurfaceControlPresenter.cpp:132–180`. SurfaceControl takes the acquire FD. SurfaceFlinger waits as needed, latches and presents. OnComplete runs on a system thread. The UI event loop waits asynchronously via an FD notifier for the previous release fence before returning a replaced store through Hub (`SurfaceControlPresenter.cpp:91–130,213–255`, `Services/Hub/ConnectionFromUI.cpp:167–178`). Layer removal has a separate immediate-return path at lines 189–210. No ownership or lifetime change was made. Rotation, hide/show and late callbacks need stress testing.
10. **Copies.** Normal direct handoff does not read back pixels. `RemoteViewAndroid.cpp:153–160,193` caches the diagnostic property at process start. Copied mode disables GPU image sharing and early handoff (`core/presenting.rs:605–609,925`). GPU bitmap fallback can read into shared memory. `SurfacePresenter.cpp:42–110` replaces its single pending staging buffer and copies rows into a locked window on its own thread. `HardwareBufferReader.cpp:84–116` makes EGL current and uses glReadPixels for hardware snapshots or window priming on resize. GLES is not the normal page handoff.

Relevant history includes `ac0f7e374fc` (Choreographer), `ff67665e94b` (Android momentum), `50485c74de3` (window thread), `a278be7a11c` (hardware stores and fourth buffer), `f07027ca98a` (direct presentation), `064e7672fdf` (early fenced delivery), `e10909a7d7f` (handoff cleanup), and `c0106238d5d` (graphics setup before sandboxing). The timestamp defect is in the Android adapter. The engine's generic pacing gate makes it observable. Driver and SurfaceFlinger contributions remain open.

## Observability changes

Tracing defaults to OFF. The native script validates ON/OFF and reconfigures CMake when the cached mode changes (`UI/Android/build-native.sh:29–44`). It retains Ninja's incremental build directory. `CMakeLists.txt:148–154` enables the macro on the four C++ targets and links libandroid where needed. `Meta/CMake/rust_crate.cmake:424–426,443–445` passes the Rust configuration and requests release line tables. `Cargo.toml:84` recognizes the configuration. The existing frame pointer settings are in `Meta/CMake/compile_options.cmake:89–90`. The manual workflow input and optional symbol artifact are in `.github/workflows/android-build.yml:14–18,34,127–136`. Normal push builds keep tracing off.

`Libraries/LibCore/AndroidTrace.h:15–35` and `Libraries/LibCore/Rust/src/{lib.rs:7–8,android_trace.rs:20–72}` provide scoped, same-thread sections and counters. The probes compile out of ordinary builds. Profiling builds use static names, check ATrace state and produce no per-frame logs. The traces have overhead, particularly the high-frequency counters and the two Vulkan loader calls. Measure the observer effect with an additional pair of ordinary builds. The sandbox, process boundaries, IPC payloads and security settings are unchanged.

All names below have the `Ladybird.` prefix. File locations refer to the instrumented code.

| File and location | What the probe measures |
|---|---|
| `UI/Android/src/main/cpp/WebViewImplementationNativeJNI.cpp:299`, `Services/Hub/ConnectionFromUI.cpp:150`, `Services/Compositor/Rust/src/core/wheel.rs:28–39` | ScrollInput, ScrollIPC and ScrollUpdate cover local work in nativeScrollGesture, view_enqueue_mouse_event and scroll_for_wheel_step. They exclude transport time between processes. |
| `Libraries/LibWeb/Compositor/CompositorConnection.cpp:557,573,661,828–829` | ScrollIPCSync covers the three synchronous wheel and offset calls, including any merging in scope. rendering_opportunity emits Page and VSyncNs. |
| `Libraries/LibWeb/DOM/Document.cpp:5001`, `Libraries/LibWeb/HTML/LocalNavigable.cpp:4755` | ScrollEvents covers scroll steps. JoinRecording captures the waiting branch of take_recording_in_flight_in, including any SVG assistance. |
| `Libraries/LibWeb/Rust/src/css/style/style_job.rs:382–384`, `layout/update_layout.rs:960–962`, `painting/recording_slot.rs:285–287,510–518` under the same Rust source root | StyleRecalculation, Layout, Paint, DisplayListGeneration span StyleJob, LayoutRoundJob, RecordingJob and record_frame. Counts describe those jobs only. |
| `Services/Compositor/VSyncSchedulerAndroid.cpp:50–66`, `Services/Compositor/Rust/src/core/presenting.rs:711–713,1407–1411` | CallbackDelayNs is wakeup lag. TickIntervalNs and TickAgeNs use each build's scheduler timestamp. DisplayTick and VSyncNs identify compositor dispatch. deliver_rendered_frame emits FrameToken, Page and Bitmap. |
| `Services/Compositor/Rust/src/backing_stores.rs:635–637`, `presenting/mod.rs:936–942,1121–1144,1322,1386–1388` under the same root | BufferAcquire measures store selection. PendingFrames is a one-slot gauge. ReplacedFrames counts overwrites of a pending request, including ordinary coalescing. Rendering, NoFreeStore and WaitingForStack sample blockers at dequeue. FullRepaints and PartialRepaints classify the prepared composition rectangle against the viewport. |
| `Services/Compositor/Rust/src/presenting/layers.rs:2039–2048,2183–2189,2197–2208` | Rasterization, TilesRastered and TileSurfacesMade distinguish tile work from Composite in composite_frame_from_layers. A full composition does not imply rerasterizing all tiles. |
| `Services/Compositor/CompositorState.cpp:1470–1518,1614–1617` | SubmitFrame, FrameToken, GPUWorkInFlight, HasAcquireFence and PollGPU distinguish CPU submission, deferred completion and polling. |
| `Services/Compositor/SkiaBackendContext.cpp:153,176,189,226,260–262,481–518` | ExportAcquireFence, SkiaSubmitSync, SkiaSubmitSurface, SkiaSubmitAsync, CachePressureFlush and CacheBytesAtFlush identify callers. The profiling-only Skia procedure resolver routes vkQueueSubmit and vkWaitForFences through the Vulkan loader with unchanged arguments and results. GPUSubmit and GPUSubmissions count calls. GPUFenceWait and GPUFenceWaitNs time nonzero-timeout waits. Zero-timeout polls, internal driver waits, other APIs and independent ANGLE dispatch are outside that coverage. |
| `UI/Android/src/main/cpp/RemoteViewAndroid.cpp:579–582,696` | ReceiveFrame carries Page and Bitmap. CopyFrame flags the window copy path. |
| `UI/Android/src/main/cpp/SurfaceControlPresenter.cpp:41–45,83–99,147–169,201–205,222–229,248–252` | SurfaceTransaction measures CPU work. FramePresent runs asynchronously from submitting a new buffer to OnComplete. PendingTransactions tracks those callbacks. BuffersInFlight measures presenter ownership. ReleaseFenceWait spans asynchronous notification or teardown. BufferRelease and ReleasedBitmap track the normal hand-back. |

For a single page, match a rendering opportunity by VSyncNs and page. The top-level compositor context ID equals the page ID (`Libraries/LibWebCommon/Page/CompositorContextId.h:17–21`). Match a GPU work token to the ordered occurrence of (Page, Bitmap) at delivery and UI receipt, respecting release before reuse. FramePresent has a separate cookie. Scrolling can reuse an existing list many times and multiple inputs can merge. A universal 1:1 frame ID would be misleading. Counters from different contexts can interleave and capture boundaries can truncate outstanding async sections. Use one active page and check for lost trace packets.

## Build and verification record

| Check | Result |
|---|---|
| Native profiling build, arm64-v8a | **Blocked** in vcpkg compiler detection. CMake 3.31.6, Ninja, Rust 1.98.0, its Android target and pinned vcpkg bootstrap were available. The required SDK/NDK toolchain at `ndk/29.0.13599879/build/cmake/android.toolchain.cmake` was missing. The entire writable volume is 7.9 GiB. The documented native build requires about 25 GB free. No APK, NDK link, Gradle packaging or Actions run was produced. |
| Host `cargo test --locked --offline -p compositor_core --lib` | 136 passed, 0 failed. Used the pinned LLVM headers and system HarfBuzz for the host build. |
| Android-target Rust check with `LADYBIRD_LINKS_AK=1` and `CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS=--cfg=ladybird_android_frame_tracing` | `cargo check --locked --target aarch64-linux-android -p compositor_core -p libweb_rust` passed. This checks types without linking Android libraries. |
| `Tests/Compositor/TestVSyncScheduler.cpp:72–85` | Added coverage for varying callback lag, missed refreshes, invalid and future timestamps. Host C++23 syntax checks covered this file, the Android scheduler and presenter in both modes with stand-in Android and generated declarations. The full LibTest executable was not linked. The separate replay above ran the timestamp helper and Rust gate. |
| Extracted Vulkan probes with mock entry points | Argument forwarding, return values, enabled/disabled section balance and zero-timeout bypass passed on host. Real Skia loader dispatch needs Android verification. |
| Tooling | Shell syntax, workflow YAML, Rust formatting, diff whitespace and Perfetto config protobuf parsing passed. All five queries executed on official Trace Processor v54.0. Six synthetic surface events gave two clean, two missed, two stuffing (one overlap), one dropped, one unmatched and four distinct presentations. This checks accounting only. |
| Phone and regression matrix | No ADB device, Pixel hardware or original trace file was available. All device benchmarks, Android smoke tests and functional checks below remain unrun. |

## Building and installing matched APKs

Use [the Android build prerequisites](BuildInstructionsAndroid.md) on Linux x86-64, Java 21, SDK platform and build-tools 35, SDK CMake 3.31.6 with Ninja, NDK 29.0.13599879 (SDK manager channel 3), and rustup with the pinned toolchain. Allow extra space for symbols and separate builds. The local commit `e93d9449bdb` adds tracing while retaining the original clock. `4c4bf149e59` changes the clock and adds the test. Use the first and second commits respectively if patches were reapplied under new IDs. Use clean worktrees or save the APK and symbols before switching revisions. Keep the same signing key and build options.

```sh
# In each checkout, from the repository root
rustup toolchain install
rustup target add aarch64-linux-android
LADYBIRD_ANDROID_FRAME_TRACING=ON UI/Android/build-native.sh arm64-v8a
(cd UI/Android && ./gradlew --no-daemon assembleDebug assembleDebugAndroidTest \
  -PladybirdNativeBuildDir=../../Build/android-arm64-v8a)
out="$HOME/vedalia-profiles/$(git rev-parse --short HEAD)"
mkdir -p "$out/symbols"
cp UI/Android/build/helpers/arm64-v8a/*.so UI/Android/build/prebuilt-jni/arm64-v8a/*.so "$out/symbols/"
cp UI/Android/build/outputs/apk/debug/Ladybird-debug.apk "$out/"
adb install -r "$out/Ladybird-debug.apk"
adb install -r UI/Android/build/outputs/apk/androidTest/debug/Ladybird-debug-androidTest.apk
adb shell am instrument -w org.unllock.ladybird.test/androidx.test.runner.AndroidJUnitRunner
```

Use a dedicated test device with a compatible debug signature. A release signed with another key cannot be updated in place. Preserve existing app data. Save `Build/android-arm64-v8a/lib` if additional unstripped libraries are needed. Check ELF build IDs against the recorded binaries. Alternatively dispatch the existing Android build workflow at each revision with `frame_tracing` enabled, once available in a repository with Actions. It retains debug APK and symbol artifacts for seven days. The local install commands above include the extra instrumentation test APK. Run the native script with OFF to return to a normal build.

## Pixel capture and comparison

1. Use the same Pixel 10 Pro XL, Android 17 build, ARM64 GPU mode, resolution, brightness, battery state, network and 120 Hz display setting. Record exact APK revision, URL/content version, warmup, cache state, orientation, page position and thermal readings (`adb shell dumpsys thermalservice`). Verify the active mode in `adb shell dumpsys display` and the display timeline. Allow cooldown and alternate baseline and patched runs.
2. Keep a fixed copy or replay of each workload where possible. Use a static article, a long image-rich article, a JS-heavy news page, fixed/sticky elements, and a CSS animation page. For each, repeat slow continuous drags, rapid drags and release-to-fling with matched distances, speeds, timing and start positions. Capture at least three runs per combination per build. Separate cold loads from warm scrolling, avoid page ends and use identical active windows. A single 20-second trace per exercise is easiest to compare.
3. Collect the following from the repository root with the desired page loaded. Use unique filenames per run. Start scrolling as capture begins, or trim both traces to the same active range before comparison. The config in `UI/Android/profiling/scroll.pbtxt:1–36` uses wildcard app tracing because the native helpers exec under separate names. Use a test device with unrelated apps closed. Traces may contain sensitive system-wide activity. Verify that app and helper markers are present, that there is no buffer loss, and that optional driver events exist. Respect device tracing restrictions if markers are unavailable.

```sh
profile=UI/Android/profiling
run=patched-article-slow-01
adb shell perfetto --txt -c - -o "/data/misc/perfetto-traces/$run.pftrace" < "$profile/scroll.pbtxt"
adb pull "/data/misc/perfetto-traces/$run.pftrace" .
for query in frames counters threads submits slow-submits
do
  trace_processor_shell -q "$profile/$query.sql" "$run.pftrace" > "$run-$query.csv"
done
```

4. Inspect the layer names first. `frames.sql:1–52` selects the direct Ladybird page surface and joins display tokens, excluding dropped frames and deduplicating identical presentation times. Check unmatched counts and layer lifetime before interpreting FPS. FrameTimeline supplies the presentation proxy and deadline counts (`lb_presentations.presented_frames`, `lb_deadlines.missed_deadlines`). App OnComplete callbacks alone cannot establish visibility. Classifications can overlap. Report each run's FPS, median, P95, P99, long intervals and counts per classified frame, then summarize across repeats with the median and range. The 12.5 ms diagnostic threshold is specific to the 120 Hz evaluation. Recompute 1.5 periods for other rates.
5. `counters.sql:1–14` reports process counters and RSS samples. For TickIntervalNs the short column for the configured refresh rate counts intervals below half a period. Check for an outstanding request and a preceding delivery before attributing a skip. The baseline uses callback intervals and measures TickAgeNs since callback entry. The patch uses VSYNC intervals and age since VSYNC. CallbackDelayNs is comparable across builds. Assess whether subsequent WebContent opportunities and presentation gaps improve together. Independent between-tick updates need separate inspection.
6. `threads.sql:1–15` separates running time, runnable delay, sleeping and uninterruptible waits by process and thread. `submits.sql:1–15` groups slices by caller. `slow-submits.sql:1–17` intersects compositor main-thread submits of at least 2 ms with thread states. Keep driver QueueSubmit and enclosing GPUSubmit results separate. Compare the same caller and layer on clean and janky frames. Look for runnable starvation, driver CPU samples, blocking functions, fence events or cache pressure. Sleeping alone cannot identify a mutex. Use per-thread execution and wakeups to test contention before changing IPC or polling.
7. For stuffing, check whether PendingTransactions grows while stores are still free, or NoFreeStore rises while release fences are outstanding. Compare acquisition, delivery, transaction and release timing to the expected display deadline and look for off-tick deliveries. Distinguish stale producer work from slow SurfaceFlinger consumption. Correlate raster and tile allocation spikes, long layout and recording joins with the same gaps. The supplied 49 classifications alone cannot establish a better buffer count.
8. Compare memory with the same per-process RSS counters and separate `adb shell dumpsys meminfo -a PID` samples for UI and helpers. Shared memory may be counted multiple times in RSS. Use GPU busy counters only when exposed by the vendor. GPU frequency alone gives no utilization measurement. For input latency use a verified event-to-frame link or synchronized high-speed video of touch and screen. A nearest-timestamp match can silently attribute an unrelated frame to an input.
9. For a separate copy-path control run, record the current value with `adb shell getprop debug.ladybird.frames`. Set `adb shell setprop debug.ladybird.frames copied`, force-stop `org.unllock.ladybird` and relaunch. Check CopyFrame and select the window layer in a copy of frames.sql. Restore the original property and restart for direct tests (`direct` selects the normal path, as does an unset value). Confirm SurfaceTransaction and the page layer. This diagnostic also changes sharing and early delivery, so it cannot isolate memcpy cost.

For separate native CPU sampling, use the matching NDK Simpleperf scripts and the saved symbol directory with the debuggable app running. Verify that the specific helper PIDs and native symbols of interest appear in the report. Some devices restrict recording of isolated or exec'd helpers. Record missing coverage and keep sandboxing enabled.

```sh
sp="$ANDROID_HOME/ndk/29.0.13599879/simpleperf"
cd "$out"
python3 "$sp/app_profiler.py" -p org.unllock.ladybird --native_lib_dir "$out/symbols" \
  -r "-e cpu-cycles:u -f 500 --duration 20 --call-graph fp"
python3 "$sp/report_html.py" -i perf.data
```

## Acceptance and risks

Repeat refresh checks at 60, 90 and 120 Hz where supported, including adaptive switches. Check scroll and gesture cancellation, nested scrolling, pinch zoom, tab changes, back/forward navigation, animated and sticky content, video, WebGL, screen rotation and background/foreground transitions. Verify correct clipping, ordering and fence release during rapid resize and tab destruction. After repeated cycles, check outstanding stores, transactions, GPU work, file descriptors and memory for growth. Retaining a currently displayed buffer is expected.

A more accurate, earlier frame timestamp can change animation sampling, reduce reuse of late cached ticks, and admit more rendering work under stress. Check CPU, energy, memory and input latency alongside the tails. Investigate stale refresh metadata, event-loop delays, synchronous scroll IPC, queue submission and release timing if the measured symptom persists. The target at 120 Hz is P95 near 8.33 ms with materially less stuffing and at least 75% fewer dropped frames and deadline misses where achievable. None of those gains has been measured. There is no evidence yet for reducing buffer depth, dropping queued transactions, changing fence ownership, new raster caches or forcing synchronous submission.

## Pull request summary

Use Android's Choreographer frame timestamp for the compositor's cached and dispatched VSYNC times. This prevents variable callback delay from suppressing a requested full-rate tick. Add multi-rate regression coverage and opt-in tracing across input, WebContent, Skia Vulkan and SurfaceControl with a matched baseline and Perfetto queries. Host compositor tests and Android Rust checks passed. The native Android build and Pixel frame-pacing and functional comparisons are pending.
