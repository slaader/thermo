// The focused process ended (Mac 0.15.2 behaviour): when the selected process is confirmed gone by
// its (pid, birth) identity — the host echoes the selection and no longer lists it — for a short
// grace, the view returns to the whole machine and the banner shows a note for 10 s. Not when the
// process is merely unreadable (protected, another user's) or the host is too old to say: those
// keep the focus. Pure logic (no DOM), unit-tested with `node --test ui/test`.

/** How long the selection must be confirmed gone, and in how many snapshots, before it is dropped. */
export const GONE_GRACE_MS = 2000;
export const GONE_MIN_SNAPSHOTS = 2;
/** How long the "ended" note stays in the banner. */
export const NOTE_MS = 10_000;

export class FocusWatch {
  private key?: string;
  private since?: number;
  private sinceWall?: number;
  private count = 0;

  readonly graceMs: number;
  readonly minSnapshots: number;
  // Plain fields (no parameter properties): Node runs this file with type stripping only.
  constructor(graceMs = GONE_GRACE_MS, minSnapshots = GONE_MIN_SNAPSHOTS) {
    this.graceMs = graceMs;
    this.minSnapshots = minSnapshots;
  }

  reset(): void { this.key = undefined; this.since = undefined; this.sinceWall = undefined; this.count = 0; }

  /**
   * One snapshot of the shown host. `key` = the selected owner (undefined = whole machine),
   * `confirmedGone` = this snapshot proves it ended. Returns the wall-clock ms when it was first
   * seen gone once the grace has passed (drop the selection now), otherwise undefined.
   */
  observe(key: string | undefined, confirmedGone: boolean, now: number, wallNow: number): number | undefined {
    if (key !== this.key) { this.reset(); this.key = key; }
    if (key === undefined || !confirmedGone) { this.since = undefined; this.sinceWall = undefined; this.count = 0; return undefined; }
    if (this.since === undefined) { this.since = now; this.sinceWall = wallNow; }
    this.count += 1;
    if (this.count >= this.minSnapshots && now - this.since >= this.graceMs) {
      const at = this.sinceWall!;
      this.reset();
      return at;
    }
    return undefined;
  }
}

const two = (n: number): string => String(n).padStart(2, "0");

/** "Proces <name> (PID n) skončil v HH:MM — zobrazuji celý počítač." and the English line. */
export function goneNote(name: string, pid: number, endedAtMs: number, hostIsMac: boolean, en: boolean): string {
  const d = new Date(endedAtMs);
  const hhmm = `${two(d.getHours())}:${two(d.getMinutes())}`;
  return en
    ? `Process ${name} (PID ${pid}) ended at ${hhmm} — showing the whole ${hostIsMac ? "Mac" : "PC"}.`
    : `Proces ${name} (PID ${pid}) skončil v ${hhmm} — zobrazuji celý ${hostIsMac ? "Mac" : "počítač"}.`;
}

/** The host is a Mac (its OS string is macOS' "Version 27.2 (Build …)"; Windows/Linux name themselves). */
export function hostIsMac(os: string): boolean {
  return !/windows|linux/i.test(os);
}

/** A remembered 10 s note (performance.now() deadline). */
export interface Note { text: string; until: number }

export function activeNote(note: Note | undefined, now: number): string | undefined {
  return note && now < note.until ? note.text : undefined;
}
