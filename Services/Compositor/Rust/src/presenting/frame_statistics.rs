/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How the frames of a context came and what they cost, which the compositor layers overlay keeps while it is on and
//! tells over three spans: the last second, the last five seconds, and since the counts were last zeroed.
//!
//! The spans end with the latest frame rather than now, and a frame that only the overlay needed, to fade a highlight, is
//! left out. The numbers therefore stand still while the page does, and showing them needs no frames.

use super::PresentBlocker;
use ak::time::{Duration, MonotonicTime};
use std::collections::VecDeque;

const RECENT_SPANS: [(Duration, &str); 2] = [
    (Duration::from_milliseconds(1000), "1 s"),
    (Duration::from_milliseconds(5000), "5 s"),
];
const NAME_OF_SPAN_SINCE_RESET: &str = "since reset";
const LONGEST_RECENT_SPAN: Duration = Duration::from_milliseconds(5000);
// The frames of the longest recent span on a display that refreshes 240 times a second.
const MAXIMUM_RECENT_FRAME_COUNT: usize = 1200;

// Frames further apart than this have a rest between them, during which nothing was to be shown, unless frames were due
// all along.
const SHORTEST_REST: Duration = Duration::from_milliseconds(100);

// NB: VSyncSchedulerAndroid.cpp has the frame of a refresh wait this long for the input of that refresh.
const TIME_AFTER_REFRESH_THAT_INPUT_BELONGS_TO_IT: Duration = Duration::from_milliseconds(5);

// How long after the compositor is done with a frame it has heard of all that arrived meanwhile.
const TIME_TO_HEAR_OF_WHAT_ARRIVED_DURING_FRAME: Duration = Duration::from_microseconds(1500);

const SHORTEST_REFRESH_INTERVAL: Duration = Duration::from_milliseconds(1);
const MAXIMUM_WAIT_COUNT_OF_A_FRAME: usize = 64;

fn milliseconds(duration: Duration) -> f64 {
    duration.to_nanoseconds() as f64 / 1e6
}

/// What kept the frame that was due with a refresh of the display from being presented with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WhyRefreshWasMissed {
    /// The compositor was still at work when the display refreshed, and turned to a later refresh once it was done.
    CompositorWasBusy,
    PresentWasBlocked(PresentBlocker),
}

impl WhyRefreshWasMissed {
    const ALL: [WhyRefreshWasMissed; 5] = [
        WhyRefreshWasMissed::CompositorWasBusy,
        WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::StoreIsRenderedInto),
        WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::FrameWithoutStoreIsInFlight),
        WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::NoStoreIsFree),
        WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::StackIsBeingPrepared),
    ];

    fn index(self) -> usize {
        match self {
            WhyRefreshWasMissed::CompositorWasBusy => 0,
            WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::StoreIsRenderedInto) => 1,
            WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::FrameWithoutStoreIsInFlight) => 2,
            WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::NoStoreIsFree) => 3,
            WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::StackIsBeingPrepared) => 4,
        }
    }

    fn name(self) -> &'static str {
        match self {
            WhyRefreshWasMissed::CompositorWasBusy => "the compositor was busy",
            WhyRefreshWasMissed::PresentWasBlocked(blocker) => blocker.name(),
        }
    }
}

/// How many refreshes were missed, by why.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MissedRefreshes([u32; WhyRefreshWasMissed::ALL.len()]);

impl MissedRefreshes {
    fn add(&mut self, why: WhyRefreshWasMissed, count: i64) {
        self.0[why.index()] += u32::try_from(count.max(0)).unwrap_or(u32::MAX);
    }

    fn add_all_of(&mut self, other: &MissedRefreshes) {
        for (count, other_count) in self.0.iter_mut().zip(&other.0) {
            *count += other_count;
        }
    }

    fn total(&self) -> u32 {
        self.0.iter().sum()
    }

    /// Why the refreshes since the counts were last zeroed were missed, the most common reason first.
    fn text(&self) -> Option<String> {
        let mut reasons: Vec<(u32, &str)> = WhyRefreshWasMissed::ALL
            .iter()
            .map(|why| (self.0[why.index()], why.name()))
            .filter(|(count, _)| *count != 0)
            .collect();
        reasons.sort_by(|(count, _), (other_count, _)| other_count.cmp(count));
        let reasons: Vec<String> = reasons
            .iter()
            .map(|(count, name)| format!("{count} as {name}"))
            .collect();
        (!reasons.is_empty()).then(|| format!("missed since reset: {}", reasons.join(", ")))
    }
}

/// How a frame follows the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PaceOfFrame {
    refresh: MonotonicTime,
    /// How long after the frame before it, unless nothing was to be shown for a while between them.
    interval: Option<Duration>,
    /// The refreshes without a frame before it that one was due with.
    missed: MissedRefreshes,
}

/// Follows which refreshes of the display had a frame, which needed none, and which went without the frame that was due.
///
/// A refresh is due a frame where something new was to be shown by then. That is known of a refresh whose tick finds a
/// frame that cannot be presented yet. A refresh that passes while the compositor is at work has no tick at all: the next
/// one is of a later refresh. Whether such a refresh was due a frame is told by when the frame came to be wanted.
#[derive(Default)]
struct PaceOfRefreshes {
    refresh_interval: Option<Duration>,
    /// An interval between two ticks that were asked for in time, which is longer than the refresh interval. The display
    /// has slowed down once another one like it follows.
    longer_interval: Option<Duration>,
    latest_tick: Option<MonotonicTime>,
    /// The latest refresh that had a frame, or needed none.
    latest_refresh_served: Option<MonotonicTime>,
    refresh_of_latest_frame: Option<MonotonicTime>,
    /// When the compositor was done with the latest frame, until a refresh that needs none comes after it.
    done_with_latest_frame_at: Option<MonotonicTime>,
    /// The refreshes past this time are due a frame, if a frame is wanted.
    frame_is_due_after: Option<MonotonicTime>,
    next_frame_shows_input: bool,
    /// From which refresh on the wanted frame waits, and for what, until the next of these.
    waits_of_frame: Vec<(MonotonicTime, PresentBlocker)>,
}

impl PaceOfRefreshes {
    fn note_tick(&mut self, refresh: MonotonicTime) {
        let Some(previous_tick) = self.latest_tick.replace(refresh) else {
            return;
        };
        let interval = refresh - previous_tick;
        if interval < SHORTEST_REFRESH_INTERVAL || interval > SHORTEST_REST {
            self.longer_interval = None;
            return;
        }
        let Some(refresh_interval) = self.refresh_interval else {
            self.refresh_interval = Some(interval);
            return;
        };
        let compared_with = |other: Duration| milliseconds(interval) / milliseconds(other);
        if compared_with(refresh_interval) < 0.9 {
            self.refresh_interval = Some(interval);
            self.longer_interval = None;
            return;
        }
        if compared_with(refresh_interval) < 1.1 {
            self.longer_interval = None;
            return;
        }
        // The display would have ticked sooner had it refreshed sooner, as it was asked to and the compositor could hear.
        let next_refresh_expected = previous_tick + refresh_interval;
        let was_asked_in_time = self
            .frame_is_due_after
            .is_some_and(|due_after| due_after < next_refresh_expected);
        let could_hear = self
            .done_with_latest_frame_at
            .is_none_or(|done_at| done_at < next_refresh_expected);
        if !was_asked_in_time || !could_hear {
            self.longer_interval = None;
        } else if self
            .longer_interval
            .replace(interval)
            .is_some_and(|longer_interval| (0.9..1.1).contains(&compared_with(longer_interval)))
        {
            self.refresh_interval = Some(interval);
            self.longer_interval = None;
        }
    }

    /// Has the next frame follow none, though the display refreshes as it did.
    fn forget_frames(&mut self) {
        *self = Self {
            refresh_interval: self.refresh_interval,
            latest_tick: self.latest_tick,
            ..Self::default()
        };
    }

    fn next_frame_shows_input(&mut self) {
        self.next_frame_shows_input = true;
    }

    /// Takes in that a frame was asked for at `now`.
    fn frame_is_wanted(&mut self, now: MonotonicTime) {
        let arrived_during_latest_frame = self.may_yet_hear_of_what_arrived_during_latest_frame(now);
        let shows_input = std::mem::take(&mut self.next_frame_shows_input);
        let due_after = match self.refresh_of_latest_frame {
            Some(refresh) if arrived_during_latest_frame => refresh,
            _ if shows_input => now - TIME_AFTER_REFRESH_THAT_INPUT_BELONGS_TO_IT,
            _ => now,
        };
        self.is_due_after(due_after);
    }

    fn is_due_after(&mut self, time: MonotonicTime) {
        self.frame_is_due_after = Some(self.frame_is_due_after.map_or(time, |due_after| due_after.min(time)));
    }

    fn frame_is_wanted_after_tick(&mut self) {
        if let Some(tick) = self.latest_tick {
            self.is_due_after(tick);
        }
    }

    fn tick_needs_no_frame(&mut self, now: MonotonicTime) {
        // What arrived during the latest frame can be heard of after the tick, and was due before it.
        if self.frame_is_due_after.is_none() && self.may_yet_hear_of_what_arrived_during_latest_frame(now) {
            return;
        }
        self.latest_refresh_served = self.latest_tick;
        self.forget_wanted_frame();
    }

    fn may_yet_hear_of_what_arrived_during_latest_frame(&self, now: MonotonicTime) -> bool {
        self.done_with_latest_frame_at
            .is_some_and(|done_at| now - done_at <= TIME_TO_HEAR_OF_WHAT_ARRIVED_DURING_FRAME)
    }

    fn forget_wanted_frame(&mut self) {
        self.done_with_latest_frame_at = None;
        self.frame_is_due_after = None;
        self.next_frame_shows_input = false;
        self.waits_of_frame.clear();
    }

    fn frame_waits(&mut self, blocker: PresentBlocker) {
        let Some(tick) = self.latest_tick else {
            return;
        };
        let waits_for_it_already = self.waits_of_frame.last().is_some_and(|(_, latest)| *latest == blocker);
        if !waits_for_it_already && self.waits_of_frame.len() < MAXIMUM_WAIT_COUNT_OF_A_FRAME {
            self.waits_of_frame.push((tick, blocker));
        }
    }

    /// The refresh that a frame presented at `now` goes with, which can have come since the latest tick, as nobody asks
    /// for a tick while a frame waits for its layers.
    fn latest_refresh_by(&self, now: MonotonicTime) -> MonotonicTime {
        let Some(tick) = self.latest_tick else {
            return now;
        };
        let refreshes_since_tick = self.refresh_interval.map_or(0.0, |refresh_interval| {
            (milliseconds(now - tick) / milliseconds(refresh_interval)).floor()
        });
        if refreshes_since_tick < 1.0 {
            return tick;
        }
        let refresh_interval = self.refresh_interval.map_or(0.0, Duration::to_seconds_f64);
        tick + Duration::from_seconds_f64(refreshes_since_tick * refresh_interval)
    }

    fn frame_is_presented(&mut self, now: MonotonicTime, done_at: MonotonicTime) -> PaceOfFrame {
        let refresh = self.latest_refresh_by(now);
        let missed = self.refreshes_missed_until(refresh);
        let interval = self.refresh_of_latest_frame.and_then(|refresh_of_latest_frame| {
            let interval = refresh - refresh_of_latest_frame;
            let was_due_all_along = self.refresh_interval.is_some()
                && i64::from(missed.total()) >= self.refreshes_between(refresh_of_latest_frame, refresh) - 1;
            (interval > Duration::zero() && (interval < SHORTEST_REST || was_due_all_along)).then_some(interval)
        });
        self.forget_wanted_frame();
        // Before the display ticks for the first time, nobody knows how long ago it refreshed.
        let refresh_if_known = self.latest_tick.map(|_| refresh);
        self.latest_refresh_served = refresh_if_known;
        self.refresh_of_latest_frame = refresh_if_known;
        self.done_with_latest_frame_at = Some(done_at);
        PaceOfFrame {
            refresh,
            interval,
            missed,
        }
    }

    /// How many refreshes later than `earlier` the refresh at `later` is.
    fn refreshes_between(&self, earlier: MonotonicTime, later: MonotonicTime) -> i64 {
        self.refresh_interval.map_or(0, |refresh_interval| {
            (milliseconds(later - earlier) / milliseconds(refresh_interval)).round() as i64
        })
    }

    fn refreshes_missed_until(&self, refresh: MonotonicTime) -> MissedRefreshes {
        let mut missed = MissedRefreshes::default();
        let mut end_of_wait = refresh;
        for (start_of_wait, blocker) in self.waits_of_frame.iter().rev() {
            missed.add(
                WhyRefreshWasMissed::PresentWasBlocked(*blocker),
                self.refreshes_between(*start_of_wait, end_of_wait),
            );
            end_of_wait = *start_of_wait;
        }
        if let (Some(due_after), Some(refresh_interval), Some(latest_refresh_served)) = (
            self.frame_is_due_after,
            self.refresh_interval,
            self.latest_refresh_served,
        ) {
            // NB: What arrives just before a refresh comes too late for it.
            let refreshes_due =
                (milliseconds(refresh - due_after) / milliseconds(refresh_interval) - 0.1).ceil() as i64 - 1;
            let refreshes_not_served = self.refreshes_between(latest_refresh_served, refresh) - 1;
            missed.add(
                WhyRefreshWasMissed::CompositorWasBusy,
                refreshes_due.min(refreshes_not_served) - i64::from(missed.total()),
            );
        }
        missed
    }
}

/// What a frame took of the compositor's thread and did there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CostOfFrame {
    /// From when the compositor turned to the frame until the frame was on its way, less what the overlay took.
    pub compositor_time: Duration,
    pub raster_time: Duration,
    /// Less what the overlay took.
    pub composite_time: Duration,
    pub submit_time: Duration,
    pub overlay_time: Duration,
    pub work_counts: FrameWorkCounts,
}

/// What a frame did to bring the tiles of its layers up to date, and what it composites them in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameWorkCounts {
    pub tiles_rastered: u64,
    pub pixels_rastered: u64,
    pub tile_surfaces_made: u64,
    /// Whether the frame rastered them or found them rastered.
    pub shown_tiles_holding_surfaces: u64,
    pub shown_tiles_of_one_color: u64,
    pub tiles_covered_by_opaque_tiles_above: u64,
    pub cells_binned: u64,
    pub chunks_placed: u64,
    pub effects: EffectsComposited,
    /// Whether the frame took a plan of layers into use that the frame before was not drawn with.
    pub took_plan_into_use: bool,
    /// From when the frame before had rastered its tiles until this one had.
    pub since_frame_before: TileTotals,
}

impl FrameWorkCounts {
    /// Takes in what keying the tiles of a stack took that the frame then put off.
    pub fn add_keying_of_stack_put_off(&mut self, stack_put_off: &FrameWorkCounts) {
        self.cells_binned += stack_put_off.cells_binned;
        self.chunks_placed += stack_put_off.chunks_placed;
    }
}

/// What the tiles of a context went through, in counts that only grow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileTotals {
    /// The surfaces made to hold tiles, and to raster several tiles at once in.
    pub surfaces_made: u64,
    /// The tiles whose pixels were let go of while content could still have come back to them.
    pub tiles_evicted: u64,
    /// The tiles rastered for the frames to come, after a frame was on its way.
    pub tiles_rastered_ahead: u64,
}

impl TileTotals {
    pub fn since(self, earlier: TileTotals) -> TileTotals {
        TileTotals {
            surfaces_made: self.surfaces_made - earlier.surfaces_made,
            tiles_evicted: self.tiles_evicted - earlier.tiles_evicted,
            tiles_rastered_ahead: self.tiles_rastered_ahead - earlier.tiles_rastered_ahead,
        }
    }
}

/// The effects that a frame applies as it composites its layers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectsComposited {
    pub count: u64,
    /// How many of them filter what is below them.
    pub backdrop_count: u64,
    pub pixels_of_backdrops: u64,
}

struct Frame {
    /// Names the frame's work on the GPU.
    token: u64,
    pace: PaceOfFrame,
    cost: CostOfFrame,
    /// How long after the page was told to draw what it drew arrived, if the frame is the first to show it.
    page_time: Option<Duration>,
    /// From when the frame was submitted until the GPU was done with it.
    gpu_time: Option<Duration>,
}

/// How long things took, to a tenth of a millisecond.
#[derive(Default)]
struct Durations {
    count_by_tenth_of_a_millisecond: Vec<u32>,
    count: u64,
    sum: Duration,
    longest: Duration,
}

const LONGEST_DURATION_COUNTED_IN_TENTHS_OF_A_MILLISECOND: usize = 1000;

impl Durations {
    fn add(&mut self, duration: Duration) {
        let tenths = (milliseconds(duration) * 10.0).round().max(0.0) as usize;
        let tenths = tenths.min(LONGEST_DURATION_COUNTED_IN_TENTHS_OF_A_MILLISECOND);
        if self.count_by_tenth_of_a_millisecond.len() <= tenths {
            self.count_by_tenth_of_a_millisecond.resize(tenths + 1, 0);
        }
        self.count_by_tenth_of_a_millisecond[tenths] += 1;
        self.count += 1;
        self.sum += duration;
        self.longest = self.longest.max(duration);
    }

    /// The shortest time, in milliseconds, that `percent` of a hundred took no longer than.
    fn percentile(&self, percent: u64) -> Option<f64> {
        let rank = (self.count * percent).div_ceil(100).max(1);
        let mut counted = 0;
        for (tenths, count) in self.count_by_tenth_of_a_millisecond.iter().enumerate() {
            counted += u64::from(*count);
            if counted >= rank {
                return Some(if tenths == LONGEST_DURATION_COUNTED_IN_TENTHS_OF_A_MILLISECOND {
                    milliseconds(self.longest)
                } else {
                    tenths as f64 / 10.0
                });
            }
        }
        None
    }

    fn percentiles_text(&self) -> String {
        match (self.percentile(50), self.percentile(95), self.percentile(99)) {
            (Some(p50), Some(p95), Some(p99)) => format!("{p50:.1}/{p95:.1}/{p99:.1}"),
            _ => NOTHING_TO_TELL.into(),
        }
    }
}

const NOTHING_TO_TELL: &str = "-";

#[derive(Default)]
struct FramesOfSpan {
    frame_count: u64,
    frame_count_after_missed_refreshes: u64,
    missed: MissedRefreshes,
    intervals: Durations,
    compositor_times: Durations,
    raster_times: Durations,
    composite_times: Durations,
    submit_times: Durations,
    overlay_times: Durations,
    page_times: Durations,
    gpu_times: Durations,
    shown_tiles_holding_surfaces: u64,
    tiles_rastered: u64,
    pixels_rastered: u64,
    effects: EffectsComposited,
    tiles: TileTotals,
}

impl FramesOfSpan {
    fn add(&mut self, frame: &Frame) {
        let Frame {
            token: _,
            pace,
            cost,
            page_time,
            gpu_time,
        } = frame;
        self.frame_count += 1;
        self.frame_count_after_missed_refreshes += u64::from(pace.missed.total() != 0);
        self.missed.add_all_of(&pace.missed);
        if let Some(interval) = pace.interval {
            self.intervals.add(interval);
        }
        let CostOfFrame {
            compositor_time,
            raster_time,
            composite_time,
            submit_time,
            overlay_time,
            work_counts,
        } = cost;
        self.compositor_times.add(*compositor_time);
        self.raster_times.add(*raster_time);
        self.composite_times.add(*composite_time);
        self.submit_times.add(*submit_time);
        self.overlay_times.add(*overlay_time);
        if let Some(page_time) = page_time {
            self.page_times.add(*page_time);
        }
        if let Some(gpu_time) = gpu_time {
            self.gpu_times.add(*gpu_time);
        }
        self.shown_tiles_holding_surfaces += work_counts.shown_tiles_holding_surfaces;
        self.tiles_rastered += work_counts.tiles_rastered;
        self.pixels_rastered += work_counts.pixels_rastered;
        self.effects.count += work_counts.effects.count;
        self.effects.backdrop_count += work_counts.effects.backdrop_count;
        self.effects.pixels_of_backdrops += work_counts.effects.pixels_of_backdrops;
        self.tiles.surfaces_made += work_counts.since_frame_before.surfaces_made;
        self.tiles.tiles_evicted += work_counts.since_frame_before.tiles_evicted;
        self.tiles.tiles_rastered_ahead += work_counts.since_frame_before.tiles_rastered_ahead;
    }

    fn frames_per_second_text(&self) -> String {
        if self.intervals.count == 0 {
            return NOTHING_TO_TELL.into();
        }
        let frames_per_second = self.intervals.count as f64 * 1000.0 / milliseconds(self.intervals.sum);
        format!("{frames_per_second:.1}")
    }

    fn missed_text(&self) -> String {
        if self.frame_count == 0 {
            return NOTHING_TO_TELL.into();
        }
        self.missed.total().to_string()
    }

    fn janky_text(&self) -> String {
        percentage_text(self.frame_count_after_missed_refreshes, self.frame_count)
    }

    fn reused_text(&self) -> String {
        percentage_text(
            self.shown_tiles_holding_surfaces.saturating_sub(self.tiles_rastered),
            self.shown_tiles_holding_surfaces,
        )
    }

    fn per_frame(&self, sum: u64) -> f64 {
        sum as f64 / self.frame_count.max(1) as f64
    }

    fn count_per_frame_text(&self, sum: u64) -> String {
        if self.frame_count == 0 {
            return NOTHING_TO_TELL.into();
        }
        format!("{:.2}", self.per_frame(sum))
    }

    fn megapixels_per_frame_text(&self, pixel_count: u64) -> String {
        if self.frame_count == 0 {
            return NOTHING_TO_TELL.into();
        }
        format!("{:.2}", self.per_frame(pixel_count) / 1e6)
    }
}

fn percentage_text(part: u64, whole: u64) -> String {
    if whole == 0 {
        return NOTHING_TO_TELL.into();
    }
    format!("{:.1}%", part as f64 * 100.0 / whole as f64)
}

type TextOfSpan = fn(&FramesOfSpan) -> String;

// The times are the ones that half of the frames, 95 and 99 of a hundred took no longer than. What is told of tiles and
// effects is per frame, except for the surfaces made and the tiles evicted, which are all of the span.
const ROWS: [(&str, TextOfSpan); 20] = [
    ("fps", FramesOfSpan::frames_per_second_text),
    ("missed", FramesOfSpan::missed_text),
    ("janky", FramesOfSpan::janky_text),
    ("interval ms", |span| span.intervals.percentiles_text()),
    ("frame ms", |span| span.compositor_times.percentiles_text()),
    ("raster ms", |span| span.raster_times.percentiles_text()),
    ("composite ms", |span| span.composite_times.percentiles_text()),
    ("submit ms", |span| span.submit_times.percentiles_text()),
    ("gpu ms", |span| span.gpu_times.percentiles_text()),
    ("page ms", |span| span.page_times.percentiles_text()),
    ("overlay ms", |span| span.overlay_times.percentiles_text()),
    ("tiles shown", |span| {
        span.count_per_frame_text(span.shown_tiles_holding_surfaces)
    }),
    ("  reused", FramesOfSpan::reused_text),
    ("  rastered", |span| span.count_per_frame_text(span.tiles_rastered)),
    ("  ahead", |span| {
        span.count_per_frame_text(span.tiles.tiles_rastered_ahead)
    }),
    ("Mpx rastered", |span| {
        span.megapixels_per_frame_text(span.pixels_rastered)
    }),
    ("made/evicted", |span| {
        format!("{}/{}", span.tiles.surfaces_made, span.tiles.tiles_evicted)
    }),
    ("effects", |span| span.count_per_frame_text(span.effects.count)),
    ("  backdrops", |span| {
        span.count_per_frame_text(span.effects.backdrop_count)
    }),
    ("  Mpx below", |span| {
        span.megapixels_per_frame_text(span.effects.pixels_of_backdrops)
    }),
];

const WIDTH_OF_ROW_NAMES: usize = 12;
const WIDTH_OF_SPANS: usize = 14;

fn line_of_table(name: &str, cells: impl IntoIterator<Item = String>) -> String {
    let mut line = format!("{name:<WIDTH_OF_ROW_NAMES$}");
    for cell in cells {
        // NB: A cell that is wider than its span keeps a space before it.
        line.push(' ');
        line.push_str(&format!("{cell:>width$}", width = WIDTH_OF_SPANS - 1));
    }
    line
}

#[derive(Default)]
pub struct FrameStatistics {
    pace: PaceOfRefreshes,
    recent_frames: VecDeque<Frame>,
    since_reset: FramesOfSpan,
    next_frame_is_of_overlay: bool,
    page_was_told_to_draw_at: Option<MonotonicTime>,
    page_time_of_next_frame: Option<Duration>,
}

impl FrameStatistics {
    /// Forgets all that was counted, and what the next frame would tell of the time before.
    pub fn reset(&mut self) {
        let mut pace = std::mem::take(&mut self.pace);
        pace.forget_frames();
        *self = Self {
            pace,
            ..Self::default()
        };
    }

    /// Takes in a tick of the display, which is of the refresh at `refresh`.
    pub fn note_tick(&mut self, refresh: MonotonicTime) {
        self.pace.note_tick(refresh);
    }

    /// Takes in that the frame asked for next shows input, whose refresh is the one that came just before it.
    pub fn next_frame_shows_input(&mut self) {
        self.pace.next_frame_shows_input();
    }

    /// Takes in that there is something new to show as of `now`.
    pub fn frame_is_wanted(&mut self, now: MonotonicTime) {
        self.next_frame_is_of_overlay = false;
        self.pace.frame_is_wanted(now);
    }

    /// Takes in that an animation goes on past the latest tick, so that the refresh after it is due a frame.
    pub fn frame_is_wanted_after_tick(&mut self) {
        self.next_frame_is_of_overlay = false;
        self.pace.frame_is_wanted_after_tick();
    }

    /// Takes in that no frame is wanted any longer, as when the context is hidden.
    pub fn frame_is_no_longer_wanted(&mut self) {
        self.pace.forget_wanted_frame();
    }

    /// Takes in that there is nothing new to show with the latest tick.
    pub fn tick_needs_no_frame(&mut self, now: MonotonicTime) {
        self.pace.tick_needs_no_frame(now);
    }

    /// Takes in that the latest tick gets a frame that only the overlay needs.
    pub fn only_overlay_needs_frame(&mut self, now: MonotonicTime) {
        self.pace.tick_needs_no_frame(now);
        self.next_frame_is_of_overlay = true;
    }

    /// Takes in that the frame of the latest tick could not be presented.
    pub fn frame_waits(&mut self, blocker: PresentBlocker) {
        self.pace.frame_waits(blocker);
    }

    pub fn page_is_told_to_draw(&mut self, now: MonotonicTime) {
        self.page_was_told_to_draw_at = Some(now);
    }

    /// Takes in that something new arrived from the page, which the next frame shows.
    pub fn page_presents(&mut self, now: MonotonicTime) {
        if let Some(told_to_draw_at) = self.page_was_told_to_draw_at.take() {
            self.page_time_of_next_frame = Some(now - told_to_draw_at);
        }
        self.frame_is_wanted(now);
    }

    /// Takes in a frame that the compositor turned to at `now` and was done with at `done_at`, unless only the overlay
    /// needed it.
    pub fn frame_is_presented(&mut self, now: MonotonicTime, done_at: MonotonicTime, token: u64, cost: CostOfFrame) {
        if std::mem::take(&mut self.next_frame_is_of_overlay) {
            return;
        }
        let frame = Frame {
            token,
            pace: self.pace.frame_is_presented(now, done_at),
            cost,
            page_time: self.page_time_of_next_frame.take(),
            gpu_time: None,
        };
        self.since_reset.add(&frame);
        while self.recent_frames.len() == MAXIMUM_RECENT_FRAME_COUNT
            || self
                .recent_frames
                .front()
                .is_some_and(|oldest| frame.pace.refresh - oldest.pace.refresh >= LONGEST_RECENT_SPAN)
        {
            self.recent_frames.pop_front();
        }
        self.recent_frames.push_back(frame);
    }

    pub fn gpu_is_done_with_frame(&mut self, token: u64, gpu_time: Duration) {
        if let Some(frame) = self.recent_frames.iter_mut().rev().find(|frame| frame.token == token)
            && frame.gpu_time.replace(gpu_time).is_none()
        {
            self.since_reset.gpu_times.add(gpu_time);
        }
    }

    /// The statistics as a table for a font whose characters are all as wide, line by line, for a display that refreshes
    /// `display_refresh_rate` times a second at its fastest. Empty until there is a frame to tell of.
    pub fn lines(&self, display_refresh_rate: f64) -> Vec<String> {
        let Some(latest_frame) = self.recent_frames.back() else {
            return Vec::new();
        };
        let mut recent_spans = RECENT_SPANS.map(|_| FramesOfSpan::default());
        for frame in &self.recent_frames {
            for ((length, _), span) in RECENT_SPANS.iter().zip(&mut recent_spans) {
                if latest_frame.pace.refresh - frame.pace.refresh < *length {
                    span.add(frame);
                }
            }
        }
        let refresh_rate = self
            .pace
            .refresh_interval
            .map_or(display_refresh_rate, |interval| 1000.0 / milliseconds(interval));
        let names_of_spans = RECENT_SPANS
            .iter()
            .map(|(_, name)| *name)
            .chain([NAME_OF_SPAN_SINCE_RESET]);
        let mut lines = vec![line_of_table(
            &format!("{refresh_rate:.0} Hz"),
            names_of_spans.map(str::to_owned),
        )];
        lines.extend(ROWS.iter().map(|(name, text_of_span)| {
            let spans = recent_spans.iter().chain([&self.since_reset]);
            line_of_table(name, spans.map(text_of_span))
        }));
        lines.extend(self.since_reset.missed.text());
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: f64 = 10_000.0;
    const REFRESH: f64 = 1000.0 / 120.0;

    fn at(milliseconds: f64) -> MonotonicTime {
        MonotonicTime::from_nanoseconds(((START + milliseconds) * 1e6).round() as i64)
    }

    fn lasting(milliseconds: f64) -> Duration {
        Duration::from_nanoseconds((milliseconds * 1e6).round() as i64)
    }

    // The frames that the compositor presents on a display that refreshes 120 times a second, whose refreshes are told
    // apart by their number.
    #[derive(Default)]
    struct Display {
        statistics: FrameStatistics,
        next_token: u64,
    }

    impl Display {
        fn ticks(&mut self, refresh: usize) {
            self.statistics.note_tick(at(refresh as f64 * REFRESH));
        }

        // The compositor turns to a frame at `start` and is done with it `work` milliseconds later.
        fn presents_frame(&mut self, start: f64, work: f64) {
            self.next_token += 1;
            self.statistics
                .frame_is_presented(at(start), at(start + work), self.next_token, CostOfFrame::default());
        }

        fn presents_frame_with_tick(&mut self, refresh: usize, work: f64) {
            self.ticks(refresh);
            self.presents_frame(refresh as f64 * REFRESH + 0.2, work);
        }

        fn animates_with_tick(&mut self, refresh: usize) {
            self.presents_frame_with_tick(refresh, 2.0);
            self.statistics.frame_is_wanted_after_tick();
        }

        // A step of the finger reaches the compositor so long after the refresh.
        fn finger_moves(&mut self, refresh: usize, after: f64) {
            self.statistics.next_frame_shows_input();
            self.statistics.frame_is_wanted(at(refresh as f64 * REFRESH + after));
        }

        // The frame of the refresh waits for the step of the finger that is of the same refresh.
        fn follows_finger_with_tick(&mut self, refresh: usize) {
            self.ticks(refresh);
            self.finger_moves(refresh, 1.5);
            self.presents_frame(refresh as f64 * REFRESH + 1.5, 2.5);
        }

        fn missed(&self) -> MissedRefreshes {
            self.statistics.since_reset.missed
        }

        fn frames_and_janky_frames(&self) -> (u64, u64) {
            let span = &self.statistics.since_reset;
            (span.frame_count, span.frame_count_after_missed_refreshes)
        }

        fn intervals_in_refreshes(&self) -> Vec<f64> {
            self.statistics
                .recent_frames
                .iter()
                .filter_map(|frame| frame.pace.interval)
                .map(|interval| (milliseconds(interval) / REFRESH * 10.0).round() / 10.0)
                .collect()
        }
    }

    fn missed_as(why: WhyRefreshWasMissed, count: i64) -> MissedRefreshes {
        let mut missed = MissedRefreshes::default();
        missed.add(why, count);
        missed
    }

    #[test]
    fn an_animation_with_a_frame_at_each_refresh_misses_none() {
        let mut display = Display::default();
        for refresh in 0..10 {
            display.animates_with_tick(refresh);
        }
        assert_eq!(display.missed(), MissedRefreshes::default());
        assert_eq!(display.frames_and_janky_frames(), (10, 0));
        assert_eq!(display.intervals_in_refreshes(), [1.0; 9]);
    }

    #[test]
    fn a_refresh_that_passes_while_the_compositor_is_busy_with_a_frame_of_an_animation_is_missed() {
        let mut display = Display::default();
        for refresh in 0..4 {
            display.animates_with_tick(refresh);
        }
        // The frame takes past two refreshes, of which the compositor hears only of the later one.
        display.presents_frame_with_tick(4, 18.0);
        display.statistics.frame_is_wanted_after_tick();
        display.animates_with_tick(6);
        display.animates_with_tick(7);
        assert_eq!(display.missed(), missed_as(WhyRefreshWasMissed::CompositorWasBusy, 1));
        assert_eq!(display.frames_and_janky_frames(), (7, 1));
        assert_eq!(display.intervals_in_refreshes(), [1.0, 1.0, 1.0, 1.0, 2.0, 1.0]);
    }

    #[test]
    fn an_animation_that_shows_something_new_at_every_other_refresh_misses_none() {
        let mut display = Display::default();
        for refresh in 0..10 {
            if refresh % 2 == 0 {
                display.presents_frame_with_tick(refresh, 7.0);
            } else {
                display.ticks(refresh);
                display
                    .statistics
                    .tick_needs_no_frame(at(refresh as f64 * REFRESH + 1.5));
            }
            display.statistics.frame_is_wanted_after_tick();
        }
        assert_eq!(display.missed(), MissedRefreshes::default());
        assert_eq!(display.intervals_in_refreshes(), [2.0; 4]);
    }

    #[test]
    fn a_finger_that_moves_the_page_at_each_refresh_misses_none_whichever_frame_shows_its_steps() {
        let mut display = Display::default();
        for refresh in 0..10 {
            display.follows_finger_with_tick(refresh);
        }
        // From here on, each step comes after the frame of its refresh started, and goes into the next one.
        display.finger_moves(9, 6.0);
        for refresh in 10..20 {
            display.presents_frame_with_tick(refresh, 2.0);
            display.finger_moves(refresh, 6.0);
        }
        assert_eq!(display.missed(), MissedRefreshes::default());
        assert_eq!(display.frames_and_janky_frames(), (20, 0));
        assert_eq!(display.intervals_in_refreshes(), [1.0; 19]);
    }

    #[test]
    fn a_finger_that_rests_for_some_refreshes_makes_the_page_miss_none() {
        let mut display = Display::default();
        for refresh in [0, 1, 2, 3, 5, 6, 9, 10, 40, 41] {
            display.follows_finger_with_tick(refresh);
        }
        assert_eq!(display.missed(), MissedRefreshes::default());
        assert_eq!(display.frames_and_janky_frames(), (10, 0));
        // The long rest is no interval between frames.
        assert_eq!(
            display.intervals_in_refreshes(),
            [1.0, 1.0, 1.0, 2.0, 1.0, 3.0, 1.0, 1.0]
        );
    }

    #[test]
    fn steps_of_the_finger_that_the_compositor_hears_of_only_after_a_long_frame_were_due_during_it() {
        for tick_comes_before_steps in [false, true] {
            let mut display = Display::default();
            for refresh in 0..4 {
                display.follows_finger_with_tick(refresh);
            }
            // The frame of refresh 4 is done 19 ms after it, and then the steps of the refreshes 5 and 6 come in.
            display.ticks(4);
            display.finger_moves(4, 1.5);
            display.presents_frame(4.0 * REFRESH + 1.5, 17.5);
            if tick_comes_before_steps {
                // As one that a highlight of the overlay asked for.
                display.ticks(6);
                display.statistics.tick_needs_no_frame(at(4.0 * REFRESH + 19.1));
                display.finger_moves(4, 19.2);
                display.ticks(7);
                display.presents_frame(7.0 * REFRESH + 1.5, 2.5);
            } else {
                display.finger_moves(4, 19.2);
                display.ticks(6);
                display.presents_frame(6.0 * REFRESH + 3.0, 2.5);
            }
            let missed = if tick_comes_before_steps { 2 } else { 1 };
            assert_eq!(
                display.missed(),
                missed_as(WhyRefreshWasMissed::CompositorWasBusy, missed)
            );
            assert_eq!(
                display.intervals_in_refreshes(),
                [1.0, 1.0, 1.0, 1.0, 1.0 + missed as f64]
            );
        }
    }

    #[test]
    fn a_page_that_draws_at_half_the_rate_of_the_display_makes_it_miss_none() {
        let mut display = Display::default();
        // What the page drew arrives 3 ms after a refresh, for the one after it.
        for refresh in (0..12).step_by(2) {
            display.statistics.page_presents(at(refresh as f64 * REFRESH + 3.0));
            display.presents_frame_with_tick(refresh + 1, 2.0);
        }
        assert_eq!(display.missed(), MissedRefreshes::default());
        assert_eq!(display.intervals_in_refreshes(), [2.0; 5]);
    }

    #[test]
    fn refreshes_whose_frame_waits_are_missed_for_what_it_waits_for() {
        let blocker = PresentBlocker::StackIsBeingPrepared;
        let mut display = Display::default();
        for refresh in 0..4 {
            display.animates_with_tick(refresh);
        }
        // The frame of refresh 4 waits through refresh 5, and is presented just after it.
        for refresh in [4, 5] {
            display.ticks(refresh);
            display.statistics.frame_waits(blocker);
        }
        display.presents_frame(5.0 * REFRESH + 3.0, 2.0);
        assert_eq!(
            display.missed(),
            missed_as(WhyRefreshWasMissed::PresentWasBlocked(blocker), 1)
        );
        // One that is ready before the next refresh stands in for that of its own, and misses none.
        display.ticks(6);
        display.statistics.frame_waits(blocker);
        display.presents_frame(6.0 * REFRESH + 5.0, 2.0);
        assert_eq!(display.missed().total(), 1);
        assert_eq!(display.frames_and_janky_frames(), (6, 1));

        // Nobody asks for a tick while the frame of refresh 7 waits, through the refreshes 8 and 9.
        display.ticks(7);
        display.statistics.frame_waits(blocker);
        display.presents_frame(9.0 * REFRESH + 2.0, 2.0);
        assert_eq!(
            display.missed(),
            missed_as(WhyRefreshWasMissed::PresentWasBlocked(blocker), 3)
        );
        assert_eq!(display.intervals_in_refreshes(), [1.0, 1.0, 1.0, 2.0, 1.0, 3.0]);
    }

    #[test]
    fn a_frame_that_waits_for_one_thing_after_another_misses_refreshes_for_each() {
        let mut display = Display::default();
        for refresh in 0..4 {
            display.animates_with_tick(refresh);
        }
        display.ticks(4);
        display.statistics.frame_waits(PresentBlocker::StoreIsRenderedInto);
        display.ticks(5);
        display.statistics.frame_waits(PresentBlocker::NoStoreIsFree);
        display.ticks(6);
        display.statistics.frame_waits(PresentBlocker::NoStoreIsFree);
        display.presents_frame_with_tick(7, 2.0);
        let mut missed = missed_as(
            WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::StoreIsRenderedInto),
            1,
        );
        missed.add(WhyRefreshWasMissed::PresentWasBlocked(PresentBlocker::NoStoreIsFree), 2);
        assert_eq!(display.missed(), missed);
        assert_eq!(
            display.statistics.lines(120.0).last().map(String::as_str),
            Some("missed since reset: 2 as no store is free, 1 as a store is being rendered into")
        );
    }

    #[test]
    fn a_long_standstill_while_frames_were_due_counts_in_full() {
        let mut display = Display::default();
        for refresh in 0..4 {
            display.animates_with_tick(refresh);
        }
        display.animates_with_tick(40);
        assert_eq!(display.missed(), missed_as(WhyRefreshWasMissed::CompositorWasBusy, 36));
        assert_eq!(display.intervals_in_refreshes(), [1.0, 1.0, 1.0, 37.0]);
    }

    #[test]
    fn a_display_that_slows_down_misses_no_refreshes_for_long() {
        let mut display = Display::default();
        for refresh in 0..10 {
            display.animates_with_tick(refresh);
        }
        // Android has the display refresh 60 times a second from here on, and then 120 times again.
        for refresh in (11..60).step_by(2) {
            display.animates_with_tick(refresh);
        }
        assert_eq!(display.missed().total(), 1);
        assert!(display.statistics.lines(120.0)[0].starts_with("60 Hz"));
        for refresh in 60..70 {
            display.animates_with_tick(refresh);
        }
        assert_eq!(display.missed().total(), 1);
        assert!(display.statistics.lines(120.0)[0].starts_with("120 Hz"));
    }

    #[test]
    fn a_frame_that_only_the_overlay_needs_is_left_out() {
        let mut display = Display::default();
        for refresh in 0..3 {
            display.animates_with_tick(refresh);
        }
        let lines = display.statistics.lines(120.0);
        // A highlight fades after the page came to rest.
        for refresh in 3..60 {
            let time = refresh as f64 * REFRESH + 0.2;
            display.ticks(refresh);
            display.statistics.only_overlay_needs_frame(at(time));
            display.presents_frame(time, 2.0);
        }
        assert_eq!(display.frames_and_janky_frames(), (3, 0));
        assert_eq!(display.statistics.lines(120.0), lines);
        // The page moves on, long after that.
        display.animates_with_tick(100);
        display.animates_with_tick(101);
        assert_eq!(display.missed(), MissedRefreshes::default());
        assert_eq!(display.intervals_in_refreshes(), [1.0, 1.0, 1.0]);
        // A frame that the overlay asks for shows what the page asks to have shown before it is presented.
        display.ticks(102);
        display.statistics.only_overlay_needs_frame(at(102.0 * REFRESH + 0.2));
        display.statistics.page_presents(at(102.0 * REFRESH + 0.4));
        display.presents_frame(102.0 * REFRESH + 0.6, 2.0);
        assert_eq!(display.frames_and_janky_frames(), (6, 0));
    }

    #[test]
    fn a_rest_before_the_display_told_its_pace_is_no_interval() {
        let mut display = Display::default();
        // A page at rest is painted, once before the display ticks and once with a tick, and moves half a second later.
        display.presents_frame(-REFRESH + 6.0, 2.0);
        display.presents_frame_with_tick(0, 2.0);
        for refresh in 60..64 {
            display.follows_finger_with_tick(refresh);
        }
        assert_eq!(display.missed(), MissedRefreshes::default());
        assert_eq!(display.intervals_in_refreshes(), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn the_first_frame_after_a_reset_tells_nothing_of_the_time_before_it() {
        let mut display = Display::default();
        for refresh in 0..4 {
            display.animates_with_tick(refresh);
        }
        // The compositor is busy with a frame, and the counts are zeroed as soon as it is done.
        display.presents_frame_with_tick(4, 60.0);
        display.statistics.frame_is_wanted_after_tick();
        display.statistics.page_is_told_to_draw(at(4.0 * REFRESH));
        display.statistics.reset();
        display.statistics.page_presents(at(4.0 * REFRESH + 61.0));
        for refresh in 12..15 {
            display.animates_with_tick(refresh);
        }
        assert_eq!(display.missed(), MissedRefreshes::default());
        assert_eq!(display.frames_and_janky_frames(), (3, 0));
        assert_eq!(display.intervals_in_refreshes(), [1.0, 1.0]);
        assert_eq!(cells_of_row(&display.statistics.lines(120.0), "page ms"), ["-"; 3]);
    }

    #[test]
    fn a_hidden_page_is_due_no_frames() {
        let mut display = Display::default();
        for refresh in 0..3 {
            display.animates_with_tick(refresh);
        }
        display.statistics.frame_is_no_longer_wanted();
        display.animates_with_tick(9);
        assert_eq!(display.missed(), MissedRefreshes::default());
    }

    #[test]
    fn percentiles_are_the_shortest_times_that_so_many_took_no_longer_than() {
        let mut durations = Durations::default();
        assert_eq!(durations.percentile(50), None);
        assert_eq!(durations.percentiles_text(), "-");
        for tenths in 1..=100 {
            durations.add(lasting(f64::from(tenths) / 10.0));
        }
        assert_eq!(durations.percentile(50), Some(5.0));
        assert_eq!(durations.percentile(95), Some(9.5));
        assert_eq!(durations.percentile(99), Some(9.9));
        // What takes very long is told as long as the longest took.
        for _ in 0..100 {
            durations.add(lasting(250.0));
        }
        assert_eq!(durations.percentiles_text(), "10.0/250.0/250.0");
    }

    fn cells_of_row(lines: &[String], name: &str) -> [String; 3] {
        let line = lines
            .iter()
            .find(|line| line[..WIDTH_OF_ROW_NAMES].trim() == name)
            .unwrap_or_else(|| panic!("no row {name}"));
        let cell = |span: usize| {
            let start = WIDTH_OF_ROW_NAMES + span * WIDTH_OF_SPANS;
            line[start..start + WIDTH_OF_SPANS].trim().to_owned()
        };
        [cell(0), cell(1), cell(2)]
    }

    #[test]
    fn each_span_tells_of_its_own_frames_and_a_reset_starts_over() {
        let mut display = Display::default();
        assert!(display.statistics.lines(120.0).is_empty());
        // Ten seconds of frames, of which the first five raster a tile each and the last second takes longer.
        for refresh in 0..1200 {
            let time = f64::from(refresh) * REFRESH;
            display.statistics.note_tick(at(time));
            display.statistics.page_is_told_to_draw(at(time - 5.0));
            display.statistics.page_presents(at(time - 1.0));
            display.statistics.frame_is_presented(
                at(time),
                at(time),
                refresh as u64,
                CostOfFrame {
                    compositor_time: lasting(if refresh < 1080 { 2.0 } else { 6.0 }),
                    work_counts: FrameWorkCounts {
                        shown_tiles_holding_surfaces: 10,
                        tiles_rastered: u64::from(refresh < 600),
                        pixels_rastered: if refresh < 600 { 500_000 } else { 0 },
                        effects: EffectsComposited {
                            count: 2,
                            backdrop_count: 1,
                            pixels_of_backdrops: 1_250_000,
                        },
                        since_frame_before: TileTotals {
                            surfaces_made: 0,
                            tiles_evicted: u64::from(refresh == 5),
                            tiles_rastered_ahead: u64::from(refresh >= 1080),
                        },
                        ..FrameWorkCounts::default()
                    },
                    ..CostOfFrame::default()
                },
            );
            display.statistics.gpu_is_done_with_frame(refresh as u64, lasting(3.0));
        }
        let lines = display.statistics.lines(120.0);
        assert_eq!(lines[0], "120 Hz                 1 s           5 s   since reset");
        assert_eq!(cells_of_row(&lines, "fps"), ["120.0", "120.0", "120.0"]);
        assert_eq!(cells_of_row(&lines, "missed"), ["0", "0", "0"]);
        assert_eq!(cells_of_row(&lines, "interval ms"), ["8.3/8.3/8.3"; 3]);
        assert_eq!(
            cells_of_row(&lines, "frame ms"),
            ["6.0/6.0/6.0", "2.0/6.0/6.0", "2.0/6.0/6.0"]
        );
        assert_eq!(cells_of_row(&lines, "gpu ms"), ["3.0/3.0/3.0"; 3]);
        assert_eq!(cells_of_row(&lines, "page ms"), ["4.0/4.0/4.0"; 3]);
        assert_eq!(cells_of_row(&lines, "tiles shown"), ["10.00"; 3]);
        assert_eq!(cells_of_row(&lines, "reused"), ["100.0%", "100.0%", "95.0%"]);
        assert_eq!(cells_of_row(&lines, "rastered"), ["0.00", "0.00", "0.50"]);
        assert_eq!(cells_of_row(&lines, "ahead"), ["1.00", "0.20", "0.10"]);
        assert_eq!(cells_of_row(&lines, "Mpx rastered"), ["0.00", "0.00", "0.25"]);
        assert_eq!(cells_of_row(&lines, "made/evicted"), ["0/0", "0/0", "0/1"]);
        assert_eq!(cells_of_row(&lines, "effects"), ["2.00"; 3]);
        assert_eq!(cells_of_row(&lines, "backdrops"), ["1.00"; 3]);
        assert_eq!(cells_of_row(&lines, "Mpx below"), ["1.25"; 3]);
        assert_eq!(lines.len(), 1 + ROWS.len());
        assert!(display.statistics.recent_frames.len() <= 600);

        display.statistics.reset();
        assert!(display.statistics.lines(120.0).is_empty());
        // A frame from before the reset does not count once the GPU is done with it.
        display.statistics.gpu_is_done_with_frame(1199, lasting(9.0));
        display.presents_frame_with_tick(1200, 2.0);
        assert_eq!(cells_of_row(&display.statistics.lines(120.0), "gpu ms"), ["-"; 3]);
        display.presents_frame_with_tick(1201, 2.0);
        assert_eq!(cells_of_row(&display.statistics.lines(120.0), "fps"), ["120.0"; 3]);
        assert_eq!(display.frames_and_janky_frames(), (2, 0));
    }

    #[test]
    fn no_more_frames_are_kept_than_a_fast_display_shows_in_the_longest_span() {
        let mut statistics = FrameStatistics::default();
        for frame in 0..5000 {
            let time = at(f64::from(frame));
            statistics.note_tick(time);
            statistics.frame_is_presented(time, time, frame as u64, CostOfFrame::default());
        }
        assert_eq!(statistics.recent_frames.len(), MAXIMUM_RECENT_FRAME_COUNT);
        assert_eq!(statistics.since_reset.frame_count, 5000);
    }
}
