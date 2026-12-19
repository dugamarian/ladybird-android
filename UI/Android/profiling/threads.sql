-- Thread states are disjoint on a thread. Do not add a slice's wall time to these totals.
WITH threads AS (
  SELECT p.upid, p.pid, p.name AS process, t.tid, t.name AS thread,
         sum(CASE WHEN state = 'Running' THEN dur ELSE 0 END) AS cpu,
         sum(CASE WHEN state IN ('R', 'R+') THEN dur ELSE 0 END) AS runnable,
         sum(CASE WHEN state = 'S' THEN dur ELSE 0 END) AS sleeping,
         sum(CASE WHEN state GLOB 'D*' THEN dur ELSE 0 END) AS uninterruptible
  FROM thread_state JOIN thread t USING (utid) JOIN process p USING (upid)
  WHERE dur > 0 AND (p.name GLOB '*ladybird*' OR p.name GLOB '*surfaceflinger*')
  GROUP BY p.upid, t.utid
)
SELECT pid, process, round(sum(cpu) OVER (PARTITION BY upid) / 1e6, 2) AS process_cpu_ms,
       tid, thread, round(cpu / 1e6, 2) AS cpu_ms, round(runnable / 1e6, 2) AS runnable_ms,
       round(sleeping / 1e6, 2) AS sleeping_ms, round(uninterruptible / 1e6, 2) AS uninterruptible_ms
FROM threads ORDER BY process_cpu_ms DESC, cpu DESC;
