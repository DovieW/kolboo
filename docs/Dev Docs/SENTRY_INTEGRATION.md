# Sentry Integration (Kolboo)

Last updated: 2026-11-16

This document covers desktop error reporting and release operations. Historical
rehearsals below are evidence for their named builds, not a substitute for
verifying the next packaged release.

## Release readiness and notifications

The desktop reports UI exceptions (including React 19 root failures) and Rust
panics. This is not a native crash handler: segmentation faults, aborts, OOM
kills, hangs, and every handled provider/device failure are **not** automatically
captured. Do not claim complete crash coverage or crash-free-session metrics.

Account refresh, entitlement hydration, secure-session persistence and Managed
catalog failures now explicitly emit handled error events. These use only a
fixed stage, an allowlisted error code and HTTP status (no account identifiers,
URLs, response bodies or tokens). The backend groups by those fields and sends
at most one event per category/status every five minutes. Local warnings retain
the same safe categories. This is not general request logging.

A rejected refresh token is persisted separately from cached entitlement grace:
Account shows **Restore your Kolboo session**, not **Offline access**, and exposes email-code
sign-in. Transient network/service failures retain offline grace. Catalog loads
refresh expiring tokens under the shared session-rotation lock; a server 401
allows one refresh/retry, never an unbounded loop or a silent BYOK switch.

### Content-free runtime diagnostics

Desktop GUI runs keep a separate local `diagnostics/` journal and atomic
`state.json` checkpoint under the app-data directory. A per-directory OS lock
prevents concurrent owners; secondary launches and CLI commands do not open a
new GUI run. Each run has a random diagnostic UUID, PID, package version and a
typed 128-bit source-revision prefix. Recording/processing transitions have a
run-local operation number; these are not account or transcript identifiers.

- Critical phase/failure/shutdown records and checkpoints are synced by the
  owned background writer. Audio callbacks update only counters and enqueue
  bounded events; they do not perform filesystem or network I/O. Queue loss is
  counted, not silently represented as complete evidence.
- Health samples run every two seconds during recording/processing and every
  minute when idle. They contain callback age/count, capture queue depth, and
  Linux RSS/swap/cumulative CPU ticks. Unsupported platform resource values are
  absent, not zero. This is not an OS-wide recorder or a GUI responsiveness test.
- Journal retention is at most 62 days and 256 MiB, whichever limit is reached
  first; oldest daily files are removed first. The separate legacy text log
  still keeps seven rotated files and is not included in diagnostic exports.
  Its asynchronous backlog is bounded to 1,024 records (rather than the
  dependency's 128,000-record default); overflow remains counted and reported.
- The next GUI launch records a previous run that never reached orderly exit
  as `previous_run_unclean`, retaining its last checkpoint. This does **not**
  identify SIGKILL's sender or distinguish power loss, a crash and forced exit.
  The final queued events may still be lost on SIGKILL. Reaching orderly exit
  explicitly drops the text-log flush guard; static values do not drop at exit.
  Configured Sentry also gets a bounded two-second flush on orderly exit.
- When Sentry is already configured, finite runtime/audio failure codes and
  unexpected-run detection are explicitly reported, grouped by code and limited
  to one event per code every five minutes. Diagnostic run ID and a closed phase
  tag permit correlation without audio, text, device names, account identity,
  arbitrary errors, headers, URLs or credentials. Successful recovery is local
  evidence, not a Sentry error. No additional PostHog events, replay, metrics or
  automatic log uploads are enabled.
- Diagnostic ZIPs stream only validated typed journal records, a small positive
  allowlist of boolean settings and basic system/version information. Unknown
  fields, raw text logs, arbitrary settings and user-directory paths are not
  exported. ZIPs are staged privately and never overwrite an existing archive.

This complements OS-level kill/resource monitoring. It does not install a
privileged monitor and must not be presented as a fix for an unidentified kill.

### Capture lifecycle hardening

Native stream creation and its first delivered audio must acknowledge startup
within eight seconds before the pipeline announces Recording. During recording,
two seconds without input fails capture even when idle microphone recovery is
disabled. A failed recording does not switch microphones silently. Epoch-scoped
health watchers use the existing stop/error finalization path; stale watchers
cannot stop a newer session or upload an incomplete capture.
Terminal success/error/cancellation logging and local cost reporting are scoped to
the originating request; late finalizers cannot finish the next recording's log.
Empty normal transcripts also finalize their request rather than staying InProgress.

Stop never reacquires the buffer lock of a worker that exceeded its join/drain
deadline. Such a buffer is quarantined, its recovery path remains available
without locking it, and mutating/reusing its audio is refused until process
recovery. Existing saved recovery audio is retained; this is not a guarantee
that an unjournaled in-memory recording survives forced process termination.
PulseAudio/FFmpeg discovery has time/output budgets and owned helper cleanup
is bounded independently of a blocked reader.

Playback uses eight workers and an eight-connection queue, an absolute
three-second header deadline, and closes active sockets at shutdown. Native
thread/descriptor exhaustion fails closed without growing the worker pool.

### Audio error storms and idle output

An older Rodio default output callback prints `audio stream error: ...` directly
to stderr. Holding the notification output stream indefinitely after a short
cue could therefore keep an ALSA output loop active while idle and allow a
broken output device to flood the shared journal. The microphone error callback
was also capable of repeatedly formatting/logging backend errors. Both callbacks
now only latch a per-stream fault; the owning non-realtime thread reports a
closed failure code once and retires that stream. Native error text is not
forwarded to the diagnostic journal or Sentry. An ordinary joined microphone
failure keeps available audio recoverable without permanently poisoning future
recordings; unknown worker ownership still requires quarantine.

Output-device failures use `audio_output`, separately from microphone
`audio_stream` failures. Native main, Presets and Quick Ask presentation failures
use `main_window`, `preset_window` and `quick_ask_window`. These are closed codes,
not raw native error messages. Expected cancellation or coalesced construction
is not a failure; repeated failing Presets creation reports only once until a
successful creation, and configured Sentry retains its existing rate limit.

Notification output is opened only when needed, retained through rapid cues and
a short idle grace, then closed. One worker owns a bounded cue queue and bounded
in-flight players; an idle owner blocks for work without polling. Playback
completion includes the existing tail padding, caller waits have a deadline,
and stale queued cues cannot play late after their caller has timed out. A
failed output is not automatically replayed on a different device.

`dropped_logs` measures Kolboo's local file-writer backlog losses. It does not
measure journald suppression, dropped stderr, or OS-recorder outages. Those must
be reported separately by the OS-wide incident collector. This application work
does not configure that collector, change journal budgets, or establish the
sender of the previously observed SIGKILL.

Validation on 2026-11-17: 1,077 frontend tests and 1,236 headless Rust tests
passed (57 frontend skipped, 14 Rust ignored). The separately opted-in Linux
Wry/Openbox/null-PCM run passed real lazy-window, cancellation/replacement,
device-fault and cue-disposal checks. Offline production startup, account-free
CLI reads, missing-subcommand errors and malformed-setting diagnostics also
passed. The patch gate reports 100% for 957 executable lines in this series
and 4,984 against its existing policy baseline. No new coverage exceptions were
added; existing carried-forward statements were checked byte-for-byte. These
fixtures do not certify physical microphones, real paste or Windows/macOS.

Optional startup account refresh now belongs to the startup owner: no saved
secure session means no account task. Its awaitable task uses the unchanged real
refresh policy, reports only status/static messages, and is rehearsed with
synthetic secure credentials and loopback failure/recovery responses.

#### Laptop measurement — 2026-11-17

Installed development revision `78490041bcadd7ffe691be13e2ccefbbb974e46c`.
The previous process exited cleanly through its verified tray Quit action;
the per-user launcher was switched atomically and the previous build retained.
The running executable matched the extracted package's SHA-256
`f80fc179405c309aff7d16e894d41a7df3c5c1d5b32693fba8503255ba078f58`.
Overlay frontend readiness, backend Sentry initialization, private diagnostics
permissions and zero queue losses were verified. Remote Sentry ingestion was
not tested, and no public release was published.

Tray-only idle samples with hot mic disabled:

| Metric | Earlier build | Updated build |
| --- | --- | --- |
| Proportional resident memory, summed PSS | approximately 528 MiB | 259 MiB |
| Memory charged to app cgroup | approximately 515–535 MiB | 131 MiB |
| CPU, percentage of one core | approximately 2.3% | 0.35% |
| WebKit page renderers | 4 | 1 |
| Persistent `cpal_alsa_out` threads | 1 | 0 |

The updated 20-second interval remained idle with an unchanged operation ID,
zero swap, no new app journal messages and no dropped logs/events. Earlier CPU
samples were five seconds; these are short observations, not a matched-duration
benchmark or a long-running leak/crash soak. PSS apportions shared pages rather
than double-counting renderer RSS. Cgroup charges use different shared-page
accounting and must not be presented as total resident RAM. Main/Presets use can
increase memory; the cached Presets page remains after first use. Native null-PCM
tests exercise cue disposal after playback; physical-microphone/paste acceptance
on this exact laptop build remains a user smoke test.

The follow-up keeps the recording overlay resident but removes the full
Mantine theme/styles from its entry point. Rendering no longer waits for the
diagnostics runtime-config retries; early React errors still use the normal
scrubbed handler if reporting initializes. This changes startup dependencies,
not microphone ownership or the user's reporting settings.

The recording waveform now waits on the engine's typed phase updates rather
than periodically checking the pipeline through the window runtime. It samples
the existing meters only during capture and drops samples from a superseded
recording. The current overlay still uses a webview; this change alone does not
remove WebKit or WebView2 from tray-only startup.

While capture is open, successful enqueues wake the sample worker directly;
shutdown wakes it for the final drain. The VAD worker waits for samples or
channel closure. Neither worker needs an empty-queue timer. The independent
microphone fault/stall watchdog is still active.

Cold microphone startup confirms that the capture worker accepted a nonempty
audio chunk. The worker wakes the stream owner directly, so successful startup
does not wait for the watchdog tick. A stop request, startup deadline or
failed stream can still prevent confirmation; an open device alone is not ready.

Do not attribute tray-only CPU to those capture workers with Hot Mic off.
The previous laptop build, run under a debugger in a private offline X11
fixture, reached the 50 ms sleep in `global-hotkey 0.8.0`'s X11 event loop.
This matches the observed 20 switches/second on an unnamed laptop thread;
it is not a live laptop stack trace. Wayland shortcut cards use the portal,
but temporary Escape-to-cancel still uses the plugin. Disabling it is not
an equivalent optimization.

Compared the extracted Linux development packages `7849004` and `13a703c`
with Hot Mic enabled on a private PulseAudio null source (generated silence,
offline X11 sessions, no user data). Summing voluntary and involuntary context
switches across the main process's threads over eight seconds gave **1,027 vs
136 switches/s**; reversing the run order gave **1,031 vs 135 switches/s**.
These are scheduling counts during open capture, not tray-idle CPU or a battery
benchmark. The overlay HTML's directly referenced stylesheets shrank from
252,467 to 22,900 bytes before compression; this is not a RAM measurement.

### Laptop development packages

Ad-hoc builds do not inherit GitHub Actions configuration automatically. Before
packaging a reporting-enabled laptop build, supply the existing repository
variable `SENTRY_PUBLIC_DEV_DSN` through `desktopSentryConfig` in
`.github/scripts/configure-desktop-sentry.mjs`, with `SENTRY_BUILD_KIND=development`
and the build commit as `GITHUB_SHA`. Pass its returned environment to the
package script along with the verified Cloud API/auth public configuration.
Do not embed a Sentry administration/upload token. A normal unconfigured local
build intentionally remains cloud-free.

After installation verify the startup **Backend Sentry initialized** diagnostic;
**no TAURI_SENTRY_DSN** means reporting is disabled, not that no failures occurred.
The existing beta-only email alert does not cover the `development` environment.
Development events can be inspected in `kolboo-public-dev`; ingestion and email
notification are separate checks. Do not claim either without verifying it.

CI uses `.github/scripts/configure-desktop-sentry.mjs` for all three platforms:

| Build | Project | Environment | Release |
| --- | --- | --- | --- |
| Prerelease tag | `kolboo-public-dev` | `beta` | `kolboo@<tag version>` |
| Stable tag | `kolboo-public-prod` | `production` | `kolboo@<tag version>` |
| Branch/manual development | `kolboo-public-dev` | `development` | `kolboo@<version>-dev.<sha>` |

The ad-hoc macOS workflow always remains development-only, including a manual
run against a tag. The runtime DSN is compiled into Rust on Windows, macOS and
Linux; frontend runtime config comes from the same values. Both sides use the
same release as the uploaded source maps. A missing DSN still leaves local
development cloud-free. Development builds no longer masquerade as betas.

Repository variables `SENTRY_PUBLIC_DEV_DSN` and `SENTRY_PUBLIC_PROD_DSN` contain
the **existing public ingestion addresses**, not administrative credentials.
They were verified against their projects and configured on 2026-09-24. The old
`TAURI_SENTRY_DSN` secret remains a development-only compatibility fallback.
The script checks the project ID in each DSN and rejects mismatched routing.
Tag builds require both the correct DSN and the existing `SENTRY_AUTH_TOKEN`
upload secret. Never embed that upload token in the application.

CI release builds retain Rust line tables (`CARGO_PROFILE_RELEASE_DEBUG=1`) and
upload the exact executable/PDB/dSYM through `upload-desktop-symbols.mjs`. This
uses the new `sentry` CLI, pinned to 0.45.0 with verified platform checksums;
it rejects artifacts without debug information and waits for processing.
Windows uploads each feature variant before the next build can replace it.
macOS explicitly requests packed debug information. Only compiler artifacts
are uploaded, never customer recordings, logs or settings. Local dev profiles
are unchanged. The updated cross-platform upload steps still require their
next real CI build to prove native symbolication on those artifacts.

Live alert rules in `dov-weinstock`, verified 2026-09-24:

- `6059405`: **Kolboo desktop: new or regressed beta errors**, public-dev,
  environment `beta`.
- `6059404`: **Kolboo desktop: new or regressed release errors**, public-prod.
  This project is reserved for stable releases. No production environment had
  been ingested at setup time, so the rule is project-scoped rather than bound
  to a nonexistent environment.
- Both match new/regressed issues at error or fatal level, email the existing
  owner account directly, and throttle repeats for 30 minutes. Existing default
  alerts were left intact. No Slack, pager, billing, or Seer configuration changed.

The content-free CLI test event `4c1370d28f2747a4b3f7abe790bcec25`, release
`kolboo@sentry-alert-check-20260924`, was received in beta with no ingestion
errors. Rule `6059405` recorded `lastTriggered=2026-09-24T11:37:07.435995Z`.
The owner then confirmed the matching event ID in the received email, proving
the beta ingestion → rule → inbox path. This does **not** verify the next
application's transport or native symbols. No synthetic production event was sent.
An actual previous-beta overlay event (`cb88c4f6276648c6ab8d98509ff12547`)
also has uploaded source files/maps matching its debug IDs.

Use the new CLI with explicit targets; it may also have access to unrelated
organizations. Use interactive OAuth, not newly generated API keys. Reading
projects needs read scopes; saving the current workflow-based alerts also needs
`org:write`. Never print authentication tokens. A CLI-generated test event must
use `--no-environ`, contain no customer content, and stay in a non-production
project. A successful flush alone is not a delivery receipt.

Canonical-plan note:

- The cross-repo Sentry plan now lives in
  `kol-software/plans/KOLBOO_SENTRY_END_TO_END_PLAN.md`.
- This file is intentionally desktop-specific. Keep it focused on `kolboo`
  implementation details, validation notes, and operating guidance rather than
  turning it into the master multi-repo plan.

## Goals

- Keep telemetry privacy-safe by default.
- Capture actionable reliability failures.
- Keep local/dev workflows simple (DSN-gated, opt-in by env).
- Ensure the app behaves normally when Sentry is unavailable.

## Current scope (implemented)

Current integration includes **frontend Sentry** for desktop UI surfaces:

- `main`
- `overlay`
- `overlay_hover`
- `quick_ask`

Initialization is DSN-gated and implemented in:

- `app/src/lib/telemetry/sentry.ts`
- `app/src/lib/bootstrap/renderRoot.tsx` (React 19 root error hooks)
- Entry points:
  - `app/src/main.tsx`
  - `app/src/overlay-main.tsx`
  - `app/src/overlay-hover-main.tsx`
  - `app/src/quick-ask-main.tsx`

The app intentionally keeps its custom fallback UI / panic overlays. React 19
root error hooks are wired in so Sentry still observes uncaught, caught, and
recoverable render failures without replacing those UX paths.

Current integration also includes **backend Sentry** for the Tauri runtime:

- DSN-gated init in `app/src-tauri/src/sentry_init.rs`
- startup wiring from `app/src-tauri/src/lib.rs`
- deterministic backend smoke command in `app/src-tauri/src/commands/logs.rs`

Packaged desktop delivery also now depends on the Tauri webview CSP allowing
the Sentry ingest origin. The 2026-05-29 packaged rehearsal proved that a
restrictive packaged `connect-src` can surface as frontend
`transport send failed Failed to fetch`, even when DSN/runtime-config/init/capture
all succeed locally.

License/account flows route capture via:

- `app/src/lib/tauri/license.ts`

## Environment variables

Configured via backend runtime env and surfaced to the frontend through
`get_runtime_config`:

- `TAURI_SENTRY_DSN`
- `TAURI_SENTRY_ENV`
- `TAURI_SENTRY_RELEASE`
- `TAURI_SENTRY_SMOKE` (manual packaged-app rehearsal only)

For browser-only frontend verification via `pnpm -C app dev:vite`, the desktop
frontend also accepts optional Vite env fallbacks when the Tauri runtime bridge
is unavailable:

- `VITE_SENTRY_DSN`
- `VITE_SENTRY_ENV`
- `VITE_SENTRY_RELEASE`

Local placeholders/defaults live in:

- `app/.env`
- repo-local CLI helper defaults in `.sentryclirc`

Behavior:

- If `TAURI_SENTRY_DSN` is empty/missing, frontend and backend Sentry stay disabled.
- If `TAURI_SENTRY_SMOKE=1`, the packaged desktop app can emit the explicit
  non-production frontend smoke event during a manual rehearsal launch.
- If the frontend is running outside Tauri (for example `pnpm -C app dev:vite`),
  the browser surface may opt in via `VITE_SENTRY_*` for smoke verification.
- Frontend runtime-config loading now treats real Tauri sessions differently from
  browser-only sessions: it retries the `get_runtime_config` bridge for longer in
  packaged/desktop startup races, but falls back quickly outside Tauri so browser
  smoke runs do not stall.
- If that startup bridge still fails after the retry window, the frontend no
  longer permanently memoizes the all-default fallback; later callers can retry
  runtime-config loading instead of getting stuck with an empty config for the
  rest of the session.
- App behavior must remain unchanged with Sentry disabled/unavailable.

## Privacy and redaction rules (required)

Never include user content or secrets in telemetry payloads.

Do **not** capture:

- transcript/dictation text
- prompts/model outputs
- OCR text/images
- API keys/tokens/secrets/cookies

Current protections:

- Frontend `sentryPrivacy.ts` and backend `sentry_init.rs` construct allowlisted
  events at the final SDK boundary. Keyword matching alone cannot protect
  arbitrary error/provider payloads.
- Raw error/panic messages, user/request identity, arbitrary extras/contexts,
  breadcrumbs, and local variables are omitted. Account hashes are not emitted
  by the frontend boundary. UI/console/network breadcrumb collection is disabled.
- Keep exception type, code function/file/line, handled status, SDK/release,
  environment, controlled service/runtime/surface/action tags, and debug IDs.
  Local path prefixes and URL query/fragment data are removed. Rust retains
  OS/runtime versions, without arbitrary context extensions or device names.
- No session replay, profiling, performance traces, structured log forwarding,
  or Rust SDK metrics are enabled. `sendDefaultPii` stays false.
- Local `scope=sentry` startup/smoke diagnostics remain available. Frontend
  smoke returns false on flush failure/timeout; backend smoke requires a known
  surface and an explicit non-production environment. Smoke diagnostics are
  never enabled in production.

## Testing and validation notes

Verification on 2026-10-15:

- Desktop fix `97565b8` passed `check:ci`, 1,051 frontend tests, 1,191
  ordinary Rust tests and isolated Linux native/startup checks. Patch coverage
  against `acb61a2` is 100% of 371 changed executable lines, without new exceptions.
- The reporting-enabled development DEB was installed on the laptop; package
  and extracted-executable SHA-256 checks matched. Its running executable was
  verified as `dev-97565b8-auth/usr/bin/kolboo`. No public release was published.
- Startup confirmed backend Sentry initialization. A real session refresh
  rejection (`refresh_token_not_found`, HTTP 400) produced event
  `dd27e29d0dbf491ebfc98b3efac443cf` in
  [KOLBOO-PUBLIC-DEV-V](https://dov-weinstock.sentry.io/issues/7794132446/),
  tagged `development` / `kolboo@0.3.3-dev.97565b8`. The local cache correctly
  marked reauthentication required; a fresh user login remains necessary.
- This verifies handled-error ingestion, not development email notification,
  fresh user login, or native Windows/macOS behavior.
- Ingested user ID, email, username and IP fields were empty. Sentry nevertheless
  attached approximate country/city/region metadata server-side. Client-side
  scrubbing alone is therefore not proof of anonymous ingestion. Project-level
  location scrubbing was not changed by this desktop fix.

Verification on 2026-09-24:

- `pnpm -C app setup:check`, `typecheck`, and `lint:ci` passed (11 existing lint
  warnings outside Sentry). Focused Rust formatting and workflow `actionlint`
  checks passed.
- Focused tests: 17 frontend, 4 Rust, and 6 release-script tests passed.
- `pnpm -C app coverage:patch` ran the full suites: 851 frontend and 924 Rust
  tests passed; 57 frontend and 13 Rust tests were skipped/ignored.
- The bootstrap loophole is closed: the gate enforces changes since the first
  policy-introduction commit, including untracked production files. It passes
  for 1,646 non-exempt changed executable lines; 405 native/race lines have
  source-fingerprinted exceptions documented in `TESTING.md`. This is not
  global coverage or proof that native integration has run on every OS.
- A separate audit of the Sentry app diff, including all lines of the new
  privacy module, found 149 changed executable lines covered, with no uncovered
  applicable lines, branches or functions and no metadata exemptions.
- The checksum-verified CLI 0.45.0 successfully inspected a local Linux Rust
  executable with debug information. This did not upload symbols or verify a
  newly packaged app. Full release CI and packaged smoke checks remain required.
- A fresh development Debian package was built in 49 seconds and installed on
  the IdeaPad on 2026-09-24 through its existing per-user launcher. Package and
  running-binary checksums matched; the restarted process, WebKit children and
  backend Sentry initialization were verified. The build uses public-dev with
  environment `development`, not production. This startup check did not upload
  source maps/symbols or replace the release ingestion/symbolication smoke test.
  The previous system binary remains available for rollback; recordings and
  settings were not changed by the installation.

Deterministic redaction tests added in:

- `app/src/lib/telemetry/sentry.test.ts`
- `app/src/lib/telemetry/sentryPrivacy.test.ts`
- `app/src/lib/tauri/license.test.ts`
- `app/src-tauri/src/licensing.rs` (`telemetry_context_redacts_sensitive_fields`)
- `app/src-tauri/src/sentry_init/tests.rs`
- `.github/scripts/configure-desktop-sentry.test.mjs`
- `.github/scripts/upload-desktop-symbols.test.mjs`

Manual smoke test (with DSN enabled):

1. Trigger a test frontend exception.
2. Verify event appears in Sentry with expected `environment` and surface tags.
3. Inspect event payload to confirm no sensitive/user-content leakage.
4. Trigger `logsAPI.sentryBackendSmokeTest(...)` and confirm the backend smoke
  event arrives with `runtime=tauri-backend`, the expected surface tag, and no
  request/user payloads.

Desktop frontend now also supports an explicit non-production browser smoke
trigger via `?kolboo_sentry_smoke=1` on the `main` surface. This is especially
useful with `pnpm -C app dev:vite`, where `VITE_SENTRY_*` can verify the
browser-side release/tag wiring without launching the full Tauri shell. In that
browser-only smoke mode, the `main` entrypoint intentionally stops before the
normal desktop boot/render path when `core.isTauri === false` so expected
missing-bridge noise does not create extra fake issues. The smoke helper also
waits for `Sentry.flush(2000)` before returning so short-lived/headless
verification runs do not drop the event on page exit.

## Verified non-production frontend smoke evidence

Verified on 2026-05-29 via `pnpm -C app dev:vite` + headless Edge:

- project: `kolboo-public-dev`
- release: `kolboo@preview.localsmoke.2026-05-29-c`
- smoke URL: `http://127.0.0.1:4191/?kolboo_sentry_smoke=1`
- issue: `KOLBOO-PUBLIC-DEV-E`
- issue link: <https://dov-weinstock.sentry.io/issues/7513048876/>
- latest verified event id: `11df1e65f17f4a52bbfd0c16eab28c22`
- durable evidence note: `../../kol-software/plans/KOLBOO_SENTRY_REHEARSAL_EVIDENCE_2026-05-29.md`

What this proves:

- the desktop frontend can emit a real non-production browser smoke event into
  `kolboo-public-dev`
- the smoke tags (`surface=main`, `action=smoke_test`, `smoke_test=true`,
  `smoke_trigger=query-param`) and release metadata are searchable in Sentry
- the browser-side `VITE_SENTRY_*` fallback is sufficient for frontend-only
  verification when the full Tauri runtime is intentionally absent

Known limitation of this evidence path:

- even after short-circuiting the main render path, browser-only `dev:vite`
  verification can still produce some expected Tauri-bridge TypeErrors from
  modules that assume the desktop runtime exists. Treat those as verification
  noise, not launch evidence. The smoke issue above is the durable proof item.

## Verified uploaded-release/source-map artifact proof

Verified on 2026-05-29 via a rebuilt static desktop artifact + manual Sentry
release upload flow:

- project: `kolboo-public-dev`
- release: `kolboo@artifactproof.2026-05-29-c`
- local artifact URL: `http://127.0.0.1:4301/index.html?kolboo_sentry_smoke=1`
- issue: `KOLBOO-PUBLIC-DEV-F`
- issue link: <https://dov-weinstock.sentry.io/issues/7513688933/>
- latest verified event id: `c392b8d3b813484bad9a9882cd8b7529`
- durable evidence note: `../../kol-software/plans/KOLBOO_SENTRY_REHEARSAL_EVIDENCE_2026-05-29.md`
- verified mapped locations:
  - `../../src/lib/telemetry/sentry.ts:230:7`
  - `../../src/lib/telemetry/sentry.ts:218:3`
  - `../../src/main.tsx:8:26`

What this proves:

- the uploaded release `kolboo@artifactproof.2026-05-29-c` received a real
  browser event from the built static bundle, not only the dev-server path
- the uploaded source maps resolve the minified bundle back to readable source
  locations in `src/lib/telemetry/sentry.ts` and `src/main.tsx`
- the desktop frontend release/source-map artifact path is now proven locally
  for the public-dev project

Known limitation of this artifact-proof path:

- browser-only artifact verification still produces some expected Tauri-bridge
  noise (`Cannot read properties of undefined (reading 'invoke')`) because the
  full desktop runtime is absent; treat those as verification noise, not the
  proof item

What this does **not** prove yet:

- final public-prod release-cut evidence tied to the exact production desktop
  delivery path

For the packaged Windows follow-up path, use:

- `docs/Dev Docs/SENTRY_WINDOWS_PACKAGE_REHEARSAL.md`

## Verified packaged Windows delivery proof

Verified on 2026-05-29 in a real packaged Windows Tauri install after patching
`app/src-tauri/tauri.conf.json` so packaged `connect-src` allows Sentry ingest:

- project: `kolboo-public-dev`
- release: `kolboo@packagerehearsal.2026-05-29-e`
- issue: `KOLBOO-PUBLIC-DEV-H`
- issue link: <https://dov-weinstock.sentry.io/issues/7513912680/>
- latest verified event id: `ad3b36c90018461eb6117e75cde83175`
- event link: <https://dov-weinstock.sentry.io/issues/7513912680/events/ad3b36c90018461eb6117e75cde83175/>
- installed executable:
  `C:\Users\Dovie\AppData\Local\Programs\Kolboo-Packagerehearsal-e\Kolboo.exe`
- durable evidence note:
  `../../kol-software/plans/KOLBOO_SENTRY_REHEARSAL_EVIDENCE_2026-05-29.md`
- decisive packaged log proof:
  - `[ui:sentry] initialized surface=main env=preview release=kolboo@packagerehearsal.2026-05-29-e smoke_requested=true`
  - `[ui:sentry] smoke capture surface=main trigger=runtime-env release=kolboo@packagerehearsal.2026-05-29-e`
  - `[ui:sentry] transport send status=200 rate_limits=none retry_after=none`
  - `[ui:sentry] smoke flushed surface=main trigger=runtime-env release=kolboo@packagerehearsal.2026-05-29-e`
  - secondary surfaces `overlay`, `overlay_hover`, and `quick_ask` also logged
    `transport send status=200`

What this proves:

- the real packaged Windows/Tauri shell now delivers frontend Sentry envelopes
  successfully
- the packaged smoke event is also visible upstream in Sentry with the expected
  `release`, `environment=preview`, `surface=main`, and `smoke_trigger=runtime-env`
- the earlier packaged failure (`transport send failed Failed to fetch` on
  release `kolboo@packagerehearsal.2026-05-29-d`) was caused by packaged CSP,
  not by DSN resolution, runtime-config loading, or local capture/flush logic

## Verified GitHub-built Windows bundle proof

Verified on 2026-06-07 using the successful Windows workflow build artifact and
its matching `windows-build-evidence` metadata from run `26787316293`:

- project: `kolboo-public-dev`
- release: `kolboo@0.2.4-dev.80dcfa8`
- workflow run: `26787316293`
- workflow link: <https://github.com/DovieW/kolboo/actions/runs/26787316293>
- evidence artifact: `windows-build-evidence`
- bundle artifact: `kolboo-windows-bundles`
- launch path used for rehearsal:
  `C:\Users\Dovie\AppData\Local\Temp\kolboo-windows-bundles-26787316293\kolboo.exe`
- note: this used the loose bundled exe fallback from the GitHub artifact
  instead of an installed MSI/NSIS path; the installed-path proof remains the
  2026-05-29 packaged rehearsal above
- issue: `KOLBOO-PUBLIC-DEV-F`
- issue link: <https://dov-weinstock.sentry.io/issues/7513688933/>
- latest verified event id: `7d02628843724cf3b0cebee232e1cc9a`
- event link:
  <https://dov-weinstock.sentry.io/issues/7513688933/events/7d02628843724cf3b0cebee232e1cc9a/>
- verified mapped locations:
  - `../../src/lib/telemetry/sentry.ts:399:4`
  - `../../src/lib/telemetry/sentry.ts:383:2`
  - `../../src/main.tsx:8:25`
- decisive local log proof:
  - `Backend Sentry initialized`
  - `[ui:sentry] initialized surface=main env=development release=kolboo@0.2.4-dev.80dcfa8 smoke_requested=true`
  - `[ui:sentry] smoke capture surface=main trigger=runtime-env release=kolboo@0.2.4-dev.80dcfa8`
  - `[ui:sentry] transport send status=200 rate_limits=none retry_after=none`
  - `[ui:sentry] smoke flushed surface=main trigger=runtime-env release=kolboo@0.2.4-dev.80dcfa8`

What this proves:

- the GitHub-produced Windows bundle artifact and the `windows-build-evidence`
  release metadata now line up with a real upstream Sentry event in
  `kolboo-public-dev`
- the public-dev desktop browser/source-map path is no longer only a local
  rebuild proof; a real GitHub workflow artifact now resolves back to readable
  source frames in `src/lib/telemetry/sentry.ts` and `src/main.tsx`
- the remaining desktop Sentry gap is no longer "can GitHub-produced Windows
  artifacts prove the release/source-map path?"; it is only whether we still
  want an explicit public-prod/final-release rehearsal in addition to the
  existing public-dev evidence

## Build-time source maps

The desktop Vite build now wires `@sentry/vite-plugin` for browser-source-map
upload when build-time auth is configured.

Build-time env contract:

- `SENTRY_AUTH_TOKEN` — required to enable upload
- `SENTRY_ORG` — defaults to `dov-weinstock`
- `SENTRY_PROJECT` — optional explicit override; otherwise the Vite build
  derives `kolboo-public-dev` vs `kolboo-public-prod` from
  `TAURI_SENTRY_ENV`
- `SENTRY_RELEASE` — optional explicit override; otherwise the build uses
  `TAURI_SENTRY_RELEASE` and falls back to a deterministic `kolboo@...` value

Behavior:

- without `SENTRY_AUTH_TOKEN`, the plugin stays disabled for local/development
  builds; public tag workflows fail their preflight instead of shipping unreadable
  error reports
- with `SENTRY_AUTH_TOKEN`, the Vite build emits **hidden** source maps,
  uploads them to Sentry, and deletes the generated `.map` files from `dist`
  after upload completes
- the Windows release workflow now computes release metadata and passes the
  matching public dev/prod project + release name into the build so release
  artifacts and uploaded source maps stay aligned
- the Windows release workflow now also uploads a `windows-build-evidence`
  artifact containing the computed Sentry project/release and the uploaded
  bundle artifact names, so shipped-package rehearsal notes can link back to the
  exact browser-source-map release metadata
- the packaged desktop app now also supports a manual rehearsal-only smoke gate
  via `TAURI_SENTRY_SMOKE=1`, which is the supported trigger for proving the
  Windows installer/bundle path in a real Tauri shell

## Project setup guidance (Sentry account)

Current org topology is split by surface family and environment:

- `kolboo-public-dev`
- `kolboo-public-prod`
- `kolboo-private-dev`
- `kolboo-private-prod`

Repo-local CLI defaults in `kolboo/.sentryclirc` point local commands at
`kolboo-public-dev`.

The public project currently uses a React/JavaScript platform choice because the
desktop app's user-facing surfaces are React entrypoints. That platform choice
does **not** prevent the shared DSN from also receiving Tauri backend events; the
DSN routes events to the project, while the selected project platform mainly
drives setup guidance and defaults.

## Release/dist guidance

Current integration sets environment/release through the shared CI configuration
above and the Rust runtime-config command. Source-map debug IDs distinguish
different bundles for the same release; native debug IDs distinguish binaries.
The `dist` convention below remains optional, not a claim that it is emitted.

Recommended pattern:

- release: `kolboo@<version>`
- dist: `<platform>-<arch>-<build_or_sha>`

## Backend next-capture direction

Backend Sentry is now initialized for the Tauri runtime, but the launch-hardening
work should still stay conservative:

- keep DSN-gated initialization (same safety posture as frontend)
- capture reliability failures only (no content telemetry)
- keep strict redaction and whitelist-style metadata
- preserve normal app behavior when Sentry is unavailable

Candidate future backend capture points:

- Tauri command failures with sanitized context
- startup/bootstrap failures
- pipeline/state-transition failures with enum/status metadata only
- panic capture with sanitized payloads

## Non-goals for now

- Session Replay
- Profiling
- Broad performance tracing

These can be evaluated in later phases with explicit privacy and sampling controls.
