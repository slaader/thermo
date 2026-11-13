# Phase 1 — protocol and platform-neutral core (Rust)

Date: 2026-11-11 · Branch `feat/windows` · Worktree `~/git/thermo-windows` · Not committed (coordinator commits).
Scope: `ports/crates/thermo-wire`, `ports/crates/thermo-core`, `ports/crates/thermo-share`, plus
`Tools/gen-wire-fixtures.sh` + `Tools/wire-fixtures/main.swift`. `Sources/` is unchanged.

## Result

| Check | macOS (aarch64) | Windows 11 (x86_64-pc-windows-msvc, `D:\thermo-dev\core`) |
| --- | --- | --- |
| `cargo test -p thermo-wire -p thermo-core -p thermo-share` | **61 passed**, 0 failed | **61 passed**, 0 failed |
| `cargo clippy … --all-targets -- -D warnings` | clean | clean |
| `cargo fmt --check` (default rustfmt) | clean | — |
| Swift golden fixtures → Rust | 46 typed fixtures + 183 validation cases + 15 envelope cases + 142 Foundation probes, all match | same (fixtures are data) |
| Rust → Swift (`swift_interop` test runs the Swift verifier) | 60/60 Rust-written files accepted by Swift | Swift step skipped (no Swift on Windows); files still produced |
| Live: Rust client (Mac) → real Thermo on this Mac | **pass** | — |
| Live: Rust client **on the Windows PC** → this Mac over the LAN | — | **pass** |
| Live: Mac `thermo hosts login --test` → Rust server | **pass** | — |

Test count by binary: thermo-wire 13 unit + 5 fixture; thermo-core 21 unit + 15 Swift-fixture + 1 Rust→Swift;
thermo-share 2 unit + 4 loopback.

## What is ported

### thermo-wire (serde mirror, `src/`)
| Module | Swift source | Contents |
| --- | --- | --- |
| `models` | `ThermoCore/Models.swift` | `HostInfo`, `CoreGroupInfo`, `OwnerIdentity/Info/Slice`, `CoreReading`, `ProcessReading`, `HistoryReading`, `MemoryReading`, `SharedSnapshot` (+`validate(expectedHost)` rule for rule), `CoreHistoryBin/CoreHistory`, `Subscription` (all 11 request types), `ServerMessage`, `PeerInvite`, `WidgetSample`, `WidgetHost` |
| `readings` | `ThermoCore/Readings.swift` | `Reading`, `ReadingCursor`, `DiskSpace`, `MinuteRow`, `SamplesReply`, `MinutesReply`, `DisksReply` + validators |
| `monitoring` | `ThermoCore/Monitoring.swift` | `MemoryBreakdown`, `GPUProcessReading`, `GPUWindowReading`, `TrendPoint` |
| `widget` | `ThermoCore/WidgetExtras.swift`, `WidgetHostPicker.swift` | `PowerValues/Bin/Snapshot`, `WidgetProcess`, `ProcessWindow`, `WidgetSnapshot` (flattened like the custom Codable), `WidgetHostChoice` + validator |
| `remote_update` | `ThermoCore/RemoteUpdate.swift` | `UpdateReply`, `UpdateState` |
| `updates` | `ThermoCore/Updates.swift` | `SemVer` (§11 precedence), `UpdateManifest` (+decode/validate with Swift's exact error texts), `UpdateEnvelope`, `UpdatePolicy`, `UpdateDecision::evaluate`, `UpdateError`, platform design note (below) |
| `accounts` | `ThermoCore/Accounts.swift` | `AccountRecord` (+stamp), `AccountFile`, `AccountRules` (username/password/label, token tag, `replacedTokens`, 4 per label) |
| `share_config` | `ThermoApp/Sharing.swift` | `ShareConfig` (+ the `PrivateFiles.load` checks and save normalisation) |
| `frame` | `Models.swift` | `FrameCodec` (4-byte BE + JSON, 1 MiB, 64 KiB chunks, `max+65540` buffer), `SequenceGuard`, `ClockReference` |
| `sample_rate`, `util` | `SampleRate.swift`, Foundation | `SampleRate`; UUID, Cc+Cf control characters, Foundation-compatible base64, byte checks |

Encoding rules (all verified by fixtures): JSON keys = Swift property names; `Optional` omitted when nil;
**every non-optional key is required on decode** (Swift's synthesized `init(from:)` ignores defaults — 23
"missing key" cases confirm it); unknown keys ignored; `Int`→`i64`, `UInt64`→`u64`, `Double`→`f64` (any
JSON number accepted); `Date` (`WidgetSample.updatedAt`) = seconds since 2001-01-01.

### thermo-core
| Module | Contents |
| --- | --- |
| `accounts` | PBKDF2-HMAC-SHA256 (ring; 32-byte key, hex), `record`, `verify` (dummy derivation for unknown users, constant-time compare), `new_record` (16-byte salt, 600 000 iterations), tokens (32 random bytes base64, SHA-256 hex), `LoginThrottle` (1 s … 5 min), fingerprint display, UUID v4 |
| `private_files` | `PrivateDir`: `config.json`, `accounts.json` under an exclusive lock on `accounts.lock` (same flock as the Mac), atomic 0600 writes, 64 KiB bounded reads, default roots `%APPDATA%\Thermo\Sharing`, `$XDG_CONFIG_HOME/thermo/Sharing`, `History` sibling for minute files. `ensure_private_dir/file`, `is_private`: Unix 0700/0600 (Mac chmod rules); **Windows protected DACL, current user + SYSTEM only, user as owner**, checked → repaired → re-checked on every prepare, read and write, refused (`PermissionDenied`) when it cannot be made private (review round, finding 5). Round 2 (findings 12, 13): check, repair and read through one handle of the object itself (`read_private`; no links/reparse points, no take-over of foreign-owned objects); the legacy v3 key pair is kept like on the Mac but made private on every load. Round 3 (finding 17): new secrets are born private (`create_private`: Windows `CreateFileW(CREATE_NEW)` with a protected user + SYSTEM descriptor, share mode 0; Unix `O_EXCL` 0600), and writers hold a pin on the checked directory (`PrivateDir::pin`, no delete sharing on Windows) |
| `update` | envelope verification (Swift check order, ≤ 4 signatures, ≥ 1 trusted Ed25519 key, exact manifest bytes), `open`, `seal`, SHA-256 of data/files, archive size+hash check |
| `readings` | `Sample`, `Stat`, `SecondAggregator` (time-weighted, 4/2/1 Hz), `ReadingRing` (300 s, cursor + gap), `MinuteAggregator`, `collect_minute_lines` (tail read), `MinuteStore` (UTC day files, 8 days), `TrendRing`, `ReadingsEngine` (= `HistoryEngine` minus disk sampling: samples/minutes/disks replies) |
| `rolling` | **collector input types** `CoreFrame` (counter sample: busy % per logical CPU over `[start,end)`) and `TraceFrame` (250 ms attribution frame, per-core owner slices summing to exactly 250 ms), `OwnerKey`, `RollingStore` (1/5/10/30 s exact ledgers, render with segments, sparklines, process metrics), `ScalarRolling`, `CounterWindow`, `TraceDemand` (15 s linger), `ProcessCounterWindow` (30 s top from counters), `process_color` |
| `history` | `HistoryBin`, `HistoryBins` (counter, sensor sample-and-hold, trace compaction at 10 s, finalisation +1.25 s, 30 columns, `core_history`), `fill_attribution` (snapshot owners/cores/processes exactly as Telemetry: 8 apps per core + selected, rest "Ostatní aplikace"; 64 processes) |
| `remote_update` | 20 s throttle, `supported(build)`, CZ/EN summary lines |
| `clock` | system-wide continuous clock (Windows `GetTickCount64`, Linux `CLOCK_BOOTTIME`, macOS `CLOCK_MONOTONIC`) and Unix time |

The input types are documented in `thermo-core/src/rolling.rs` and `history.rs` for the collector agent.

### thermo-share
* `ShareServer` (= `ShareHub` + `ServerPeer`): TLS 1.3 only (rustls + **ring**, no aws-lc; rustls built
  without `tls12`), dual-stack `[::]:49286` via socket2, TCP keepalive 20/5/3, private/local address filter
  (Mac string rules), 12 sessions / 4 unauthenticated / 8 authenticated, 5 failures per address per 60 s,
  2 s first message, 15 s to authenticate, 90 s liveness, 16 KiB request frames, 64 messages/s, login with
  ≤ 2 concurrent PBKDF2 on the blocking pool + throttle per user/address, token replacement per account
  label, `tokenSeen` persisted ≤ once a minute, account sweep every 15 s and on every token check,
  `ready` with appVersion/appBuild, cadence 250/30000/0, `history` 1/s, pull API 5/s with `busy`,
  `update` with the 20 s throttle, `revoke`, `bye`, **one in-flight packet + ≤ 4 control replies + one
  replaceable snapshot**, 5 s send timeout. Data via the `ShareSource` trait (history, samples, minutes,
  disks, update, selection/demand callbacks), snapshots via `ShareServer::publish`.
* Identity: self-signed P-256, CN `Thermo Local Host`, 3650 days, `identity-v4/key.pem` (PKCS#8) +
  `cert.der`, staged then renamed, legacy `tls-*-v3` migration, key-belongs-to-cert check; pin = lowercase
  hex SHA-256 of the DER.
* Client: `fetch_pin` (sends nothing), `login` (password only to the confirmed pin; Swift's error kinds and
  CZ/EN texts), `RemoteConnection` (hello/ready with nonce + clock reference, validated snapshots with the
  expected host and `SequenceGuard`, history, pull/update requests by nonce, ping, revoke, bye) and
  `RemotePeer` (reconnect 1 → 30 s, 10 s ping timeout, stale 5 s live / 75 s widget, ping every 30 s,
  history every 10 s, stop on `denied`).
* Client bounds (review round, findings 7 and 8): events are buffered Mac-style — **one replaceable
  latest snapshot** (age advanced to delivery), one replaceable peer state, ≤ 16 other events
  (`EVENT_QUEUE_LIMIT`); overflow closes the connection / stops the peer. `RemotePeer::start` returns
  `PeerEvents`; dropping it stops the peer. The whole token-connection setup (TCP + TLS + hello + ready)
  has a 5 s deadline (`CONNECT_DEADLINE`, Timeout → offline → retry), every client write 5 s
  (`WRITE_TIMEOUT`), and the offline backoff answers stop/requests at once.
* Examples: `mac_interop` (live client test) and `serve` (Rust server with synthetic data).

## Fixtures

`Tools/gen-wire-fixtures.sh` compiles `Tools/wire-fixtures/main.swift` together with
`Sources/ThermoCore/*.swift` as module `ThermoCore` (so internal helpers such as `UpdateManifest.validURL`
are reachable) into `Build/wire-fixtures/thermo-wire-fixtures`, and writes
`ports/crates/thermo-wire/tests/fixtures/` (800 KB, committed):

* 46 typed golden files over 18 types: login/hello/subscribe/history/samples/minutes/disks/update/ping
  requests; ready, token, denied, pong, snapshot (full: cores with shares, owners, processes, selections,
  history, power, top-30, memory, memory breakdown, trends, GPU consumers/windows, disks, sampleHz) and
  minimal, history, samples (full + empty), minutes, disks, update, busy, revoked, revoke-failed; reply
  types; manifest + envelope (CryptoKit-signed by two keys) + policy; `accounts.json` (100 000 and
  600 000 iterations, non-ASCII password), `config.json` (full + minimal), `PeerInvite`, widget cache
  (`WidgetSnapshot` with a real `Date`), `WidgetSample`, host choices, a minute-file `.jsonl`.
* `validation-cases.json`: 183 Swift verdicts on mutated values and on JSON with a required key removed
  (ok / invalid / version / decode / exact `UpdateError` text). Rust reproduces every one.
* `envelope-cases.json`: 15 `UpdateSignature.open` verdicts (trusted/untrusted/no keys, format, version,
  0 and 5 signatures, bad base64, short signature, tampered manifest, too large, signed-but-invalid
  manifest, whitespace around a trusted key).
* `probes.json`: 142 Foundation answers the validators depend on, 14 kinds (regex usernames, passwords,
  labels, base64, UUID, semver parse/order, URLs, OS versions, Ed25519 key acceptance, stamps, PBKDF2,
  fingerprints, and the complete `CharacterSet.controlCharacters` table — Rust matches it exactly over
  all of Unicode).
* Rust → Swift: `thermo-core/tests/swift_interop.rs` writes 60 files (45 golden fixtures re-encoded by Rust
  + 15 built by the Rust code paths: a snapshot from `RollingStore`/`HistoryBins`/`fill_attribution`, history,
  samples/minutes from `ReadingsEngine`, ready, update, login/samples requests, a Rust `ShareConfig`,
  Rust-made accounts verified by CommonCrypto with the right and a wrong password, a Rust-sealed envelope
  opened by CryptoKit) and runs `thermo-wire-fixtures verify` on them. `THERMO_REQUIRE_SWIFT=1` makes a
  missing Swift tool a failure (use it on macOS CI).

Foundation behaviour the probes established (and the port follows): a username with a trailing newline is
**invalid** (NSRegularExpression does not let `$` match before it); `Data(base64Encoded:)` accepts
non-canonical trailing bits (`QR==`); CryptoKit accepts **any** 32 bytes as an Ed25519 public key;
`URL(string: "https://")` is non-nil.

## Live interop (this Mac: studio, Thermo **0.13.0 build 112**, not 0.14)

All runs used one temporary account and left nothing behind (verified before/after with
`thermo sharing info --json`: 4 authorized clients, accounts `abacus,homehub,mini,mini_server`, 2 peers).

1. **Rust client (Mac) → Thermo on 127.0.0.1:49286**
   ```sh
   PW=$(openssl rand -base64 18); printf '%s\n' "$PW" | thermo accounts add rust-interop
   printf '%s\n' "$PW" | target/debug/examples/mac_interop 127.0.0.1 49286 rust-interop <pin from thermo sharing info>
   thermo accounts remove rust-interop
   ```
   First run **failed** at login: rustls/webpki rejected the Mac certificate (`UnsupportedCertVersion`).
   Every Mac identity is an **X.509 v1** certificate (LibreSSL 3.3.6 `openssl req -x509` without
   extensions). Fixed by verifying the TLS 1.3 CertificateVerify signature with a minimal SPKI parser + ring
   (trust is still the pin), and serving identities through a fixed cert resolver instead of
   `with_single_cert`; regression fixture `thermo-share/tests/fixtures/mac-identity-v1/` (made with the Mac's
   exact command) + test `mac_style_v1_certificate`. Second run **passed**: pin confirmed; login → token;
   `ready` appVersion 0.13.0 / appBuild 112; 4 consecutive validated snapshots (36 cores, 72–91 owners,
   64 processes, 30 history columns, power, memory, memory breakdown, 3 disks, 4 GPU windows, 60 trends,
   sampleHz 1, age 6–10 ms); history of core 0 (30 bins, up to 17 owners); samples (5 readings, cursor
   continuation `[13039, 13040]`); minutes (3 rows, `more: true`, disks inside); disks (3 with
   temperatures); ping RTT 0.4 ms; own token revoked (`revoked`).
2. **Rust client on the Windows PC → studio over the LAN (192.168.50.151:49286)**, same procedure with the
   password piped through `ssh windows`: **passed** (36-core snapshots age 13–60 ms, history, samples
   cursor, 3 minute rows, 3 disks, token revoked). Ping RTT printed as 0.0 because `GetTickCount64` has
   ~16 ms resolution (see TODO).
3. **Mac CLI → Rust server.** The Mac's `AccountLogin` has no port option (always 49286), and `hosts login`
   without `--test` would add a paired host, so: `examples/serve` bound **127.0.0.1:49286** (a more specific
   `SO_REUSEADDR` bind next to Thermo's wildcard listener, ~25 s, own temp private directory and account),
   then
   ```sh
   thermo hosts login 127.0.0.1 --username rust-interop --test            # exit 3, fingerprint = Rust server pin
   printf '%s\n' "$PW" | thermo hosts login 127.0.0.1 --username rust-interop --accept-pin <fp> --test
   # → "Connected Rust Thermo 05BB4D32-… (test, not saved)", exit 0
   printf 'wrong\n' | thermo hosts login … --test   # → "Sign-in refused…", exit 2
   ```
   **Passed**: Network.framework verified the Rust (rcgen, X.509 v3) certificate by pin over TLS 1.3, the Mac
   decoded the Rust `token` reply into a valid `PeerInvite`, wrong passwords get the Mac's denial. Not done:
   a Mac **streaming** from a Rust server (`RemotePeer`) — that needs a saved paired host (or a port option in
   the Mac CLI); skipped as instructed. `update` was not sent to the Mac: build 112 predates it (an older
   Thermo drops the connection on it by design); it is covered by the loopback test only.

## Deviations from the Swift reference

1. **Certificate handling** (see interop 1): client-side signature check via own SPKI parsing + ring
   instead of webpki; server installs the identity via a resolver. Behaviour is equal to the Mac (pin-only
   trust) and stricter than "accept anything": the CertificateVerify signature must verify with the
   certificate's key (P-256/P-384/Ed25519/RSA-PSS).
2. **MSRV**: `thermo-core` and `thermo-share` declare `rust-version = "1.89"` (`std::fs::File::lock` for
   `accounts.lock`, `is_multiple_of`); `thermo-wire` keeps the workspace's 1.85.
3. `OwnerInfo::new` truncates names to 64 Unicode scalars (Swift: 64 grapheme clusters). Decoding is
   unaffected (Swift's custom init is not the decoder).
4. `valid_url` treats every remaining `https://…` string as valid — exactly what `URL(string:)` does since
   macOS 14 (probe-verified), not a real URL parse.
5. Deterministic orders where Swift iterates dictionaries (ledger rows, history owners, process list in
   `render`): sorted by ns/percent then key. Same values, stable order.
6. `ShareServer::start` sets `config.enabled = true` (the Mac's `setEnabled(true)` before `start()`).
7. `RemotePeer` handles one pull request at a time inline (events are buffered meanwhile); the Mac's
   `RemotePeer.request` is concurrent. Fine for Home-Hub-style polling; see TODO.
8. `UpdateEnvelope::encoded()` whitespace differs from Swift's pretty printer (irrelevant: signatures cover
   the decoded manifest bytes).
9. ~~Windows private directory relies on `%APPDATA%`'s default per-user ACL.~~ Fixed in the review round:
   explicit protected DACL (user + SYSTEM) on the Sharing directory, identity folders and secret files,
   repaired on use, fail closed. Administrators are not granted (the Mac's 0600 does not grant admin either).
10. Fixture location is `ports/crates/thermo-wire/tests/fixtures/` (as the task asked), not
    `Tests/Fixtures/wire/` (as `Docs/PORTS.md` says) — update the doc or move them.

## Update manifest: `platform` design note (not implemented)

Documented in `thermo-wire/src/updates.rs`: add an optional `platform` key (`macos` when absent,
`windows-x86_64`, `linux-x86_64`) checked against the client's own platform, **and** a separate `product`
per platform (e.g. `cz.sgdovin.Thermo.windows`), so a 0.14 Mac — which ignores unknown keys — still refuses
a Windows manifest through its existing product check. `helpers` would describe the Windows service binary.

## Decisions for the coordinator

1. **Power on Windows**: a Mac rejects the **whole snapshot** unless `power.source == "powermetrics"` and
   `estimated == true` (validation cases `power-source-windows`, `power-not-estimated`). Options: omit
   `power` from Windows snapshots for now (recommended), or extend the Mac validator in a 0.15 Mac release
   with new sources (e.g. `adl`, `nvml`, `rapl`) and only then send them.
2. **`memoryBreakdown.gpuLimitSource`** must be one of `sysctl`, `metalRecommended`, `default75Percent`
   or absent — the Windows collector must omit it (case `breakdown-source`).
3. **Windows firewall**: hosts must listen on 49286 (the Mac client cannot use another port); the
   installer needs an inbound TCP 49286 rule for the private profile. No rule exists on the test PC today.
4. **Precise clock on Windows**: `GetTickCount64` (≈16 ms) is enough for snapshot ages but makes RTTs read
   as 0; consider `QueryInterruptTimePrecise` (includes sleep, 100 ns) — it must be used by both the
   service and the app.
5. The Mac here runs 0.13.0 (build 112), not 0.14; the `update` request has only been tested Rust ↔ Rust.
6. `Cargo.lock`: my dependencies are resolved into `ports/Cargo.lock` (`cargo metadata` in the shared
   workspace; `socket2` deduplicated to 0.6). New dependencies: serde, serde_json, base64 (wire); ring,
   libc (unix only) (core); tokio, rustls 0.23 (ring, no tls12), tokio-rustls 0.26 (ring), rcgen 0.13
   (ring), socket2 0.6 (share).
7. `process_color` keeps the Mac rule "a process named `thermo-trace` is yellow"; the Windows trace
   collector will have another name — decide whether it gets the same colour.

## TODO

- [ ] Mac `RemotePeer` streaming from a Rust server (needs a saved host or a `--port` in the Mac CLI).
- [ ] Home Hub v2 polling a Rust server (`samples`/`minutes`/`disks` with a real hub).
- [ ] Concurrent pull requests in `RemotePeer`; expose connection state strings like the Mac.
- [ ] Remaining pure logic not yet ported: `ProcessOrder` (UI sort), `ProcessFocusTrend`,
      `GPUProcessWindow`, `PowerAccumulator`, `WidgetSnapshot(shared:)`, `WidgetHostPicker.updated/resolve`,
      `ThermoRoute`, `AccountOverview` (Settings → users & devices), `revokeAll`, legacy invites
      (`exportInvite`/`importPeer`), `CadenceStats`.
- [ ] Full `SharedSnapshot` assembly in the service/app (sensors, GPU consumers, top-30, memory per
      process) on top of `fill_attribution`.
- [x] Explicit owner-only ACL on `%APPDATA%\Thermo\Sharing` (review finding 5). The `History` directory
      (minute files, no secrets) still inherits its parent's ACL.
- [ ] Windows `QueryInterruptTimePrecise` clock (decision 4).
- [ ] Run the Rust→Swift step on a macOS CI runner with `THERMO_REQUIRE_SWIFT=1`; fuzz `FrameCodec` and the
      decoders.
- [x] Review round (GPT-6.1 Sol) per `AGENTS.md`: `review-phase1-sol.md`; findings 5, 7, 8 fixed here
      (see its Resolution section). Test count after the round: thermo-core 24 unit on Windows / 22 on
      macOS (two Windows-only ACL tests), thermo-share 5 unit + 7 loopback.

## Files

- `ports/crates/thermo-wire/{Cargo.toml,src/*.rs,tests/fixtures.rs,tests/fixtures/*}`
- `ports/crates/thermo-core/{Cargo.toml,src/*.rs,tests/swift_fixtures.rs,tests/swift_interop.rs}`
- `ports/crates/thermo-share/{Cargo.toml,src/*.rs,tests/loopback.rs,tests/fixtures/mac-identity-v1/*,examples/{mac_interop,serve}.rs}`
- `Tools/gen-wire-fixtures.sh`, `Tools/wire-fixtures/main.swift`
- `ports/Cargo.lock` (resolved; shared with the other agents)
