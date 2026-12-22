-- One uninterrupted scroll on one direct page layer per capture.
-- Restrict both sources to the same active window here if the trace includes setup or idle time.
CREATE PERFETTO TABLE lb_frames AS
SELECT * FROM actual_frame_timeline_slice WHERE dur >= 0;

-- Use the end of the associated display frame for presentation. Multiple buffers
-- latched at one display refresh count once. Unmatched app frames remain in the jank totals.
CREATE PERFETTO TABLE lb_display AS
SELECT display_frame_token, max(ts + dur) AS presented_ns
FROM lb_frames
WHERE surface_frame_token IS NULL AND display_frame_token > 0 AND present_type != 'Dropped Frame'
GROUP BY display_frame_token;

CREATE PERFETTO TABLE lb_page AS
SELECT upid, layer_name, display_frame_token, ts, present_type, jank_type,
       (present_type = 'Dropped Frame' OR jank_type LIKE '%Dropped Frame%') AS dropped,
       jank_type LIKE '%App Deadline Missed%' AS missed
FROM lb_frames
WHERE layer_name GLOB '*Ladybird page*';

CREATE PERFETTO TABLE lb_presentations AS
WITH latched AS (
  SELECT DISTINCT upid, layer_name, presented_ns
  FROM lb_page JOIN lb_display USING (display_frame_token)
  WHERE NOT dropped
)
SELECT *, presented_ns - lag(presented_ns) OVER w AS interval_ns,
       count(*) OVER w AS presented_frames
FROM latched
WINDOW w AS (PARTITION BY upid, layer_name ORDER BY presented_ns);

-- These two timelines are counters derived from FrameTimeline, independent of app callbacks.
CREATE PERFETTO VIEW lb_deadlines AS
SELECT upid, layer_name, ts, sum(missed) OVER (PARTITION BY upid, layer_name ORDER BY ts) AS missed_deadlines
FROM lb_page;

WITH classifications AS (
  SELECT upid, layer_name, count(*) AS classified, sum(jank_type = 'None') AS no_jank,
         sum(missed) AS app_deadline_missed, sum(dropped) AS dropped_frames,
         sum(jank_type LIKE '%Buffer Stuffing%') AS buffer_stuffing,
         sum(NOT dropped AND presented_ns IS NULL) AS unmatched
  FROM lb_page LEFT JOIN lb_display USING (display_frame_token) GROUP BY upid, layer_name
), pacing AS (
  SELECT upid, layer_name, max(presented_frames) AS presented,
         round(count(interval_ns) * 1e9 / nullif(max(presented_ns) - min(presented_ns), 0), 2) AS fps,
         round(percentile(interval_ns, 50) / 1e6, 3) AS median_ms,
         round(percentile(interval_ns, 95) / 1e6, 3) AS p95_ms,
         round(percentile(interval_ns, 99) / 1e6, 3) AS p99_ms,
         -- More than 1.5 refresh periods. Use only the column for the active display rate.
         sum(interval_ns * 60 > 1500000000) AS late_60hz,
         sum(interval_ns * 90 > 1500000000) AS late_90hz,
         sum(interval_ns * 120 > 1500000000) AS late_120hz
  FROM lb_presentations GROUP BY upid, layer_name
)
SELECT * FROM classifications LEFT JOIN pacing USING (upid, layer_name);
