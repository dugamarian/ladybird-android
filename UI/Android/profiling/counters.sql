-- Per-process samples. A gauge sampled at dequeue is not a time-weighted average.
-- Counts are cumulative within a process. Use deltas inside the selected window.
-- A short tick may reject a full-rate request if the preceding tick delivered one.
-- Pick only the column matching the refresh metadata in effect for the capture.
SELECT p.pid, p.name AS process, t.name, count(*) AS samples,
       min(c.value) AS minimum, percentile(c.value, 50) AS median,
       percentile(c.value, 95) AS p95, max(c.value) AS maximum,
       CASE WHEN t.name = 'Ladybird.TickIntervalNs' THEN sum(c.value < 5e8 / 60) END AS short_60hz,
       CASE WHEN t.name = 'Ladybird.TickIntervalNs' THEN sum(c.value < 5e8 / 90) END AS short_90hz,
       CASE WHEN t.name = 'Ladybird.TickIntervalNs' THEN sum(c.value < 5e8 / 120) END AS short_120hz
FROM counter c JOIN process_counter_track t ON c.track_id = t.id
JOIN process p USING (upid)
WHERE t.name GLOB 'Ladybird.*' OR (p.name GLOB '*ladybird*' AND t.name GLOB 'mem.rss*')
GROUP BY t.id ORDER BY p.pid, t.name;
