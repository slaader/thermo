**Likely cause:** your frame publication is blocked by its own work on the main queue, not by the cache.

All ktrace callbacks run on `dispatch_get_main_queue`. That same queue also does `fwrite` + `fflush` to the GUI pipe (`binary_frame`, main.c:118), which blocks. If the GUI reader stalls for any reason (main-thread hitch, App Nap, a WidgetCache burst), the pipe fills and the main queue blocks. Event delivery and every later boundary then slip until the write unblocks. That fits one ~1 s episode that recovers in about 2 s. `previous_write_ns` already measures this, but only for the previous frame. Log the max per minute.

**Review of the proposed queue/drain change**
- A serial `USER_INITIATED` queue is fine if *everything* that touches the state moves onto it: the signal sources, the stdin control source, `dispatch_after`, and `ktrace_end`. The completion handler and dropped-events handler may run on ktrace-chosen queues, so only bump atomics there and hop to the serial queue.
- The bigger fix is to take writes off the processing queue. Use a writer queue with a 2–3 slot ring. If the ring is full, mark the frame late or skipped with a flag; don't block. This keeps 4 Hz attribution exact and makes lateness visible instead of hidden.
- A 50 ms drain cuts the floor (~250 ms) on publication age, but costs about 5× more trace sysctl wakeups. Gate it on measured self-CPU.
- `_time_sensitive_postprocess`: skip it unless stackshot or threadmap work is shown on the late path. To validate, compare per-frame (pid, task, name) maps against `proc_pidinfo` ground truth across alternating A/B runs. Two sessions can't run at once.

**Proving causality without overclaiming**
1. Split each frame's age into stages: kernel timestamp → callback, callback → frame built, write duration, GUI receipt.
2. Inject faults:
   - Pause the GUI reader for 1 s; the write hypothesis predicts the exact signature.
   - Run a fork/thread storm; this tests the metadata path.
3. Use long alternating A/B runs (hours, not 7 min) and report episodes >1 s per hour with Poisson intervals. Only claim "fixed" if the pause injection no longer delays frames.

**Alias registry review**
- Deleting `host-choices.json` regenerates labels, so "Mac (2)" can be reused for a different UUID. Persist a tombstone or high-water mark separately, or refuse to regenerate.
- `catch{}` silently freezes the registry on corrupt or oversized files. Surface the error, and never overwrite an unreadable file.
- `init` calls `persistHosts()` off `queue`, which races `setPeers`. Dispatch it onto `queue`.
- Renamed Macs keep their stale label. This is intentional; document it.
- After the 256 cap, new hosts appear by raw UUID. That's acceptable, but test that path.
- Nil defaults → local and raw UUID resolution both look correct.

**Icon**
- Add an `AppIcon` set in the asset catalog with all macOS sizes.
- Set `CFBundleIconName` / `ASSETCATALOG_COMPILER_APPICON_NAME`.
- The widget gallery uses the containing app's icon.
- Clear the icon cache: `killall Dock` and re-register the app.