-- Partition each submit's wall time by thread state. A sleeping state alone cannot
-- identify a mutex, driver wait or GPU fence. Retain the timestamp for inspection.
WITH submits AS (
  SELECT s.id, s.ts, s.dur, s.name, t.tid, t.utid
  FROM slice s JOIN thread_track tr ON tr.id = s.track_id
  JOIN thread t ON t.utid = tr.utid JOIN process p ON p.upid = t.upid
  WHERE p.name GLOB '*ladybird-gpu*' AND t.tid = p.pid AND s.dur >= 2000000
    AND (s.name GLOB '*QueueSubmit*' OR s.name = 'Ladybird.GPUSubmit')
), states AS (
  SELECT s.*, st.state, st.blocked_function,
         min(st.ts + st.dur, s.ts + s.dur) - max(st.ts, s.ts) AS overlap_ns
  FROM submits s JOIN thread_state st ON st.utid = s.utid
  WHERE st.dur > 0 AND st.ts < s.ts + s.dur AND st.ts + st.dur > s.ts
)
SELECT ts, tid, name, round(dur / 1e6, 3) AS wall_ms, state, blocked_function,
       round(sum(overlap_ns) / 1e6, 3) AS state_ms
FROM states GROUP BY id, state, blocked_function ORDER BY dur DESC, ts, state;
