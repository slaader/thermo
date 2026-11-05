# Thermo build12 delta review (pasted delta and reported evidence only)

I did not build, run or test anything. All runtime figures below are your reported evidence.

## Verdict: **READY. No P0/P1.**

### Delta check
1. **`let font = face as CTFont`** is correct. NSFont and CTFont are toll-free bridged, so the system font keeps its weight and optical sizing without a name lookup. Glyph metrics could shift slightly compared with the name-based font, so check text fit and truncation in the pending final visual check. That is a check, not a defect.
2. **`acceptsFirstMouse(for:) -> true`** is correct, and it pairs properly with `mouseDownCanMoveWindow = false` plus explicit `performDrag(with:)`. One intended side effect: a first click on an inactive main dashboard now also selects a core, history item or process instead of only activating the window. That is standard for a monitor UI, not a defect.

### Evidence consistency
- **Menu-only arithmetic checks out.** 7.63 + 4.51 = 12.14% of one core, which is 0.34% of 36 cores and about 24% below v1's 16.05%.
- **Build11 arithmetic checks out.** 15.84% of one core is 0.44% of 36 cores.
- **Review5 item 2 is closed.** Cadence p95 252 ms, max 253 ms, missed 0, hardware missed 0. Not adding `beginActivity` is the right call.
- **Lifecycle results cover the gates I listed.** 50 toggles, simulated sleep/wake, rollover, at most one helper, no orphans.
- **Your untested list is honest and correctly scoped.** Real OS sleep, physical 1x/2x display moves, OS appearance changes and physical widget drag remain untested.

### Before the user report
These are the gates you already listed:
- Final 10 s 4 Hz ledger probe.
- Native window visual check, including text fit after the CTFont change.
- Zip hash and signature verification.

If those pass with no further code changes, ship build12 as the local prototype.