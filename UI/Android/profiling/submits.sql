-- Do not combine driver slices with the app sections that contain them.
WITH work AS (
  SELECT p.pid, t.tid, s.name, s.dur,
         (SELECT a.name FROM ancestor_slice(s.id) a
          WHERE a.name GLOB 'Ladybird.*' ORDER BY a.depth DESC LIMIT 1) AS caller
  FROM slice s JOIN thread_track tr ON tr.id = s.track_id
  JOIN thread t ON t.utid = tr.utid JOIN process p ON p.upid = t.upid
  WHERE s.dur >= 0 AND p.name GLOB '*ladybird-gpu*'
    AND (s.name GLOB '*QueueSubmit*' OR s.name GLOB 'Ladybird.*')
)
SELECT pid, tid, name, caller, count(*) AS occurrences,
       round(avg(dur) / 1e6, 3) AS mean_ms, round(percentile(dur, 50) / 1e6, 3) AS median_ms,
       round(percentile(dur, 95) / 1e6, 3) AS p95_ms, round(percentile(dur, 99) / 1e6, 3) AS p99_ms,
       round(max(dur) / 1e6, 3) AS max_ms
FROM work GROUP BY pid, tid, name, caller ORDER BY max_ms DESC;
