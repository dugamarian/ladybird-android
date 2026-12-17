/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Display ticks paced to a maximum frame rate, and the slower pace of the frames that only move what animates by itself.

use libcompositing_rust::time::{Duration, MonotonicTime};

// INTEROP: Like Safari, which draws pages at 60 frames a second on displays that refresh faster, and like Android, whose own
//          views ask no more than that for a small animation. What the user scrolls still moves at every refresh.
const AMBIENT_FRAMES_PER_SECOND: f64 = 60.0;

/// How long after the user's last input frames still keep up with each refresh, for what the page shows in answer.
pub const USER_INPUT_KEEPS_FRAMES_AT_DISPLAY_RATE_FOR: Duration = Duration::from_milliseconds(1000);

/// Every how many refreshes of a display that refreshes `display_refresh_rate` times a second there may be a frame that
/// only moves what animates by itself, such as a CSS animation that runs forever or a script that draws each frame, while
/// the user does nothing on the page: as many as leave such frames at 60 a second or more. A display that refreshes 120
/// times a second then shows each of them for two refreshes, and Android can slow the display down to 60.
pub fn refreshes_per_ambient_frame(display_refresh_rate: f64) -> u32 {
    // NB: Displays tell rates a little off the whole number, such as 119.88 or 120.00001.
    ((display_refresh_rate / AMBIENT_FRAMES_PER_SECOND) + 0.05)
        .floor()
        .max(1.0) as u32
}

/// The most frames a second that only move what animates by itself, on a display that refreshes `display_refresh_rate`
/// times a second.
pub fn ambient_frames_per_second(display_refresh_rate: f64) -> f64 {
    display_refresh_rate / refreshes_per_ambient_frame(display_refresh_rate) as f64
}

/// The most frames a second that a tick request may ask for, for what animates by itself, on a display that refreshes
/// `refresh_rate` times a second now and `display_refresh_rate` times at its fastest, or none where the display already
/// refreshes about as slowly as such frames come, such as one that Android slowed down to 90 Hz of 120.
pub fn ambient_maximum_frames_per_second(display_refresh_rate: f64, refresh_rate: f64) -> Option<f64> {
    if refreshes_per_ambient_frame(refresh_rate) < 2 {
        return None;
    }
    // NB: The request counts whole refreshes of the display at its fastest.
    Some(ambient_frames_per_second(display_refresh_rate))
}

/// Whether a frame that only moves what animates by itself may come at the refresh at `frame_time`, after the frame at
/// `last_frame_time`, on a display that refreshes `refresh_rate` times a second now.
pub fn ambient_frame_is_due(
    last_frame_time: Option<MonotonicTime>,
    frame_time: MonotonicTime,
    refresh_rate: f64,
) -> bool {
    let Some(last_frame_time) = last_frame_time else {
        return true;
    };
    let refresh_interval = 1000.0 / refresh_rate;
    let interval = refreshes_per_ambient_frame(refresh_rate) as f64 * refresh_interval;
    let elapsed = milliseconds_between(last_frame_time, frame_time);
    // NB: Refreshes come a little early or late.
    elapsed + refresh_interval / 2.0 >= interval
}

/// Whether a frame that is ready between two ticks of a display waits for the next tick, rather than be presented right
/// away, where `latest_tick_time` is the display's latest tick and `tick_of_latest_submitted_frame` the latest tick when
/// the frame before it was submitted. While the display ticks, as while a page scrolls on from a flick, each frame goes
/// with a tick: Android names the refresh that a frame is for after the tick that it started with (see
/// VSyncSchedulerAndroid.cpp), and shows only the last of two frames named after the same refresh. A frame between two
/// ticks therefore stands in for the frame of the tick before it only where that tick had none, as when the tick waited
/// for the layers of a new display list to be planned. Otherwise, it waits for the next tick, which comes within a
/// refresh. A frame presented right away was dropped, and the work that it took often made the frame of the next tick
/// late, as on pages whose scripts change them as they scroll.
pub fn frame_between_ticks_waits_for_next_tick(
    latest_tick_time: Option<MonotonicTime>,
    tick_of_latest_submitted_frame: Option<MonotonicTime>,
    refresh_rate: f64,
    now: MonotonicTime,
) -> bool {
    let Some(latest_tick_time) = latest_tick_time else {
        return false;
    };
    if tick_of_latest_submitted_frame != Some(latest_tick_time) || refresh_rate.is_nan() || refresh_rate <= 0.0 {
        return false;
    }
    // NB: Once the display has stopped ticking for a while, nothing is gained by waiting for its next tick.
    let refresh_interval = 1000.0 / refresh_rate;
    milliseconds_between(latest_tick_time, now) < 2.0 * refresh_interval
}

fn milliseconds_between(earlier: MonotonicTime, later: MonotonicTime) -> f64 {
    (later - earlier).nanoseconds() as f64 / 1_000_000.0
}

/// The ticks of a display, which tell how fast it refreshes now. Android has a display that can refresh 120 times a
/// second refresh 90 or 60 times a second instead, as what it shows needs.
#[derive(Clone, Copy, Debug, Default)]
pub struct ObservedRefreshes {
    latest_tick_time: Option<MonotonicTime>,
    // The milliseconds between the last two ticks. Ticks that skip refreshes, as after a pause, make the display seem slower
    // than it is for a moment, which only lets frames come sooner.
    refresh_interval: Option<f64>,
}

impl ObservedRefreshes {
    pub fn note_tick(&mut self, frame_time: MonotonicTime) {
        if let Some(latest_tick_time) = self.latest_tick_time {
            let interval = milliseconds_between(latest_tick_time, frame_time);
            if interval > 0.0 {
                self.refresh_interval = Some(interval);
            }
        }
        self.latest_tick_time = Some(frame_time);
    }

    pub fn latest_tick_time(&self) -> Option<MonotonicTime> {
        self.latest_tick_time
    }

    /// How many times a second the display refreshes now, of the `display_refresh_rate` times at its fastest.
    pub fn refresh_rate(&self, display_refresh_rate: f64) -> f64 {
        let Some(refresh_interval) = self.refresh_interval else {
            return display_refresh_rate;
        };
        // NB: Refreshes that come a little late, by a millisecond or so, still come at the display's fastest rate. Those of
        //     a display at 100 Hz or slower of 120 do not.
        if refresh_interval * display_refresh_rate < 1000.0 * 1.2 {
            return display_refresh_rate;
        }
        1000.0 / refresh_interval
    }
}

/// When the user last gave a context input, for which frames keep up with each refresh for a while.
#[derive(Clone, Copy, Debug, Default)]
pub struct UserInputRecency {
    last_input_time: Option<MonotonicTime>,
}

impl UserInputRecency {
    pub fn note_input(&mut self, now: MonotonicTime) {
        self.last_input_time = Some(now);
    }

    pub fn keeps_frames_at_display_rate(&self, now: MonotonicTime) -> bool {
        self.last_input_time
            .is_some_and(|input_time| now - input_time < USER_INPUT_KEEPS_FRAMES_AT_DISPLAY_RATE_FOR)
    }
}

/// A display tick that was asked for and not delivered yet, paced to the rate it was last asked for at.
pub struct PacedTickRequest {
    requested: bool,
    maximum_frames_per_second: f64,
    last_frame_time: Option<MonotonicTime>,
}

impl Default for PacedTickRequest {
    fn default() -> Self {
        Self {
            requested: false,
            maximum_frames_per_second: 60.0,
            last_frame_time: None,
        }
    }
}

impl PacedTickRequest {
    /// Returns whether the tick had not been asked for already.
    pub fn request(&mut self, maximum_frames_per_second: f64) -> bool {
        assert!(maximum_frames_per_second.is_finite() && maximum_frames_per_second > 0.0);
        self.maximum_frames_per_second = maximum_frames_per_second;
        !std::mem::replace(&mut self.requested, true)
    }

    pub fn is_requested(&self) -> bool {
        self.requested
    }

    /// The whole number of display ticks between two frames, in milliseconds.
    pub fn frame_interval(&self, display_refresh_rate: f64) -> f64 {
        // NB: A rate that divides the display's, as the pace of ambient frames does, comes out a hair off the whole number
        //     of ticks, to either side.
        let ticks_per_frame = (display_refresh_rate / self.maximum_frames_per_second - 1e-6)
            .ceil()
            .max(1.0);
        ticks_per_frame * 1000.0 / display_refresh_rate
    }

    pub fn is_due(&self, frame_time: MonotonicTime, display_refresh_rate: f64) -> bool {
        let Some(last_frame_time) = self.last_frame_time else {
            return true;
        };
        let interval = self.frame_interval(display_refresh_rate);
        let display_interval = 1000.0 / display_refresh_rate;
        let elapsed = (frame_time.nanoseconds() - last_frame_time.nanoseconds()) as f64 / 1_000_000.0;
        elapsed + display_interval / 2.0 >= interval
    }

    pub fn deliver_if_due(&mut self, frame_time: MonotonicTime, display_refresh_rate: f64) -> Option<f64> {
        if !self.is_due(frame_time, display_refresh_rate) {
            return None;
        }
        let frame_interval = self.frame_interval(display_refresh_rate);
        self.did_deliver(frame_time);
        Some(frame_interval)
    }

    pub fn did_deliver(&mut self, frame_time: MonotonicTime) {
        assert!(self.requested);
        self.requested = false;
        self.last_frame_time = Some(frame_time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_milliseconds(milliseconds: f64) -> MonotonicTime {
        MonotonicTime::from_nanoseconds((milliseconds * 1_000_000.0).round() as i64)
    }

    // The refreshes, of those at `refresh_times`, that have a frame that only moves what animates by itself, on a display
    // that refreshes `display_refresh_rate` times a second at its fastest, where a frame comes anyway at the refreshes that
    // `frame_comes_anyway` names.
    fn refreshes_with_ambient_frames(
        display_refresh_rate: f64,
        refresh_times: impl IntoIterator<Item = f64>,
        frame_comes_anyway: impl Fn(usize) -> bool,
    ) -> Vec<usize> {
        let mut observed_refreshes = ObservedRefreshes::default();
        let mut latest_frame_time = None;
        let mut refreshes = Vec::new();
        for (refresh, time) in refresh_times.into_iter().enumerate() {
            let frame_time = at_milliseconds(time);
            observed_refreshes.note_tick(frame_time);
            let refresh_rate = observed_refreshes.refresh_rate(display_refresh_rate);
            if frame_comes_anyway(refresh) || ambient_frame_is_due(latest_frame_time, frame_time, refresh_rate) {
                latest_frame_time = Some(frame_time);
                refreshes.push(refresh);
            }
        }
        refreshes
    }

    fn evenly(refresh_rate: f64, count: usize) -> impl Iterator<Item = f64> {
        (0..count).map(move |refresh| refresh as f64 * 1000.0 / refresh_rate)
    }

    #[test]
    fn ambient_frames_come_at_every_refresh_of_a_60_hz_display_and_at_60_a_second_or_more_on_faster_ones() {
        for (display_refresh_rate, refreshes) in [
            (59.94, 1),
            (60.0, 1),
            (90.0, 1),
            (119.88, 2),
            (120.0, 2),
            (120.00001, 2),
            (144.0, 2),
            (165.0, 2),
            (180.0, 3),
            (240.0, 4),
        ] {
            assert_eq!(
                refreshes_per_ambient_frame(display_refresh_rate),
                refreshes,
                "{display_refresh_rate} Hz"
            );
            assert!(ambient_frames_per_second(display_refresh_rate) >= 59.9);
        }
        assert_eq!(ambient_frames_per_second(120.0), 60.0);
        assert_eq!(ambient_frames_per_second(144.0), 72.0);
        assert_eq!(ambient_frames_per_second(90.0), 90.0);
    }

    #[test]
    fn an_animation_alone_has_a_frame_at_every_other_refresh_of_a_120_hz_display() {
        assert_eq!(
            refreshes_with_ambient_frames(120.0, evenly(120.0, 9), |_| false),
            [0, 2, 4, 6, 8]
        );
    }

    #[test]
    fn an_animation_has_a_frame_at_each_refresh_of_a_display_that_slowed_down_to_60_or_90_hz() {
        for refresh_rate in [60.0, 90.0] {
            assert_eq!(
                refreshes_with_ambient_frames(120.0, evenly(refresh_rate, 5), |_| false),
                [0, 1, 2, 3, 4],
                "{refresh_rate} Hz"
            );
        }
    }

    #[test]
    fn an_animation_has_a_frame_at_every_other_refresh_of_a_display_that_slowed_down_to_120_or_144_hz() {
        assert_eq!(
            refreshes_with_ambient_frames(144.0, evenly(120.0, 9), |_| false),
            [0, 2, 4, 6, 8]
        );
        assert_eq!(
            refreshes_with_ambient_frames(165.0, evenly(144.0, 9), |_| false),
            [0, 2, 4, 6, 8]
        );
    }

    #[test]
    fn a_display_refreshes_as_fast_as_its_ticks_come_and_no_faster_than_it_can() {
        let mut refreshes = ObservedRefreshes::default();
        assert_eq!(refreshes.refresh_rate(120.0), 120.0);
        refreshes.note_tick(at_milliseconds(1000.0));
        assert_eq!(refreshes.refresh_rate(120.0), 120.0);
        refreshes.note_tick(at_milliseconds(1000.0 + 1000.0 / 90.0));
        assert!((refreshes.refresh_rate(120.0) - 90.0).abs() < 0.01);
        // A refresh that comes a little late, or early, is one of the fastest.
        refreshes.note_tick(at_milliseconds(1020.5));
        assert_eq!(refreshes.refresh_rate(120.0), 120.0);
        refreshes.note_tick(at_milliseconds(1027.0));
        assert_eq!(refreshes.refresh_rate(120.0), 120.0);
        // A tick after a pause has a frame at once.
        refreshes.note_tick(at_milliseconds(1500.0));
        assert!(ambient_frame_is_due(
            Some(at_milliseconds(1027.0)),
            at_milliseconds(1500.0),
            refreshes.refresh_rate(120.0)
        ));
    }

    #[test]
    fn refreshes_that_come_early_or_late_keep_the_pace_of_ambient_frames() {
        let jitter = [0.0, 1.0, -1.0, 0.5, -0.5, 1.0, -1.0, 0.0, 1.5];
        let refresh_times = evenly(120.0, jitter.len())
            .zip(jitter)
            .map(|(time, jitter)| time + jitter);
        assert_eq!(
            refreshes_with_ambient_frames(120.0, refresh_times, |_| false),
            [0, 2, 4, 6, 8]
        );
    }

    #[test]
    fn an_animation_moves_with_the_frames_that_come_anyway_rather_than_between_them() {
        // The frames of a page's script come at every other refresh, one after those of the animation would have.
        assert_eq!(
            refreshes_with_ambient_frames(120.0, evenly(120.0, 9), |refresh| refresh % 2 == 1),
            [0, 1, 3, 5, 7]
        );
        // A scroll has a frame at every refresh, which the animation moves with.
        assert_eq!(
            refreshes_with_ambient_frames(120.0, evenly(120.0, 5), |_| true),
            [0, 1, 2, 3, 4]
        );
    }

    fn ticks_delivered(display_refresh_rate: f64, maximum_frames_per_second: f64, count: usize) -> Vec<usize> {
        ticks_delivered_at(
            display_refresh_rate,
            display_refresh_rate,
            maximum_frames_per_second,
            count,
        )
    }

    // The ticks that a request at `maximum_frames_per_second` gets, of `count` that come `refresh_rate` times a second on a
    // display that refreshes `display_refresh_rate` times a second at its fastest.
    fn ticks_delivered_at(
        display_refresh_rate: f64,
        refresh_rate: f64,
        maximum_frames_per_second: f64,
        count: usize,
    ) -> Vec<usize> {
        let mut request = PacedTickRequest::default();
        let mut delivered = Vec::new();
        for (tick, time) in evenly(refresh_rate, count).enumerate() {
            request.request(maximum_frames_per_second);
            if request
                .deliver_if_due(at_milliseconds(time), display_refresh_rate)
                .is_some()
            {
                delivered.push(tick);
            }
        }
        delivered
    }

    #[test]
    fn ticks_at_the_pace_of_ambient_frames_come_at_every_so_many_refreshes_of_a_display_that_tells_a_rate_a_little_off()
    {
        for display_refresh_rate in [119.88, 120.0, 120.00001] {
            assert_eq!(
                ticks_delivered(display_refresh_rate, ambient_frames_per_second(display_refresh_rate), 9),
                [0, 2, 4, 6, 8],
                "{display_refresh_rate} Hz"
            );
        }
        assert_eq!(
            ticks_delivered(180.0, ambient_frames_per_second(180.0), 10),
            [0, 3, 6, 9]
        );
        assert_eq!(ticks_delivered(240.0, ambient_frames_per_second(240.0), 9), [0, 4, 8]);
    }

    #[test]
    fn ticks_for_what_animates_by_itself_come_at_60_a_second_or_more_on_a_display_that_refreshes_slower_than_it_can() {
        let every_other = vec![0, 2, 4, 6, 8];
        let every = (0..9).collect::<Vec<_>>();
        for (display_refresh_rate, refresh_rate, ticks) in [
            (120.0, 120.0, &every_other),
            (120.0, 90.0, &every),
            (120.0, 60.0, &every),
            (144.0, 144.0, &every_other),
            (144.0, 120.0, &every_other),
            (144.0, 90.0, &every),
            (165.0, 144.0, &every_other),
            (165.0, 120.0, &every_other),
        ] {
            let maximum_frames_per_second =
                ambient_maximum_frames_per_second(display_refresh_rate, refresh_rate).unwrap_or(display_refresh_rate);
            assert_eq!(
                &ticks_delivered_at(display_refresh_rate, refresh_rate, maximum_frames_per_second, 9),
                ticks,
                "{refresh_rate} Hz of {display_refresh_rate}"
            );
        }
    }

    #[test]
    fn ticks_at_the_rate_of_the_display_come_at_every_refresh() {
        for display_refresh_rate in [60.0, 60.000004, 120.00001] {
            assert_eq!(
                ticks_delivered(display_refresh_rate, display_refresh_rate, 4),
                [0, 1, 2, 3]
            );
        }
        // A rate a hair below the display's is the display's.
        assert_eq!(ticks_delivered(60.000004, 60.0, 4), [0, 1, 2, 3]);
        assert_eq!(ticks_delivered(120.0, 60.0, 5), [0, 2, 4]);
    }

    #[test]
    fn frames_keep_up_with_the_display_for_a_second_after_the_users_input() {
        let mut recency = UserInputRecency::default();
        assert!(!recency.keeps_frames_at_display_rate(at_milliseconds(0.0)));
        recency.note_input(at_milliseconds(100.0));
        assert!(recency.keeps_frames_at_display_rate(at_milliseconds(100.0)));
        assert!(recency.keeps_frames_at_display_rate(at_milliseconds(1099.0)));
        assert!(!recency.keeps_frames_at_display_rate(at_milliseconds(1100.0)));
        recency.note_input(at_milliseconds(1500.0));
        assert!(recency.keeps_frames_at_display_rate(at_milliseconds(2000.0)));
    }

    #[test]
    fn a_frame_between_ticks_waits_for_the_next_tick_where_the_tick_before_it_had_a_frame() {
        let tick = Some(at_milliseconds(100.0));
        assert!(frame_between_ticks_waits_for_next_tick(
            tick,
            tick,
            120.0,
            at_milliseconds(103.0)
        ));
        // A tick that comes late, as after a frame that took long, still comes.
        assert!(frame_between_ticks_waits_for_next_tick(
            tick,
            tick,
            120.0,
            at_milliseconds(116.0)
        ));
    }

    #[test]
    fn a_frame_between_ticks_stands_in_for_that_of_a_tick_that_had_none() {
        // The frame before it went with an earlier tick, so the latest tick has no frame yet.
        assert!(!frame_between_ticks_waits_for_next_tick(
            Some(at_milliseconds(108.3)),
            Some(at_milliseconds(100.0)),
            120.0,
            at_milliseconds(110.0)
        ));
        // No frame was submitted yet.
        assert!(!frame_between_ticks_waits_for_next_tick(
            Some(at_milliseconds(100.0)),
            None,
            120.0,
            at_milliseconds(101.0)
        ));
    }

    #[test]
    fn a_frame_between_ticks_is_presented_right_away_once_the_display_stopped_ticking() {
        let tick = Some(at_milliseconds(100.0));
        assert!(!frame_between_ticks_waits_for_next_tick(
            tick,
            tick,
            120.0,
            at_milliseconds(117.0)
        ));
        assert!(!frame_between_ticks_waits_for_next_tick(
            tick,
            tick,
            60.0,
            at_milliseconds(1000.0)
        ));
        assert!(!frame_between_ticks_waits_for_next_tick(
            None,
            None,
            120.0,
            at_milliseconds(100.0)
        ));
        assert!(!frame_between_ticks_waits_for_next_tick(
            tick,
            tick,
            0.0,
            at_milliseconds(101.0)
        ));
    }
}
