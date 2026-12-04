# eudamed2firstbase

Rust GUI + CLI tool that converts EUDAMED medical device data into GS1 firstbase and Swissdamed JSON format. Cross-platform GUI (macOS + Windows + Linux) for one-click download, convert, and push. Distributed via GitHub Releases (macOS DMG, Windows MSIX/ZIP, Linux AppImage/tar.gz), Microsoft Store (auto-publish with DE/EN listings + screenshots), and macOS App Store (sandbox-compatible, iTMSTransporter upload). Also supports CLI with six input modes: GUI (default), download, check, XML, NDJSON, EUDAMED JSON, and XLSX export.

## GUI (recommended)

```bash
cargo run                                     # launch GUI (default when no arguments)
cargo run gui                                 # also launches GUI
./bundle_macos.sh                             # build macOS .app bundle
```

The GUI provides:
- SRN input (multiple SRNs, one per line or space/comma-separated)
- GTIN input (since v1.0.113): paste a GTIN list of any size into the GTIN field — lines, a spreadsheet column, comma or tab separated. It is read at once (every 8-14 digit entry, padded to 14 digits, duplicates dropped, other cells counted as ignored), the field empties again and shows "N GTIN(s) loaded" with a **Clear GTINs** button. 28'000 GTINs paste without slowing the GUI; the list is kept in `gtins_gui.txt` (not in `settings.json`). The pipeline downloads the SRN list first, then the GTIN list as a second pass (as the nightly `check` does); the GTINs use the same lookups as the CLI (SRN-grouped listings, datalake fallback). The repush modes 4-6 stay SRN-only.
- Limit per SRN option
- Push target selector: **GS1 firstbase** or **Swissdamed** (radio buttons)
- Target-specific credentials (collapsible):
  - Firstbase: email, password, provider GLN, publish-to GLN (both GLNs pre-filled from `config.toml` — `7612345000480` / `7612345000527` — so a fresh install can push without knowing them; since v1.0.105)
  - Swissdamed: client ID, client secret, API base URL
- Dry run mode (download & convert only, no push)
- Resizable splitter between settings panel and log panel
- One-click pipeline: Download → Convert → Push (full Firstbase API push in Rust: CreateMany + polling + AddMany, no shell script needed)
- Pre-download version check (compares listing `versionNumber` vs version DB, skips unchanged devices) → Download details (50 parallel, 3 retries) → Download Basic UDI-DI (50 parallel, 3 retries) → Convert to target format (rayon-parallel per-core) → Push with token retry, 429 backoff, and RequestStatus polling
- Download log written to `eudamed_json/log/download.log` (same format as `download.sh`)
- Live progress reporting: listing pages ("page 2/54 — 40 devices so far (of 1074 total)"), per-SRN version classification ("SRN DE-MF-...: 509 devices [12↑ new, 0↑ udi, 0↑ budi, 497 same]"), detail/basic download counters ("detail 10/1074 downloaded"), conversion summary
- Live scrollable log output with file save paths
- Worker thread panic protection: panics in the background pipeline are caught and displayed in the log (not silently lost)
- Persistent settings across restarts (`settings.json`). Since v1.0.105 the file can no longer be lost silently: every field is optional (a `settings.json` written by another build, or one missing a field, no longer resets *all* settings), an unparseable file is kept as `settings.json.corrupt-<ts>` and reported in the log, writes are atomic (temp + rename) and a failed write is logged. Missing push credentials are reported *before* the pipeline starts, naming the field and the settings path.
- Auto-saved logs to `logs/`
- All data stored in `~/eudamed2firstbase/` (Windows: `%USERPROFILE%\eudamed2firstbase\`)
- WhatsApp integration (Baileys): pair this device via native in-GUI QR modal, send any push-log HTML as a document to a group/user JID, session persists across restarts
- **NO_LONGER packaging hierarchy: discontinuedDateTime shape + child-GTIN reject masking** (since v1.0.99/v1.0.100, [#55](https://github.com/zdavatz/eudamed2firstbase/issues/55)): a base unit that is both **NO_LONGER** *and* a **child** in a packaging hierarchy hits a genuine GS1 rule contradiction — `discontinuedDateTime` on every level is rejected by **910.004** (a child cannot be discontinued) + **910.003** (higher level must not post-date the lower), but moving it to the **outermost/despatch level only** (v1.0.99, `transform_detail.rs`) then trips **097.123** ("for discontinued items discontinuedDateTime SHALL be used") on the base-unit child. The correct shape is open with GS1 (the exact failed `CreateMany` payload was sent to GS1 on 06.08.2026 for a TC ticket). Separately, v1.0.100 fixes the **fourth CreateMany masking bug**: a per-item `AttributeException` on a **child** GTIN (e.g. the 097.123 on the base unit while the document's top GTIN is the CASE package) was silently counted ACCEPTED, moved to `processed/`, and AddMany-published — because the accept/reject check keyed only on the document's top-level GTIN. New `doc_all_gtins()` collects every GTIN in a document (top + all nested `CatalogueItemChildItemLink` levels); a document is now rejected if **any** of its GTINs is in `rejected_gtins`. (v1.0.100 also lets `mailto` send a body-only mail with no attachment.)
- **In-app update straight from GitHub** (since v1.0.62): on startup the GUI checks the GitHub Releases API once (background thread, non-blocking) and, when a newer `vX.Y.Z` release exists, shows a blue **"Neue Version verfügbar"** banner. Click **Jetzt aktualisieren** and the app downloads the platform artifact (macOS `.dmg` / Linux `.tar.gz` / Windows `.zip`), verifies it (codesign on macOS), swaps the new binary/bundle in next to the running one via a detached helper script, and relaunches — no terminal, no reinstall. This lets users run the freshest fix **without waiting on Microsoft Store / App Store certification** (which can lag a release by days). When in-app update isn't possible (e.g. `cargo run`, or a target with no published asset) the banner falls back to **Release-Seite öffnen**; **Ausblenden** dismisses it for the session.
- **Environment-segregated push logs** (since v1.0.39): every push is tagged Test or Production in the DB (`push_log.firstbase_env`, `push_session.firstbase_env`), HTML logs land under `log/firstbase_test/` or `log/firstbase_prod/` (never mixed), and each report has a full-width coloured banner — red for PRODUCTION, blue for TEST — showing the API base URL so the environment cannot be missed. Separate "Send latest Prod log" and "Send latest Test log" WhatsApp buttons.
- **"Repush SRN" button** (since v1.0.41): takes the SRN list from the SRN input, looks the UUIDs up in `listing_cache`, restores any matching `<uuid>.json` from `firstbase_json/processed/` back into `firstbase_json/`, then pushes. Bypasses the `udi_versions` unchanged-skip — the right tool when you want to re-send a specific manufacturer's devices to Firstbase. Mirrored as the CLI subcommand `cargo run repush-srn <SRN> [SRN2 …]`.
- **"Reconvert + Repush SRN" button** (since v1.0.44): same as Repush SRN, but first re-runs the converter for the SRN's UUIDs from `eudamed_json/detail/` and writes fresh `firstbase_json/<uuid>.json`. Use this whenever the converter has gained new GS1 fields (e.g. v1.0.43 added `DescriptionShort`) and you want them live in Firstbase without waiting for upstream EUDAMED data to change. CLI equivalent: `cargo run repush-srn --reconvert <SRN>`.
- **"StaleCleaner" button (Mode 6)** (since v1.0.66, [#12](https://github.com/zdavatz/eudamed2firstbase/issues/12)/[#42](https://github.com/zdavatz/eudamed2firstbase/issues/42)): same as Reconvert + Repush SRN, but **first force-refetches detail + Basic UDI-DI fresh from EUDAMED** for the SRN's UUIDs (`force_reload_eudamed()` → `fetch_detail()` + `fetch_basic_udi_di()`, both hardened: 15 s timeout, 4-attempt backoff, parse-before-cache), overwriting any cached `eudamed_json/detail|basic/<uuid>.json` before reconverting. Heals the residual **097.025** on legacy MDDs where a *present-but-incomplete* Basic UDI-DI (e.g. cached before EUDAMED populated `deviceName`) parses fine and so survives the v1.0.65 fetch-on-miss safety net (which only fills genuine *misses*) → empty `globalModelDescription` → 097.025. StaleCleaner refetches both records unconditionally and overwrites the cached file **on success**, so stale, partial, **and** missing caches all get healed in one pass — no terminal needed (matters on Windows). Root cause of Maik's v1.0.65 `5330✓/41✗` run: 41 `DE-MF-000006357` legacy MDDs whose `deviceName` is present in EUDAMED and fetch fine individually, but whose cached basic was stale/missing. CLI equivalent: `cargo run repush-srn --force-reload <SRN>` (implies `--reconvert`).
- **StaleCleaner safety fix + `mode: unknown` fix** (since v1.0.67): the v1.0.66 StaleCleaner **deleted each basic file before refetching** and fired all 5330×2 EUDAMED requests at full width. On Maik's Mode-6 run over `FR-MF-000000602` / `CH-MF-000009933` / `BR-MF-000014512` EUDAMED throttled the burst — only 1112/5330 Basic UDI-DIs returned, the other **4218 had their working basic deleted and never replaced** → `basic_udi=None` → mass `097.025/097.054/097.013/097.094/097.097` → **0 accepted, 969 rejected** (Mode 6 broke three previously-clean SRNs instead of healing them). Fixes: (1) **never delete the basic first** — a failed refetch now keeps the existing (stale-but-usable ≫ absent) file, and a successful one overwrites it as before; (2) **concurrency matched to the proven download path** — force-reload runs in a 50-thread pool, the same width `download.rs` already uses against these EUDAMED endpoints (with the delete-before-refetch removed, a throttled refetch is harmless, so there's no need to go narrower than the tested 50). Also: the run-header `mode:` line showed `unknown` for Modes 5 and 6 (the label table only covered 0–4) — now labelled correctly.
- **Basic-fetch failure diagnostics + 50-thread force-reload** (since v1.0.68): `fetch_basic_udi_di` now reads the HTTP status EUDAMED returns (it always did, behind `http_status_as_error(false)` — we just ignored it) and categorises each failed refetch as `429` (throttled), `404` (no record exists), `5xx/other`, `timeout`, or `empty`. Mode 6 / `repush-srn --force-reload` log a hard breakdown line (`429×N, 404×M, 5xx/other×K, timeout×J, empty×L`) instead of the old "throttling or no record" guess — so the next bulk run states plainly *why* refetches failed. Force-reload also runs at the proven 50-thread width (v1.0.67 shipped a cautious, unmeasured 8).
- **Scoped push for SRN-targeted modes** (since v1.0.69): Mode 4 (Repush SRN), Mode 5 (Reconvert + Repush SRN), Mode 6 (StaleCleaner), and the CLI `repush-srn` now push **only the targeted SRN's UUIDs** — they no longer iterate the entire `firstbase_json/` directory. Previously an SRN-scoped run also re-pushed every other rejected file left in `firstbase_json/`, coupling a one-SRN heal to the whole backlog (a local `repush-srn --force-reload DE-MF-000017808` for 55 devices tried to push **547'561** accumulated files and never finished). `push_to_firstbase()` gained a `uuid_filter` allowlist; SRN modes pass it, Mode 0/1/2/3 + `check` pass `None` (Mode 3 "Repush failed (all)" is *meant* to flush everything). Nothing is deleted — other SRNs' pending files are simply left for their own run.
- **Rate-limited Basic UDI-DI refetch — the real throttling fix** (since v1.0.70, [#12](https://github.com/zdavatz/eudamed2firstbase/issues/12)): Mode 6 / `force_reload_eudamed` got **429×4978 of 5372** in Maik's v1.0.69 run because the EUDAMED **Basic UDI-DI endpoint is rate-limited to ~60 requests per rolling 60-second window** (measured — it answers a 429 with `Retry-After: 60`), while the *detail* endpoint is **not** throttled. At 50 threads the refetch blew that budget in ~1 second, so most stale basics never healed → residual `097.013/097.025/097.054` on 57 devices (`218✓/57✗`). The v1.0.67/68 "match the proven 50-thread download width" reasoning was right for *detail* but wrong for *Basic UDI-DI*. Three changes: (1) `fetch_basic_udi_di` now **honors the 429 `Retry-After` header** (waits the stated 60 s, capped 70 s) instead of a 1–3 s backoff that could never clear the window; (2) the Basic-UDI refetch is split into its own pass that **skips already-complete cached basics** (non-empty `code` + `deviceName`) and refetches only the stale/missing handful **sequentially paced at ≤1 req/s**, far under the budget; (3) detail stays at 50 threads. Live progress is logged (`Basic UDI-DI refetch K/M — N ok, X throttled(429)`). Proven before shipping: a 120-request paced harness across 2+ rate windows hit **0 throttles, 0 failures**, and the 57 devices Maik's run rejected — reconverted from properly-downloaded fresh data — pushed to GS1 TEST **57/57 ACCEPTED, 0 rejected** (the empty-`deviceName`/no-AR `FR-MF-000000602` devices accept too: a globalModelNumber-only element is valid, and 097.054 applies only to non-EU manufacturers). CLI: `repush-srn --force-reload <SRN>`.
- **Rate-limit-resilient download for all modes + download status bar** (since v1.0.71): the shared `download.rs` path (Mode 0 / `download` CLI / `check`) had the same throttling flaw — at 50 threads EUDAMED's listing endpoint returned **49×429** and the listing loop **aborted pagination on the first 429**, truncating big SRNs (Maik's 82-SRN Mode-0 run pulled only **695 of ~21,813** devices; DE-MF-000018836 got 40 of 4795; 28 SRNs got 0). Now a shared `eudamed_get()` helper **honors `Retry-After` and retries the page** instead of breaking, so every SRN paginates to completion; concurrency is paced to the endpoints' real limits (listing 6 / detail 50 / basic 12). Re-run on the same 82 SRNs: **21,813 UUIDs extracted, 0 truncations**. Plus a **live download progress bar** in the GUI (Listings / detail / basic _done_/_total_) so long rate-limited downloads stay transparent. (Heavily-throttled bulk downloads are now *complete* but inherently slow — bounded by EUDAMED's ~60 req/60 s; a proactive rate-limiter for higher throughput is a planned v1.0.72 follow-up.)
- **Proactive shared rate-limiter — steady max-throughput download** (since v1.0.72): v1.0.71's *reactive* retry-on-429 was correct but **crawled at ~12/min** under heavy throttle (threads each sleeping a 60 s `Retry-After` window in lockstep). Measured: EUDAMED's **~60-req/60 s budget is shared across all device endpoints, per IP** (draining detail's 60 then hitting basic → instant 429). v1.0.72 adds a global `RateLimiter` that **proactively paces every request** (~1 req/1.05 s ≈ 57/min, configurable) just under the shared budget, so 429s never happen — measured **steady 57.4/min, 0 throttles** across 2+ windows mixing detail+basic (≈**4.8× faster** than reactive). It's the **maximum a single IP can do**: ~21,800 devices ≈ ~13 h (per-IP, so separate machines can split the SRN list to parallelize). Thread counts are now throughput-irrelevant; the limiter governs the rate.
- **`EUDAMED_RATE_MS` — adjustable request pacing** (09.10.2026): EUDAMED changes its per-IP request budget. In June 2026 about 60 requests per 60 s got through, on 09.10.2026 only about 20 (20 OK, then `429` + `Retry-After: 60`). At the built-in 1050 ms the downloader then runs into the 60 s penalty every round (~15 requests/min). Setting `EUDAMED_RATE_MS=3200` (ms between two requests, shared by listing + detail + Basic UDI-DI, read by `download`, `check` and `deep-scan`; `deep-scan --rate-ms` still wins) stays under the budget (~19/min, no penalty). The built-in default is unchanged. A missing, unparseable or < 50 ms value keeps the default.
- **Fewer EUDAMED requests per night** (09.10.2026): the SRN listing pages with `size=300` instead of `pageSize` (capped at 20) — about 250 instead of 2'200 listing requests for the nightly worklist. The `deep-scan` fetches the Basic UDI-DI **once per Basic UDI-DI record** instead of once per device (devices sharing a record get identical data; the record's ULID comes from the listing and is checked against the fetched body before it is reused) — about a third fewer deep-scan requests.
- **Basic UDI-DI version no longer wiped by the nightly check** (11.10.2026): the EUDAMED listing reports `0` as the Basic UDI-DI version of every device; the check copied that `0` into the version database each night and overwrote the real version stored by the deep-scan. The deep-scan therefore reported almost every device as `baseline-filled` on every pass and could detect a Basic UDI-DI change only through its date. Now only a real version (> 0) is stored, and the deep-scan summary names the parts it filled (`baseline-filled parts: …`).
- **Cached details are used while the public endpoint is blocked** (11.11.2026): with the public endpoint blocked, `run_download` used to keep only devices whose detail was fetched in the same run. A device whose detail was already on disk and whose Basic UDI-DI arrived later was dropped every night. Now only a *changed* device (version bump or datalake row-hash change) needs a detail from the same run; any other device with a valid cached detail and Basic UDI-DI goes on to convert and push (`usable_when_blocked` in `download.rs`).
- **No clinical size value without a unit** (11.11.2026): a clinical size whose EUDAMED unit is a characteristic code (MU137..MU176, e.g. `LARGE`) or unmapped was sent with `measurementUnitCode ""` next to a placeholder value. GS1 rejects that at XSD level (`G361` / `SCHEMA`), which fails the whole CreateMany batch: one device rejected 100. The value and maximum are now left out when there is no unit; the characteristic code stays. Since 21.11.2026 a size whose unit GS1 does not know (MU999 "Other") is also dropped when it is a range (`minimumValue` / `maximumValue`, no `value`): it went out as RANGE without values and was rejected with 097.068 (7 devices, TEST and Production 7/7 accepted after the fix).
- **IVDR package levels with multi-component type** (11.11.2026): GS1 rule 097.122 requires `multiComponentDeviceTypeCode` (KIT or DEVICE) on every IVDR/IVDD trade item, the package levels included. Package levels of IVDR/IVDD devices now take the base unit's code; MDR/MDD output is unchanged.
- **IVDD certificates** (11.11.2026): legacy IVDD certificates (`iv-4`, `iv-excluding-4-6`, …) were not mapped, so IVDD Annex II List A/B devices went out without certificate and GS1 rejected them (097.108). They now map to `IVDD_IV_4`, `IVDD_IV_EX_4_6` and the other IVDD standards, with number, revision and end date.
- **Drop folder for hand-downloaded records** (20.11.2026, `drop_import.sh`, cron every 10 min): put browser-downloaded records into `~/eudamed2firstbase/drop/detail/<uuid>.json` and `drop/basic/<uuid>.json`. A file is taken once it has not changed for 2 minutes; records (non-empty JSON object) move to `import/<date>_drop_detail|basic/`, anything else to `import/<date>_drop_rejected/`. A device with both files is copied into `eudamed_json/detail|basic` (no daily limit unless `MAX_PER_DAY` is set), queued in `log/drop_push_pending.txt` and pushed to GS1 Production right away with `repush-srn --reconvert` (GS1 report included; log `log/drop_push_<time>.log`). Guard: no push while the nightly or another `check` / `deep-scan` / `repush-srn` runs — the queue then waits for the next poll; the push holds the nightly lock, so a nightly starting meanwhile is skipped and caught up the next night. Only devices in `listing_cache` are pushed; the others stay queued until a listing comparison adds them. Which queued devices are in `listing_cache` (and their SRNs) is asked through `handoff --known <uuids.txt>` (prints `uuid<TAB>srn`), so any number of UUIDs works (20.11.2026: 6'752 in 155 SRNs; a shell `sqlite3` argument failed with "Argument list too long"). The poll releases its own lock before pushing, so imports keep running during a push (21.11.2026; during the 4-hour push of 20.11. 1'929 GTIN answers waited); devices queued meanwhile stay queued. The queue is emptied only when the push log has a `Done:` line — `repush-srn` exits 0 even when the push never reached GS1 (21.11.2026: GS1 token 503, the 80-device queue was emptied), and it is kept when GS1 never processed a batch (BATCH_UNCONFIRMED — that push log also has a `Done:` line): the devices accepted in that push leave the queue and the next push waits `PUSH_BACKOFF_HOURS` (default 4, `log/drop_push_backoff_until`). Released UUIDs: `log/drop_released.txt` (a released device is not released again); log: `log/drop_import.log`. **Hand-off bookkeeping in the DB (21.11.2026):** every list written into `log/handoff/` is recorded in `db/version_tracking.db` — `handoff_write` (time, file, entries) and `handoff_item` (per file and entry: first / last time handed out, how often); every file the poll takes from the drop folder goes into `drop_received` (kind detail / basic / listing / gtin, item = UUID / `<SRN>_page<N>` / GTIN, imported or rejected, size, new path; `handoff --received <list>`). The GTIN lookup state lives in `handoff_gtin` (requested / found / not_found); `gtin_urls.txt`, `gtins_found.txt` and `gtins_not_found.txt` are rebuilt from it on every run, so files taken out of `log/handoff/` cost nothing. After detail / Basic UDI-DI files come in, the poll rewrites `uuids.txt` (`handoff --uuids`, only that file), so it lists only what is still missing. A device stays in `uuids.txt` until both records are there; a device whose Basic UDI-DI EUDAMED does not have at all goes into `log/no_basic_uuids.txt`. `handoff srns_sheet.txt` (no flag) writes `uuids.txt` + `urls.txt` and leaves the other files in `log/handoff/` alone (until 21.11.2026 it emptied the folder first and deleted the GTIN lists — the nightly does this on every datalake failure). An entry of `uuids.txt` / `urls.txt` that was handed out is held back for `HANDOFF_RETRY_HOURS` (default 24) before it is written again (21.11.2026: the 21 devices without a Basic UDI-DI went out 8 times in 4 hours, their details came back 3 times, the Basic UDI-DI never); new entries go out at once, `gtin_urls.txt` and the answer lists are always written in full. `repush-srn` exits with code 3 when the push does not reach GS1 (token / 503 / network); on 21.11. two polls emptied their queue after such a failure (4'088 + 80 devices, pushed again later). Listing pages (`<SRN>_page<N>.json`) go into `drop/url_down/`: once unchanged for 2 minutes they move to `import/<date>_drop_listing/` and `handoff srns_sheet.txt --collect <dir>` compares them — pages still missing (against the nightly's `log/handoff/urls.txt` and each SRN's `totalElements`) → `log/handoff/urls.txt` lists only those; listing complete → new devices into `listing_cache`, version bumps / status changes into `log/outdated_uuids.txt`, `log/handoff/uuids.txt` rewritten, `urls.txt` emptied. GTIN lists: `handoff srns_sheet.txt --gtins <file> [--mirror <db>]` puts GTINs already found in an earlier full listing crawl (`mirror` db) into `listing_cache` (so their devices are in `uuids.txt`) and writes the public GTIN lookup URL of every other GTIN to `log/handoff/gtin_urls.txt`. Save each answer as `drop/gtin/<GTIN>.json`; the poll moves it to `import/<date>_drop_gtin/` and runs `handoff --collect-gtins <dir>`: found devices go into `listing_cache` and `uuids.txt`, the GTINs into `log/handoff/gtins_found.txt` or `gtins_not_found.txt`, and both leave `gtin_urls.txt` (EUDAMED's empty `"pageable": "INSTANCE"` answer is no answer and stays).
- **Hand-off lists when the datalake fails** (20.11.2026, `src/handoff.rs`): when a datalake request of a `check` run fails (timeout, 5xx, the 404 of `/udi` since 13.11.), new devices and version bumps cannot be found and the public endpoints answer 429, so the run writes the operator's browser-download lists to `log/handoff/` (every other `check` run rewrites only `uuids.txt`, so records that could not be downloaded — public 429, errors — are always listed): `urls.txt` — the public listing URLs (size=300) of every worklist SRN, `ceil(total/300)` pages from the newest hand-downloaded `totalElements` (`import/*_listing/<SRN>_page0.json`), else from the `listing_cache` count — and `uuids.txt` — known devices without a detail or Basic UDI-DI record (neither in `eudamed_json/` nor in an `import/*_detail|basic` folder) plus `log/outdated_uuids.txt`, minus `log/no_basic_uuids.txt` (one UUID per line, tab + note allowed: devices checked by hand as having no Basic UDI-DI in EUDAMED, so they are not requested every night; the Basic guard still holds them back). With `EUDAMED_HANDOFF_HOST=user@host` (set in the untracked nightly wrapper; never commit the host) the lists are copied there: `/tmp/uuid` and `/tmp/url` are deleted and recreated empty, then `uuids.txt` / `urls.txt` are put into them (ssh/scp with `BatchMode`). A failed upload is logged and the run goes on. `handoff [srns.txt] [--upload]` does the same by hand. 20.11.2026: 274 URLs, 1 UUID (`6e7daa00…`, no Basic UDI-DI in EUDAMED → `log/no_basic_uuids.txt`); the 274 pages came back through `drop/url_down` at 16:50, listing complete (56'106 devices), 0 new, 0 version bumps, 0 status changes, both lists empty. **Step 5** (20.11.2026) now runs locally from the drop folder (see above); the remote collect and the scheduled upload were removed / switched off. Pages still missing (an SRN grew, a page unusable, an SRN without any page) → `/tmp/url` gets only those URLs and `/tmp/uuid` stays as it is. Listing complete → new devices are inserted into `listing_cache` (so the nightly keeps handing them off until their records exist), version bumps and status changes go into `log/outdated_uuids.txt`, `/tmp/uuid` gets every known device without detail / Basic UDI-DI plus the outdated ones, `/tmp/url` is emptied and the folder is marked `.done`. A nightly hand-off closes an unfinished round. Detail / Basic UDI-DI records from `/tmp/detail` / `/tmp/basic` are still picked up by hand.
- **`mark-delivered --uuid-file <f> [--note <text>]` — devices GS1 published by hand** (27.11.2026): records them as ACCEPTED in Production (`push_log`, error code `MANUAL_PUBLISH`, the note as message) and indexes their detail versions in `udi_versions`, so `check` no longer treats them as new. Use it when GS1 published devices manually that our push never saw confirmed (BATCH_UNCONFIRMED, then G485 on every re-push of a NO_LONGER device).
- **`daily-report [--days N]` — the numbers per day** (23.11.2026, `src/daily_report.rs`, read-only, ~4 s; the nightly wrapper prints it at the end of its log): per local day, for the hand-off GTIN list (`handoff_gtin`): GTIN lookups answered "found" (and how many of them had no match before, `handoff_gtin_event`), list devices new in GS1 Production and delivered again; for all devices: new devices in the hand-downloaded listings (`log/unknown_uuids_<day>_*.txt`), EUDAMED changes there (`log/listing_changes_<day>_*.tsv`, version bumps / status changes), devices new in GS1 Production, delivered again ("again" = GS1 had already accepted the device on an earlier day: an EUDAMED update or a correction), rejected, and the totals at the end of the day: GTINs GS1 has accepted and list GTINs in GS1 with the list size in brackets. Package-level GTINs count: 560 GTINs of the hospital list that the GTIN lookup does not find (it only matches a device's primary DI) are in GS1 as packaging levels (23.11.2026).
- **Daily re-check of the no-match GTINs** (21.11.2026, `write_gtin_lists` / `put_list_due` in `src/handoff.rs`, `handoff --gtin-lists`): `log/handoff/gtin_urls.txt` holds every GTIN not answered yet plus, once per `HANDOFF_RETRY_HOURS` (24) after its last hand-out, every `not_found` GTIN, so the lookups are repeated every day and the diff shows. `drop_import.sh` rebuilds the lists on every poll (logs only when `gtin_urls.txt` changed: `GTIN lists: N URL(s) … (M no-match re-check); found after a no match: <day> <count>, …`). A GTIN found after an earlier no match is recorded in `handoff_gtin_event` and counted in the answer line (`… found, X of them no match before`). The operator's tooling writes no file for a no-match; the 10'443 GTINs it had checked twice without a match (20./21.11.) were set to `not_found` by hand. `put_list_due` keeps entries that are still in the file on disk (not taken by the operator's tooling yet) — before, a poll could drop a held-back entry before it was picked up.
- **Control characters in texts become spaces** (21.11.2026, `api_detail::clean_text`, used by every multilingual text and `globalModelDescription`): GS1 converts the JSON to XML, and XML 1.0 does not allow characters below 0x20 except tab, LF, CR. One `\x02` in a German `additionalDescription` (2 devices of IE-MF-000001530) was G361 / SCHEMA and rejected its CreateMany batch of 5 at document level. TEST and Production 5/5 accepted.
- **`listing-compare` — compare hand-downloaded listing pages** (20.11.2026, `src/listing_compare.rs`): while the public listing answers 429 and the datalake `/udi` is down, the operator downloads the listing URLs (`…/devices/udiDiData?page=N&size=300&srn=SRN&iso2Code=en&languageIso2Code=en`) in a browser and saves them as `<SRN>_page<N>.json`. `listing-compare <dir> [--tag <date>]` checks the pages (not JSON / no `content` = unusable), lists the pages `totalElements` still requires (an SRN that grew), and compares the devices with `listing_cache` (detail version from `udi_versions` where indexed): new devices (and how many have a GTIN known under another UUID), version bumps, status changes, and known devices of complete SRNs that are no longer listed. Read-only; writes `log/unknown_uuids_<tag>.txt` (one UUID per line, the list for the detail / Basic UDI-DI download) and `.tsv`, `log/listing_urls_<tag>_missing.txt`, `log/listing_changes_<tag>.tsv`, `log/no_longer_listed_<tag>.tsv`. It does not see Basic-UDI-level changes (certificates, manufacturer data): the listing carries no Basic UDI-DI version. 20.11.2026: 295 pages, 56'152 devices of 123 SRNs, 2'552 new, 0 version bumps, 0 status changes.
- **`outdated` — which devices GS1 has in an older version** (12.11.2026): `outdated [srns.txt] [--gtins] [--threads N]` compares the current datalake rows of the worklist with the stored row hashes and versions — no download, no push — and writes `log/outdated_uuids.txt` (UUIDs) and `log/outdated_uuids.tsv` (uuid, SRN, GTIN, reason `row-hash` / `version`). `--gtins` also looks up the GTIN-worklist devices one by one. A run with failed datalake queries warns and only adds to the existing list. The nightly keeps `log/outdated_uuids.txt` up to date: changed devices it could not refresh are added, refreshed ones removed. `EUDAMED_DATALAKE_URL` points the datalake client at a stand-in `/udi` (used to test `outdated` with a local server). When a Production push accepts a device from that list (e.g. `repush-srn --reconvert --uuid-file log/outdated_uuids.txt` with hand-supplied details), it moves to `log/delivered_outdated_uuids.txt`, and every Production-accepted push records the delivered detail versions in `udi_versions` so the next `check` does not push the devices again (13.11.2026); the next run that sees its changed datalake row stores the new row hash instead of refetching and re-pushing it (12.11.2026: the 133 devices of one manufacturer, 133/133 accepted).
- **GS1 report for TEST pushes** (12.11.2026): `repush-srn` now also mails the GS1 report after a TEST push (subject `TEST — <date> — A / T ACCEPTED`, logs from `log/firstbase_test/`, same recipients). `check` and `deep-scan` still report Production only. `gs1-report --test [--session <id>]` resends a TEST report.
- **v1.0.116 — fixes of 11./12.11.2026 for app users** (12.11.2026): warning and red banner when the EUDAMED datalake API does not answer; IVDD certificates (097.108); `multiComponentDeviceTypeCode` on IVDR/IVDD package levels (097.122); no clinical size value without a unit (G361/SCHEMA, which rejected whole batches); cached details of unchanged devices are used while the public endpoint is blocked.
- **Warning when the datalake API does not answer** (12.11.2026): the first failed datalake request logs `WARNING: EUDAMED datalake API not responding (…)` right away instead of after all retries (~13 min), and the datalake messages now reach the GUI log, not only the terminal. The GUI shows a red banner ("Die EUDAMED Datalake-API antwortet nicht …") until the next run starts. A GUI user saw only `page 0 failed after retries: HTTP 429` and no hint that the datalake fallback had failed too.
- **v1.0.115 — macOS build again** (11.11.2026): same code as v1.0.114, built on GitHub's `macos-15` runner. `macos-14` is no longer supported there, so v1.0.114 had no macOS DMG and no App Store upload.
- **v1.0.114 — fixes since 06.11. for app users** (11.11.2026): the pipeline's closing line counts devices with both files on disk (`157 device(s) found, 0 complete (detail + Basic UDI-DI)`) instead of the listing count as "downloaded" — a run blocked for every record used to report `157 downloaded`. Also in this release: Basic UDI-DI from the datalake for non-sterile MDR Class I / IVDR Class A, the cached listing when no listing source answers and the datalake breaker, datalake row-hash change detection, and the refusal of HTML error pages served with HTTP 200.
- **v1.0.111 — empty listings behind a proxy** (29.10.2026): GS1's v1.0.110 got `0 devices` for CH-MF-000016376 (111 devices) and CH-PR-000058144 (19), while the same request from elsewhere returned them — a cache or proxy on the user's side answered with an empty list. Listing requests now send `Cache-Control: no-cache` / `Pragma: no-cache`; an empty first page is asked again with `pageSize=20` (a different URL) before the SRN counts as empty; and the log gets a network trace of that empty answer (HTTP status, time, `Via` / `X-Cache` / `Age` / `Server` headers, the addresses `ec.europa.eu` resolves to, proxy env vars, start of the body). EUDAMED's own answer carries `server: Europa` and no `Via`/`X-Cache`.
- **v1.0.110 — no more silently truncated SRN listings** (28.10.2026): a listing page whose answer did not parse, had no device list, or came back empty before the last page used to end the SRN's pagination without a message (GS1 UAT, CH-MF-000016376: 60 of 111 devices during an EUDAMED outage). Such a page is now retried (4 attempts, 15 s apart), then logged as `failed after retries`, and an SRN that ends with fewer devices than EUDAMED's `totalElements` logs `WARNING: SRN … incomplete — N of T devices listed`. First release with the October fixes for app users: listing `size=300`, 120 s timeout, `EUDAMED_RATE_MS` pacing, Basic UDI-DI version kept.
- **`repush-srn --uuid-file` path no longer listed as an SRN** (28.10.2026): the positional SRN list skipped flags but not the value after `--uuid-file` / `--file`, so the file path showed up under "SRNs ok" in the GS1 report body. Pushes were not affected.
- **No more silent timeouts on slow EUDAMED answers** (22.10.2026): EUDAMED now takes up to ~40 s for a list page or a GTIN lookup, and the client gave up after 30 s — on 21.10.2026 345 of 391 GTIN lookups failed that way. The request timeout is now 120 s and the listing runs with 12 threads, so slow answers overlap while the shared rate limiter keeps the per-IP pace.
- **Matching an article list against EUDAMED** (09.10.2026): for a plain "which of these GTINs are registered devices?" check use [`cosmon eudamed`](https://github.com/zdavatz/cosmon) — the same `primaryDi` lookup as `download --gtin`, but it only reads the listing (trade name, manufacturer, SRN, risk class, status), writes a resumable CSV and leaves this tool's data directory alone. EUDAMED's request budget is per IP: never run it while the nightly `check` / `deep-scan` is active.
- **CLI push to Production** (since v1.0.73): the `repush-srn` subcommand was hardwired to the Test endpoint. It now reads **`FIRSTBASE_ENV=Production`** (anything else, including unset, stays on Test) and pushes to `https://webapi-firstbase.gs1.ch`; the NO_LONGER + already-ACCEPTED skip ([#10](https://github.com/zdavatz/eudamed2firstbase/issues/10)) is keyed to the chosen environment so Test and Production are tracked separately. The push stays SRN-scoped (only the targeted UUIDs). Supplier/recipient GLNs come from `config.toml` `[provider]` defaults (`7612345000480` → token + `DataSource`; `7612345000527` → `PublishToGln`), overridable via `FIRSTBASE_PUBLISH_GLN`. Enables unattended bulk prod pushes (e.g. a 97-SRN customer worklist) without the GUI.
- **Download by GTIN** (since v1.0.74): `download --gtin <GTIN…>` / `--gtin-file <file>` fetches specific devices directly by their UDI-DI primary code, bypassing SRN enumeration. EUDAMED's listing endpoint filters on `primaryDi=<GTIN>` (the *only* parameter that filters — `udiDi`/`code`/`deviceIdentifier`/… are silently ignored and return the full 2.6M-device set), yielding the device's `uuid` (plus its real `manufacturerSrn`, written to `listing_cache` so it can still be pushed by SRN later); the same detail + Basic-UDI fetch, version indexing, and convert then run unchanged. A GTIN with no EUDAMED device is logged (`no device in EUDAMED`) and skipped. Same shared `RateLimiter` (one `primaryDi` request per GTIN, then detail+basic). Also fixed: the `download --convert` step now runs from `app_data_dir()` so the input detail dir, output `firstbase_json/`, DB, and Basic-UDI cache all resolve where `download` actually wrote them (previously it read a cwd-relative `eudamed_json/` that only existed if you ran from the data dir).
- **Basic guard** (05.11.2026; GUI pushes too since v1.0.112): `check`, `deep-scan`, `repush-srn` and the GUI push modes push no device whose Basic UDI-DI file is missing (e.g. its fetch hit EUDAMED's 429). Such a device would go out with defaults (risk class EU_CLASS_I, no model number, no authorised representative) and be rejected by GS1. It is held back with the log line `Basic guard: holding back N device(s) without a Basic UDI-DI file (retried next run): …`; the next `check` re-downloads it because its cache is incomplete, and pushes it then.
- **Listing source: EUDAMED datalake API** (05.11.2026; automatic since v1.0.112): when the public listing answers with EUDAMED's block (429 with the notice to use the M2M API), the run switches to the datalake by itself (log: `Listing source: public EUDAMED listing blocked … switching to the EUDAMED datalake API`) — also in the GUI. `EUDAMED_LISTING_SOURCE=datalake` forces it, `=public` disables it. The SRN listings (`MF_SRN` filter) and GTIN lookups (`PRIMARY_DI` filter) go to the official EUDAMED Public API of the SANTE datalake, `https://api.datalake.sante.service.ec.europa.eu/eudamed/udi?format=json&api-version=v1.0&…` (no key; 1'000 rows per page, followed via `nextLink`; `DEVICE_STATUS_TYPE_ID` / `RISK_CLASS_ID` are mapped to the refdata codes stored in `listing_cache`). The rows written are the same as from the public listing (live test: 113 devices, identical uuid / SRN / GTIN / risk class / status / version; no foreign devices added). The datalake record is reduced, so detail and Basic UDI-DI are still downloaded from the public endpoints. A datalake error, or an SRN without devices there (e.g. a PR SRN), falls back to the public listing. Background: since 05.11.2026 ~12:00 CET the public endpoints answer automated clients with 429 and point to this API.
- **Circuit breaker for the public EUDAMED endpoints** (05.11.2026): after 10 requests in a row that end in 429 (after their Retry-After rounds), all further public requests of the run fail at once, and changed devices whose detail could not be fetched in this run are neither indexed, converted nor pushed — the next run retries them. Log lines: `EUDAMED public endpoint blocked: …` and `WARNING: EUDAMED public endpoint blocked (429) — N of M changed device(s) could not be downloaded`.
- **HTML error pages with HTTP 200 are refused** (07.11.2026): EUDAMED answered 3'728 detail/Basic UDI-DI requests with 2xx and its "Server temporarily unavailable" HTML page; they were saved as `<uuid>.json`, counted as cached and converted to nothing (`Converted 0`). A device-record answer that is not a JSON object is now retried, never stored, and counts toward the circuit breaker like a 429. A cached file that is empty or does not start with `{` counts as missing and is fetched again (`cached_record_ok`). The convert step logs `WARNING: N detail file(s) could not be parsed` instead of skipping them silently.
- **Basic UDI-DI from the datalake for devices without certificates** (07.11.2026): for non-sterile, non-SPP MDR Class I and IVDR Class A devices, the Basic UDI-DI record is built from the datalake row the run already read for the listing (`basic_from_row` in `src/datalake.rs`) and written to `eudamed_json/basic/` with `"source": "datalake"`; only the detail is fetched from the public endpoint. All other devices keep the public Basic UDI-DI request. Basis: of 52'851 cached public records, 0 of 18'305 non-sterile MDR Class I devices carry a certificate (sterile ones do: 32 of 1'358), and 38 of 38 sample devices converted to identical GS1 output with either source. Log line: `Basic UDI-DI: N taken from the datalake`. Extending it to MDR Class IIa was checked on 08.11.2026 and rejected: 2'114 of 10'666 cached MDR IIa Basic UDI-DI records carry a certificate (in `deviceCertificateInfoListForDisplay`, non-sterile devices included). `EUDAMED_BASIC_SOURCE=public` disables it. The datalake record has no version numbers and no `lastUpdated` (`effectiveDateTime` falls back to the detail date).
- **swissdamed does not fill the certificate gap** (08.11.2026): only 1'288 of 12'249 swissdamed detail records carry certificate data (the rest link to EUDAMED), and 1'119 of those already have the same certificates in the cached public Basic UDI-DI; the gain would be 155 devices without a cached Basic UDI-DI. Certificates therefore stay on the public EUDAMED Basic UDI-DI endpoint.
- **AccessGUDID (FDA) does not fill it either** (08.11.2026): 26'554 of our 55'537 GTINs are in the FDA's GUDID (sizes for 15'659, storage conditions for 6'572, package DIs for 3'678), but GUDID holds US data only — no EU certificates, EU risk class, market countries or EMDN.
- **EUDAMED will not extend the public API** (support answer of 09.11.2026): M2M access is only for registered actors (their own devices), competent authorities and notified bodies. The detail fields therefore remain available only through the public endpoints. The public API has exactly three endpoints (`/udi`, `/actors`, `/reference`); there is no certificates, market or package endpoint.
- **EUDAMED confirmed it in writing** (10.11.2026): the detail data has no API for anyone who is not a registered actor, and the 429 for automated requests on the public website is "the expected behaviour and cannot be adapted". The route they name is M2M access granted by the manufacturers (their whole data as XML; 200 requests per rolling 24 h per actor, 300 results per request).
- **Escalation** (11.11.2026): EUDAMED support handed the request to its "specialised team" (no answer yet), and ywesee filed a complaint with the European Ombudsman against the European Commission: the data that MDR Art. 28(3) and 56(5) make public (certificates, market information, package quantities) can only be read device by device. The complaint asks for these datasets in the EUDAMED data API or a full download as the FDA provides for GUDID, an authorised rate-limited route until then, and published terms of use. The same day a new support request asked where EUDAMED's terms of use restrict automated access (none are published), and a letter with the whole case went to DG SANTE's medical devices unit (Unit D3, the EUDAMED controller per its privacy statement). EUDAMED closed the terms-of-use request with a pointer to the existing Public API, without answering where the terms are, the legal basis or the rate limits; the resolution was rejected the same day.
- **The public block is an allowance, not a rate limit** (measured 10.11.2026): at one request every 30 s the download got 20 details and then ten 429s in a row — the same 20 the nightly gets at full speed. Slower pacing does not help.
- **A night without a listing source still retries the pending devices** (10.11.2026): when the datalake does not answer (504 all day on 10.11.) and the public listing is blocked, the SRN listings and GTIN lookups are read from the devices known from earlier runs (`… devices from the cached listing`). After 5 failed datalake requests in a row the datalake is not asked again in that run. New changes are not detected in such a run.
- **Change detection by datalake row hash** (07.11.2026): every datalake `/udi` row gets a SHA-256 fingerprint over its content fields (`row_hash`, without `ID` / `VERSION_NUMBER` / `LATEST_VERSION`), stored per device in `datalake_row_hash` in the version DB. First sight = baseline. A different hash with an unchanged version marks the device as changed: detail (and Basic UDI-DI, from the datalake where eligible) are fetched again, converted and pushed. The new hash is stored only after the new detail arrived, so a failed refetch is detected again next run. More than `EUDAMED_HASH_CHANGE_MAX` (default 1'500) hash changes in one run are ignored with a WARNING (likely a datalake format change). Log lines: `Datalake row hash: N device(s) changed without a version bump`, `… N of M changed device(s) refreshed`. Same fix for version bumps: a changed device whose files are cached is now refetched (`parallel_fetch` `force` set); before, the cached file was kept. Certificates, market countries and package quantities are not in the datalake row; those changes still need `deep-scan`. The table is also created by the raw listing connections (`ensure_listing_cache`): on the first night (08.11.2026) the SRN pass stored no hashes because it ran before any `open_db`, so its baseline comes one night later.
- **deep-scan skips the public Basic UDI-DI where the datalake covers it** (07.11.2026): a device with a stored datalake row hash whose cached records show no certificate is possible (MDR Class I or IVDR Class A, detail `sterile` false, not SPP, no certificate in the cached Basic UDI-DI — `basic_covered_by_datalake`) gets only its detail fetched; the cached Basic UDI-DI stands in and the stored Basic UDI-DI / manufacturer / AR / certificate versions are kept. Applies to 18'331 of 52'851 cached devices (34.7 %), but deep-scan already fetches each Basic UDI-DI record once for all its devices, and only 1'061 of the 17'025 records (6.2 %) consist entirely of such devices: about 150 fewer requests per slice, ~8 minutes per night. Log line: `Basic UDI-DI: N device(s) covered by the datalake row hash … public request skipped`. 34.6 % of all cached devices carry a certificate.
- **Known GTINs are read from their SRN listing** (04.11.2026): a GTIN resolved once has its device and manufacturer SRN in `listing_cache`. The GTIN pass groups such GTINs by SRN and reads the SRN listing (300 devices per request; only the worklist devices are kept, matched by known uuid or `primaryDi`) when that listing has no more pages than the SRN has worklist GTINs; otherwise it stays with one `primaryDi` request per GTIN. Page counts per SRN are stored in `srn_listing_size`; an SRN of unknown size is probed and dropped after page 0 when it is longer. New GTINs and GTINs not found in their listing stay single lookups. The log shows `GTIN plan: X GTIN(s) via Y SRN listing(s) (~Z pages), W single lookup(s)`. For a 12'762-GTIN hospital list this means ~1'380 instead of ~12'900 requests per night (~1.2 h instead of ~11 h at 19 req/min).
- **Version line on every pipeline start** (since v1.0.41): the first log line of each run prints `eudamed2firstbase v<version> — mode: <name>` (GUI modes 0–6, CLI subcommand name) so remote users can confirm which binary is running.
- **`DescriptionShort` mapped from EUDAMED Trade Name** (since v1.0.43): the Trade Name (FLD-UDID-176) is now emitted twice in the `TradeItemDescriptionInformation` block — once into `TradeItemDescription` (TC ID 3318, full text) and once into `DescriptionShort` (TC ID 3297, truncated to 40 characters with char-aware UTF-8 cut). `DescriptionShort` is the field Firstbase renders in the item-list overview, so devices are now identifiable in the Catalogue browser without opening each item. All four converter paths (XML, API listing, API detail, EUDAMED JSON) emit both fields with matching language codes.
- **`ContactTypeCode` derived from SRN role** (since v1.0.45, [#30](https://github.com/zdavatz/eudamed2firstbase/issues/30)): `EMA` vs `EPP` is now bound to the SRN prefix (`-MF-` → `EMA`, `-PR-` → `EPP`) instead of the device's `multiComponent.criterion`. Fixes ≈84 records where a `-MF-` Manufacturer had registered an SPP device in EUDAMED — the converter previously emitted `EPP` + `-MF-` SRN, a 097.026 mismatch. Affected SRNs include `FR-MF-000026140`, `CZ-MF-000040871`, `CH-MF-000014141`. Run **Reconvert + Repush SRN** for these once on v1.0.45+ to overwrite the existing records in Firstbase.
- **SPP detection bound to `multiComponent.criterion`** (since v1.0.46, [#31](https://github.com/zdavatz/eudamed2firstbase/issues/31)): real System-or-Procedure-Pack (MDR Art. 22(1)/(3)) is now distinguished from MDR devices that just have a multi-component shape (MDR Art. 22(4), *"Procedure pack which is a device in itself"*, FLD-UDID-12). Discriminator is `criterion` (`SPP` vs `STANDARD`), not the `code` suffix — the previous code-suffix match wrongly classified ~600 MF-Actor devices (across 18 SRNs incl. `US-MF-000004112`, `NL-MF-000017126`, `CN-MF-000019124`, `CZ-MF-000040871`, …) as SPP. They now emit `multiComponentDeviceTypeCode=PROCEDURE_PACK` instead of `systemOrProcedurePackTypeCode`, with full healthcare-module booleans and EU sales markets. **Workflow to refresh existing records:** run **Download → Convert → Push** (Mode 0) for the affected SRNs — Mode 5 alone is not enough when `eudamed_json/detail/<uuid>.json` is missing on disk (the GUI now warns when that happens).
- **Mode 5 warns when reconvert misses UUIDs** (since v1.0.46): "Reconvert + Repush SRN" logs how many UUIDs lack `eudamed_json/detail/<uuid>.json` and therefore fall back to the pre-fix `firstbase_json/processed/` content. If you see this warning, run **Download** first so reconvert can pick up the freshest converter logic.
- **Mode numbers in button labels** (since v1.0.47): every action button is now prefixed with its `pipeline_mode` integer (`0: DL+Push …`, `1: Convert & Push (all)`, `2: Convert & Push SRNs`, `3: Repush failed`, `4: Repush SRN`, `5: Reconvert + Repush SRN`, `6: StaleCleaner`) so the mode being executed matches what shows up in the log line `eudamed2firstbase v<version> — mode: <name>`.
- **`ContactTypeCode` driven by SPP+MDR, not by SRN prefix** (since v1.0.48, [#33](https://github.com/zdavatz/eudamed2firstbase/issues/33)): replaces v1.0.45's SRN-prefix heuristic with the actual GS1 rule predicates. `EMA` vs `EPP` is now derived from `is_system_or_pack && is_mdr` — directly from the three rules **097.016** (SPP+MDR ⇒ EPP+SRN), **097.049** (EMA + any reg ⇒ no `systemOrProcedurePackTypeCode`), **097.056** (EPP ⇒ MDR+EU). `is_system_or_pack` itself is now also gated on `is_mdr` (criterion=SPP under IVDR/legacy is treated as data-quality issue and reverts to non-SPP behavior). Implication: an MF-actor that registered an SPP-MDR device in EUDAMED now correctly gets `EPP` + their MF-SRN; PR-actor with a non-SPP device gets `EMA`. Fixes Maik's 2026-05-03 push of 18 MF-SRNs which returned **1208× 097.049**, **928× 097.016**, **70× 097.056** across the same ~302 devices — all addressed in one shot. Run **Reconvert + Repush SRN** for those SRNs on v1.0.48+ to overwrite the existing rejected records.
- **G541 fixed for `spp-system` SPP devices** (since v1.0.49, [#34](https://github.com/zdavatz/eudamed2firstbase/issues/34)): `multi_component_to_gs1` now maps `refdata.multi-component.spp-system` → `SYSTEM` (it was previously falling through to the wildcard arm and emitting `DEVICE`, which is invalid for `systemOrProcedurePackTypeCode` per the GS1 code list). All 49 G541-rejected devices in Maik's 2026-05-03 push had the same multiComponent code; verified 100% via live EUDAMED API. The two target attributes accept different value sets — `MultiComponentDeviceTypeCode` allows DEVICE/PROCEDURE_PACK/SYSTEM/KIT, `SystemOrProcedurePackTypeCode` allows only PROCEDURE_PACK/SYSTEM.
- **Full ISO 3166-1 country list** (since v1.0.49, [#35](https://github.com/zdavatz/eudamed2firstbase/issues/35)): `country_alpha2_to_numeric` now covers all 250 ISO 3166-1 country codes from the GS1 UDI Connector Profile Apr 2026 V1.1 sheet, up from 48. The previous 48-entry table had a passthrough fallback that emitted the alpha-2 string itself (e.g. `"HK"` instead of `"344"`) which GS1 rejected with G541 on contact addresses. Special cases: `XI` (Northern Ireland) maps to literal `"XI"` per GS1's post-Brexit convention (not numeric `826`); `GB` is aliased to `826` because EUDAMED uses ISO `GB` while the sheet uses non-standard `UK`. `GB` remains filtered from market sales conditions via `is_valid_gdsn_market_country`; **`XI` is emitted since v1.0.106** — the GS1 UDI Connector Profile Apr 2026 V1.1 (`UDID_CodeLists` row 9110) lists `XI` as a valid `salesConditionTargetMarketCountry/countryCode`, so the post-Brexit skip (G541 in early 2026) had become stale and silently dropped Northern Ireland from every device's market list (Maik, 24.09.2026, GTIN 04049154166558; a GS1-side migration failed on the missing market). Proven on GS1 TEST (1/1 accepted with `XI`); 21'289 Production devices (44 SRNs) carried XI in EUDAMED and were re-pushed on 24.09.2026 (21'230 accepted, 10 G485 on NO_LONGER devices whose `discontinuedDateTime` is protected, #10). **v1.0.107:** the push-time `lastChangeDateTime` re-stamp now covers every packaging level — a re-push without `--reconvert` had G488-rejected packaged base units because only the top-level TradeItem was re-stamped. **v1.0.108 — rolling `deep-scan`:** the nightly `check` only sees UDI-DI version bumps (the EUDAMED listing exposes no other version number: `basicUdiDataVersionNumber` is always 0, `lastUpdateDate` always null), so changes to only the Basic UDI-DI, market info, manufacturer/AR, certificates, packages or product designer were never pushed (HumanOptics DE-MF-000017892, 24.09.2026: 2 of 9 migration updates missed). `deep-scan` re-fetches detail + Basic UDI-DI for one of 7 stable slices of the worklist per night (~5'700 devices, ~3.5 h at EUDAMED's 57 req/min), compares every version part and pushes the changed devices — worst-case latency 7 nights instead of never. Also: a same-regulation GTIN-dedup tie now keeps the twin with the later `EffectiveDateTime` instead of the first-seen one. **v1.0.109:** `deep-scan` now separates a *baseline* (a part our DB never recorded, or recorded as version 0) from a real change; v1.0.108 counted the baseline as a change and pushed ~6'000 unchanged devices per night (27./28.09.2026), which stalled the GS1 queue. Baseline devices are only recorded, not pushed. The resulting backlog of 4'425 genuinely newer devices is delivered at 1'500 per night. The drip pauses while `~/eudamed2firstbase/log/DRIP_PAUSED` exists (set 29.09.2026 while GS1's queue was blocked); delete it to resume.
- **Package-level status propagation** (since v1.0.49, [#36](https://github.com/zdavatz/eudamed2firstbase/issues/36) / BR-UDID-073): CASE / PACK_OR_INNER_PACK levels now inherit `eu_status` and `discontinuedDateTime` from the base unit instead of hardcoding `eu_status="ON_MARKET"` + `discontinued=None`. Fixes the trio G910.004 (child discontinued without discontinued parent), G910.005 (related discontinued-date rule) and 097.040 (parent/child status mismatch) for 21 devices in Maik's 2026-05-03 push. EUDAMED's BR-UDID-073 already documented this status-propagation gap on the EUDAMED side; we used to mirror the gap by always claiming `ON_MARKET` on packages.
- **Disjoint SPP vs MultiComponent code lists** (since v1.0.50, [#37](https://github.com/zdavatz/eudamed2firstbase/issues/37)): the GDSN code list for `SystemOrProcedurePackTypeCode` (PROCEDURE_PACK/SYSTEM only) is a strict subset of the one for `MultiComponentDeviceTypeCode` (DEVICE/PROCEDURE_PACK/SYSTEM/KIT). v1.0.49's single mapping function still let DEVICE leak into the SPP attribute via the `unwrap_or("DEVICE")` default — Maik's 2026-05-03 follow-up flagged the residual mix. Split into `multi_component_to_gs1` (non-SPP path, defaults DEVICE) and `spp_type_to_gs1` (SPP path, defaults PROCEDURE_PACK + warning) so the two code lists can never get crossed. `BasicUdiDiData::multi_component_raw_code()` lets the caller pick the right function per branch.
- **`isDeviceExemptFromImplantObligations` from EUDAMED `sutures` field** (since v1.0.50, [#38](https://github.com/zdavatz/eudamed2firstbase/issues/38)): we now read the EUDAMED `sutures` boolean (FLD-UDID-265, "Is it Device a suture, staple, dental filling, dental brace, tooth crown, screw, wedge, plate, wire, pin, clip or connector?") instead of hardcoding `false` for all IIB-implantable devices. These are MDR Art. 18(3) exempt categories — the implant-card obligation (and its associated certificate requirement) doesn't apply to them. Live-verified against EUDAMED API: all 44 sampled UUIDs (of 173 097.041-rejected devices in Maik's 2026-05-03 push) have `sutures=true` (NovaSpine cervical plates, falling under "plates" and "screws"). Setting the flag correctly should eliminate all 173 097.041 rejections in one shot.
- **BMS 3.1.35 codes adopted: `ClinicalSizeCharacteristicsCode` (MU-based), `CST45→COLOUR`, `CST56→BODY_WEIGHT_KG`** (since v1.0.51 / fixed in v1.0.52, [#39](https://github.com/zdavatz/eudamed2firstbase/issues/39)): GS1 has whitelisted the BMS 3.1.35 code values in firstbase test. Three concrete improvements: (a) two clinicalSizeTypeCode workarounds become direct mappings — `CST45` no longer maps to the generic `DEVICE_SIZE_TEXT_SPECIFY` but to its proper `COLOUR` code, `CST56` no longer maps to generic `WEIGHT` but to `BODY_WEIGHT_KG`. (b) New `ClinicalSizeCharacteristicsCode` attribute is now emitted (per FLD-UDID-195 path). The data source is the EUDAMED `clinicalSize.metricOfMeasurement.code` slot — the same field used for measurement units (MU01..MU136), but EUDAMED reuses MU137..MU176 for shape/orientation/size descriptors that GS1 separates into the new attribute. 35 allowed code values mapped via `mu_code_to_characteristic_code` (`MU137=PASSIVE`, `MU138=ACTIVE`, ..., `MU176=STANDARD`). When the MU code is in the characteristic range, the converter routes it to `ClinicalSizeCharacteristicsCode` and skips the value+unit slot (no numeric value present in this case). A characteristic-only size marked `RANGE` in EUDAMED goes out as `VALUE` without values (18.11.2026): 097.068 requires value + maximum for RANGE, but a characteristic has no unit and needle gauge has no GS1 unit at all (US-MF-000029814: needle gauge 23–27 with MU140 ANGLED, 10 devices, TEST and Production 10/10 accepted; the same shape with VALUE was already accepted on 8 other devices). v1.0.51 initially read this from `clinicalSize.text` (free-text fallback) — Maik 2026-05-03 22:00 corrected: the actual source is the MU code in the UOM slot. The remaining BMS 3.1.35 items (ophthalmic SpecialDeviceTypeCode contact-lens/spectacles values, PPN identifier handling) are not actionable on our side: contact lenses require Master UDI which firstbase doesn't yet support, and PPN is a non-GS1 identifier already correctly placed in AdditionalTradeItemIdentification (not in Gtin).
- **Skip NO_LONGER + already-ACCEPTED in repush** (since v1.0.53, [#10](https://github.com/zdavatz/eudamed2firstbase/issues/10) short-term mitigation): re-pushing a `NO_LONGER_ON_THE_MARKET` device after it's been ACCEPTED once hits **G485** (`discontinuedDateTime must only be updated with documentCommand of 'CORRECT'`) — the field becomes protected after first ACCEPTED. Maik's v1.0.48 push 2026-05-03 22:59 had 26 G485 / 13 devices for exactly this reason. Mode 4 (Repush SRN), Mode 5 (Reconvert + Repush SRN), and the CLI `repush-srn` subcommand now query `push_log` and skip UUIDs that are NO_LONGER in `listing_cache` AND already have an ACCEPTED entry for the active environment (Test vs Production tracked separately). Terminal lifecycle, no new content to deliver. Filter is env-aware and silently no-ops on legacy DBs without the `firstbase_env` column. Long-term solution — `DocumentCommand: "CORRECT"` for protected-field updates — tracked separately in [#40](https://github.com/zdavatz/eudamed2firstbase/issues/40).
- **Self-healing push: repair stale `globalModelInformation` at the choke-point** (since v1.0.61): the push reads **every** file in `firstbase_json/`, but the convert step hash-skips any device whose EUDAMED detail JSON is unchanged — so a device first converted by a pre-v1.0.59 build keeps its old **description-only `globalModelInformation`** output indefinitely (the hash match means it is never rewritten, even after the converter is fixed). One such stale file fails its whole 100-item CreateMany batch with **G361 + SCHEMA**. This is exactly what broke Maik's 2026-06-10 **v1.0.60 Mode-0** run on `DE-MF-000017892` + `DE-MF-000006357`: 8 unchanged legacy devices still carried stale v1.0.58 output, so both batches were document-level rejected and **0 of 180** landed (the v1.0.60 honest-reporting fix correctly surfaced it instead of falsely claiming success). The new `sanitize_global_model_info()` normalizes each document as it is loaded for push — any `GlobalModelInformation` entry without a non-empty `GlobalModelNumber` is dropped, the repaired JSON is written back to disk so it never fails again, and a `Repaired N stale file(s)` line is logged. Defense-in-depth at the exact failure point: it heals stale files of **any** SRN or origin without needing a full `regenerate` or Mode-5 reconvert first.
- **Honest CreateMany batch-failure reporting — stop masking document-level rejections as "accepted"** (since v1.0.60): a device's accepted/rejected status is driven by the set of rejected GTINs, which was only ever populated from per-item `AttributeException` errors (each carrying a `Gtin`). A CreateMany batch that fails at the **document/XSD level** returns its errors as a direct `GS1Response[].GS1Exception[].GS1Error[]` array (e.g. **G361** *"General XSD failure - not well formed"* + **SCHEMA**) with **no per-item GTIN** — the old parser captured none of these, so the batch logged *"Failed (0 accepted, 0 errors)"* and then **every item in it was silently counted as accepted and moved to `processed/`**. Since `CreateMany` submits up to 100 items as one document, a single invalid item (the v1.0.58 legacy-MDD `globalModelDescription` schema error) masked a whole-batch rejection as `446 accepted, 0 rejected`. Now the direct `GS1Exception[].GS1Error[]` array is parsed; when present the **entire batch** is marked rejected — its files are kept in `firstbase_json/` for retry (not moved to `processed/`), it is not published via `AddMany`, and each document-level error is attributed to every item in `push_log`/`push_error`. Per-item validation rejects (097.xxx) are unaffected and still reject only the offending device.
- **Drop the whole `globalModelInformation` element when there is no valid GMN — fixes v1.0.58 legacy-MDD mass-rejection** (since v1.0.59, [#42](https://github.com/zdavatz/eudamed2firstbase/issues/42)): v1.0.58 correctly stopped emitting an invalid `globalModelNumber` for legacy MDD/AIMDD/IVDD (their `B-<GTIN>` Basic UDI-DI is not a GMN, 097.116), but it still emitted `globalModelDescription` **inside an otherwise-empty `globalModelInformation`**. The GDSN XSD requires `globalModelNumber` in that element, so a description-only `globalModelInformation` fails validation with **G361** (*"General XSD failure - not well formed"*) **+ SCHEMA** (*"The element 'globalModelInformation' has invalid child element 'globalModelDescription'. List of possible elements expected: 'globalModelNumber'."*). Because `CreateMany` submits up to 100 items as a single document, **one bad legacy device fails the entire batch** — this is why Maik's 2026-06-10 Mode-5 repush of `DE-MF-000017892` landed only 49 of 143 devices (every batch containing a legacy device was rejected at XSD level). The fix drops the **whole** element (description included) whenever the code is not a valid GMN. To keep **097.025** satisfied (it needs `MODEL_NUMBER` **or** `globalModelDescription`, and the description is now unavailable), a non-GMN device with no `deviceModel` falls back to emitting its `deviceName` (FLD-UDID-22) as `MODEL_NUMBER`. Net effect vs v1.0.57: same devices land, but now without the 097.116 invalid-GMN error **and** without the XSD failure. Run **Mode 0 → Mode 5** on affected SRNs (the missing detail JSONs also need a fresh Download first).
- **`InformationProviderName` set to "EUDAMED Public Importer"** (since v1.0.56): the default `party_name` under `[provider]` (used together with GLN `7612345000480`) is now `"EUDAMED Public Importer"` — was `"EUDAMED Public Download Importing"` before. Affects the embedded `DEFAULT_CONFIG` fallback in `config.rs` plus `config.sample.toml`. Existing user-side `config.toml` files keep their value; update manually if you want the new name.
- **Drop GTIN-fallback in `globalModelDescription`** (since v1.0.55): when EUDAMED `deviceName` (FLD-UDID-22) is null, the v1.0.54 fallback used to fill `globalModelDescription` with the primary DI code (i.e. the GTIN itself) so 097.025 wouldn't fire. That made the description semantically meaningless (a number where a human-readable name belongs). 097.025 is actually an **OR**-rule — it accepts either `globalModelDescription` (lang=`en`) **or** an `additionalTradeItemIdentificationTypeCode=MODEL_NUMBER`, and the latter is already emitted from BUDI `deviceModel` (FLD-UDID-20) whenever EUDAMED carries it. With the fallback gone, an empty EUDAMED `deviceName` now correctly produces no `GlobalModelDescription` element at all (serde `skip_serializing_if = "Vec::is_empty"` already drops it). FLD-UDID-20/22 are both conditionally-mandatory on the EUDAMED side; we mirror that instead of forging surrogate values.
- **Legacy `globalModelNumber` + `globalModelDescription` emitted for MDD/AIMDD/IVDD** (since v1.0.54, [#29](https://github.com/zdavatz/eudamed2firstbase/issues/29)): GS1 has narrowed rule **097.116** (Prüfzifferprüfung) to MDR/IVDR-only, so legacy devices can now carry the Basic UDI-DI code (a.k.a. EUDAMED B-GTIN) as `globalModelNumber` and the EUDAMED `deviceName` (FLD-UDID-22) as `globalModelDescription` — the same path MDR/IVDR records have been on since the start. The `if is_legacy { Vec::new() }` strip in `transform_detail.rs` drops out, and the legacy-only `MODEL_NUMBER` fallback that used to back-fill the Basic UDI-DI code into `additionalTradeItemIdentification` is removed (it would now duplicate `globalModelNumber`). `deviceModel` (FLD-UDID-20) still flows to `MODEL_NUMBER` when EUDAMED actually carries it. Run **Mode 0 → Mode 5** on the affected legacy SRNs to land the new fields in firstbase.
- **Cleanup workflow after a converter fix:** when a release like v1.0.50 (`isDeviceExemptFromImplantObligations`, [#38](https://github.com/zdavatz/eudamed2firstbase/issues/38)) or v1.0.52 (`ClinicalSizeCharacteristicsCode`, [#39](https://github.com/zdavatz/eudamed2firstbase/issues/39)) changes mapping logic without an EUDAMED `versionNumber` bump, the affected records in Firstbase keep the pre-fix payload until you actively repush them. Mode 0 alone won't fix this — its convert step uses the `udi_versions` hash check and skips unchanged devices. The right pattern is **Mode 0 first, then Mode 5**: Mode 0 refreshes EUDAMED detail + BUDI cache (so `sutures`-bumps and similar BUDI fixes land), then Mode 5 forces reconvert through the latest converter logic and pushes regardless of version. Combine the affected SRN list from your data analysis (e.g. all `class-iib` + `implantable=true` BUDI files for #38, or all UUIDs whose `clinicalSize.metricOfMeasurement.code` falls in MU137..MU176 for #39) into one repush — v1.0.53 transparently skips any NO_LONGER+ACCEPTED records so you don't drown in G485 noise.

Environment variables override saved credentials: `FIRSTBASE_EMAIL`, `FIRSTBASE_PASSWORD`, `FIRSTBASE_PUBLISH_GLN`, `SWISSDAMED_CLIENT_ID`, `SWISSDAMED_CLIENT_SECRET`, `SWISSDAMED_BASE_URL`.

## Release / Distribution

Releases are built via GitHub Actions on tag push (`v*`):

**macOS** (notarized DMG, universal arm64+x86_64):
```bash
./bundle_macos.sh                    # Local: native release, no signing
./bundle_macos.sh --universal        # Local: universal binary (arm64 + x86_64)
./bundle_macos.sh --sign             # Local: universal + code sign
./bundle_macos.sh --dmg              # Local: universal + sign + DMG
./bundle_macos.sh --notarize         # Local: universal + sign + DMG + notarize
```

**Windows** (portable ZIP + MSIX for Windows Store):
- Built on `windows-latest` runner in GitHub Actions
- MSIX package created with `makeappx.exe` from `windows/AppxManifest.xml`
- Portable ZIP also available for direct distribution

**Creating a release:**
```bash
git tag v0.1.0
git push origin v0.1.0
```

**Sandbox support:** The GUI detects macOS App Sandbox and redirects all file I/O to the container directory (`~/Library/Containers/com.ywesee.eudamed2firstbase/Data/`). Non-sandboxed builds use the current working directory.

**Required GitHub secrets for signing/notarization/store:**
- macOS App Store signing: `MACOS_CERTIFICATE`, `MACOS_CERTIFICATE_PASSWORD`, `MACOS_INSTALLER_CERTIFICATE`, `MACOS_INSTALLER_CERTIFICATE_PASSWORD`
- macOS DMG signing: `MACOS_DEVELOPER_ID_CERTIFICATE`, `MACOS_DEVELOPER_ID_CERTIFICATE_PASSWORD`
- macOS App Store upload: `MACOS_PROVISIONING_PROFILE`, `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`, `APPLE_TEAM_ID`
- macOS DMG notarization: `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`
- Microsoft Store: `MSSTORE_TENANT_ID`, `MSSTORE_CLIENT_ID`, `MSSTORE_CLIENT_SECRET` + variable `MSSTORE_ENABLED=true`
- App IDs: macOS App Store (Apple ID: 6761303902), Microsoft Store (9P889JD1XWS2, yweseeGmbH.Eudamed2Firstbase)

**Note:** First Microsoft Store submission must be done manually via Partner Center (upload MSIX, fill screenshots/age ratings, submit for certification). Subsequent updates are automated via the CI pipeline (bilingual DE/EN listing, screenshots from `screenshots/windows/`, dynamic release notes). Patched winit removes `_CGSSetWindowBackgroundBlurRadius` private API for Apple App Store compliance.

**Post-commit status polling (since v1.0.42):** `POST /commit` to the Partner Center API returns `CommitStarted` synchronously, but Microsoft can silently roll the submission back to Draft if the async package validation fails — producing a green CI run and a stale Store listing. The `publish-microsoft-store` job now polls `/submissions/{id}/status` every 30s (up to 10 min total) after commit. Transitions into `PreProcessing`, `Certification`, `Release`, `Published`, `PendingPublication`, or `Publishing` are treated as accepted (the package made it into Microsoft's certification queue); `CommitFailed`, `Canceled`, `PreProcessingFailed`, `CertificationFailed`, `PublishFailed`, or `ReleaseFailed` dump `statusDetails.errors`, `warnings`, and `certificationReports` to the job log and fail the CI. Diagnosed after v1.0.41 appeared green in CI but showed up in Partner Center as a Draft with the previously published 1.0.39 MSIX still attached. Observed behaviour on the first v1.0.42 run: eight polls of `CommitStarted` (Microsoft's internal preprocessing window), then poll 9 flipped to `Certification` and the job exited clean — total publish step 10m44s.

## Quick Start: Download & Convert from EUDAMED API (CLI)

```bash
cargo run download --srn IN-MF-000014457              # all products for a manufacturer SRN
cargo run download --srn IN-MF-000014457 --50          # first 50 products for a specific SRN
cargo run download --srn SRN1 SRN2 SRN3                # multiple SRNs
cargo run download --srn SRN1 SRN2 --50                # multiple SRNs, limit 50 per SRN
cargo run download --srn SRN1 --convert                # download + auto-convert to firstbase JSON
cargo run download --gtin 10845854038543               # fetch a specific device by UDI-DI primary code (GTIN)
cargo run download --gtin GTIN1 GTIN2 --convert         # multiple GTINs + auto-convert to firstbase JSON
cargo run download --gtin-file gtins.txt --convert      # GTIN list from file (one per line), download + convert
./download.sh --srn IN-MF-000014457                    # legacy bash script (same functionality)

# Count devices per SRN (parallel EUDAMED API queries)
cargo run count DE-MF-000006701 US-MF-000021065        # count for specific SRNs (TSV output)
cargo run count --file srns.txt                        # count from text file
cargo run count --xlsx file.xlsx                       # count from XLSX col D, writes GTIN_Count column back
cargo run count --xlsx file.xlsx 6                     # custom column number

# Check SRNs for updates, download changed, convert, push to Firstbase (scoped to changed UUIDs)
cargo run check /tmp/srn_update                        # check SRNs from file (one per line)
cargo run check /tmp/srn_update --threads 50           # with parallel threads
FIRSTBASE_ENV=Production cargo run check srns_sheet.txt # nightly: push CHANGED to Production + auto GS1 report (v1.0.79)
FIRSTBASE_ENV=Production cargo run deep-scan srns_sheet.txt --gtin-file gtins_sheet.txt --slices 7  # nightly, after check (v1.0.108): rolling 1/7 deep scan → push changed + auto GS1 report
EUDAMED_RATE_MS=3200 cargo run check srns_sheet.txt   # pace EUDAMED requests at 3.2 s (~19/min) when the per-IP budget is ~20/60 s
cargo run check srns.txt --gtin-file gtins.txt         # also check a customer GTIN worklist (2nd sequential pass, v1.0.92)
cargo run check --gtin-file gtins.txt                  # GTIN-only check — skip the SRN listing pass entirely (v1.0.93)
FIRSTBASE_ENV=Production cargo run check srns.txt --push-only  # retry NOW: re-push pending (undelivered) UUIDs only, skip ingest (v1.0.89)

# Live snapshot of ingest + push state (safe alongside a running `check`)
cargo run status                                       # counts from listing_cache, udi_versions, firstbase_json, push_log

# Refresh the customer worklists from the Google Sheet (leaves the file untouched + exits non-zero on any sheet error)
cargo run sync-srns srns_sheet.txt                     # SRN worklist from the eudamed2firstbase_SRN sheet (v1.0.81)
cargo run sync-gtins gtins_sheet.txt                   # GTIN worklist from the eudamed2firstbase_GTIN sheet (v1.0.92)

# Sync the EUDAMED actor registry (SRN → manufacturer/AR name, country, address) into the `actors` DB table
cargo run sync-actors                                  # full refresh of all ~48'000 actors (per-country, upsert; re-runnable; ~85 min)
cargo run deep-scan srns_sheet.txt --gtin-file gtins_sheet.txt --slices 7   # rolling deep scan (v1.0.108): re-fetch detail + Basic UDI-DI of 1/7 of the worklist per night, compare ALL version parts (UDI, BUDI, market, mfr/AR, cert, package, designer), reconvert + push changed
cargo run deep-scan --gtin-file gtins_sheet.txt --slices 1 --dry-run              # scan the whole GTIN worklist now, report what changed, push nothing
cargo run sync-actors --threads 1 --rate-ms 1200       # defaults; >1 thread risks a /eos 429 lockstep (see CLAUDE.md)

# Force re-convert every local detail file → firstbase_json (rayon parallel, ignores version tracking)
cargo run regenerate                                   # all eudamed_json/detail/*.json → firstbase_json/

# Repush devices for specific SRN(s): restore matching files from processed/ back to firstbase_json/, then push
cargo run repush-srn DE-MF-000005190                       # by SRN argument(s)
cargo run repush-srn DE-MF-000005190 CH-MF-000012345       # multiple SRNs
cargo run repush-srn --file srns.txt                       # SRN list from file (one per line)
cargo run repush-srn --reconvert DE-MF-000005190           # Reconvert + Repush: re-run transform_detail for the SRN's UUIDs (picks up new GS1 fields like DescriptionShort), then push
cargo run repush-srn --force-reload DE-MF-000006357        # Mode 6 / StaleCleaner: force-refetch detail+Basic UDI-DI fresh from EUDAMED (heals stale/missing cache → fixes 097.025), then reconvert & push (implies --reconvert)
FIRSTBASE_ENV=Production cargo run repush-srn --file srns.txt   # push to PRODUCTION (webapi-firstbase.gs1.ch) instead of Test; needs prod FIRSTBASE_EMAIL/FIRSTBASE_PASSWORD
FIRSTBASE_ENV=Production cargo run repush-srn <SRN…> --uuid-file uuids.txt   # push only these UUIDs of the SRNs (e.g. re-push the rejects of one session)

# Send file(s) as email attachment(s) via Gmail API (service account)
cargo run mailto /tmp/report.csv --to "a@gs1.ch, b@gs1.ch" --from sender@ywesee.com --subject "Report"
cargo run mailto file.xlsx --to recipient@example.com --from sender@example.com --p12 /path/to/key.p12
# Multiple attachments + empty body; --max-bytes drops oversized trailing files (e.g. a big log)
cargo run mailto errors.csv devices.csv push.log.html --to recipient@gs1.ch --from sender@ywesee.com \
  --subject "Report" --body "" --max-bytes 18000000

# (Re)send the GS1 Production push report (errors CSV + devices CSV + HTML log) for the latest prod session
cargo run gs1-report 28545 36
# Resend the report of ONE specific Production push session (id from the push_session table / `status`);
# counts come from that row, the HTML log attached is the newest of that session's day
cargo run gs1-report --session 56 --file srns_sheet.txt --gtin-file gtins_sheet.txt
# Auto-sent after every `FIRSTBASE_ENV=Production cargo run repush-srn` run.
# Env: GS1_REPORT_TO, GS1_REPORT_FROM (recipients/sender; else [gs1_report] to/from in config.toml), GS1_REPORT_DISABLE=1

# Send file (PDF/HTML/image/…) via WhatsApp (Baileys)
cargo run whatsapp --pair                                            # first run: scan QR in terminal
cargo run whatsapp --list-groups                                     # list joined groups with JIDs
cargo run whatsapp --list-contacts [filter]                          # list 1:1 contacts known to this session
cargo run whatsapp log/15.30_17.04.2026.log.html --group 120363…@g.us --caption "Push log"
```

## WhatsApp

Push logs (and any other file — PDF, HTML, image, XLSX) can be sent to WhatsApp groups or users via [Baileys](https://github.com/WhiskeySockets/Baileys) (unofficial WhatsApp Web protocol).

**Setup (once per machine):**

```bash
cd whatsapp && npm install
```

Requires **Node.js ≥ 22** (Baileys v7 segfaults on older versions). The Rust binary locates Node via Homebrew, `/usr/local/bin`, `~/.nvm/versions/node/*/bin`, or `C:\Program Files\nodejs\node.exe`.

**First-run pairing — either route works:**

- **GUI** (no terminal needed): launch the app, expand the **WhatsApp** section, click **Pair / Link Device**. A modal with a native QR code opens — scan it in WhatsApp → Settings → Linked Devices → Link a Device. The modal closes automatically once paired.
- **CLI**: `cargo run whatsapp --pair` — QR is printed in the terminal.

After pairing, the session persists in `whatsapp/auth/` (gitignored). Subsequent sends are one-shot and non-interactive.

**Sending from the GUI:** enter a recipient in the **Phone / Group** field — either a plain phone number like `+41 79 236 45 44` (spaces, `+`, dashes, parens, dots all accepted — normalised on send) or a group JID like `120363…@g.us`. The GUI echoes the normalised value to the log so you can verify it. Click **Send latest Prod log** (red) or **Send latest Test log** (blue) to ship the newest HTML report as a document. The entered value is persisted in `settings.json`.

**Sending from the CLI:** `cargo run whatsapp <file> --group <jid> [--caption <text>]`. The script auto-detects MIME by extension (PDF, HTML, JSON, XLSX → `sendMessage({document})`; PNG/JPG → `sendMessage({image})`).

**Finding contact JIDs:** groups are listed via `cargo run whatsapp --list-groups`. For 1:1 contacts, run `cargo run whatsapp --list-contacts [filter]` — Baileys only sees contacts the phone has actively pushed via `messaging-history.set` or that have messaged you during this session, so a contact you've only sent (and never received from) may show as `(unknown)`. Easiest workaround: open the chat on your phone, tap the contact name, copy the number, and format as `<digits-with-country-code>@s.whatsapp.net` (no `+`, no spaces).

**Not in packaged builds:** the Node subprocess + Baileys can't be shipped in App Store / MS Store builds, so WhatsApp is a developer/server-side feature. The GitHub Release and local `cargo run` work normally.

## Documentation

| Document | Source | PDF |
|---|---|---|
| Update monitoring for Basic UDI-DI &amp; UDI-DI entries | [`docs/version-tracking.html`](docs/version-tracking.html) | [`docs/version-tracking.pdf`](docs/version-tracking.pdf) |
| Legacy MDD/AIMDD/IVDD `globalModelDescription` &amp; FLD-UDID-22 — Umstellung in v1.0.54 abgeschlossen, GS1 097.116 ist jetzt MDR/IVDR-only | [`docs/legacy-global-model.html`](docs/legacy-global-model.html) | [`docs/legacy-global-model.pdf`](docs/legacy-global-model.pdf) |
| GUI-Modi 0–5 — Anleitung: was jeder Knopf tut, wann er der richtige ist, Stolperfallen + FAQ ([Issue #32](https://github.com/zdavatz/eudamed2firstbase/issues/32)) | [`docs/gui-modes.html`](docs/gui-modes.html) | [`docs/gui-modes.pdf`](docs/gui-modes.pdf) |

Regenerate the PDF after editing the HTML:

```bash
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
  --headless --disable-gpu --no-pdf-header-footer \
  --print-to-pdf=docs/version-tracking.pdf \
  file://$PWD/docs/version-tracking.html
```

The download script handles the full pipeline: listing download (with optional SRN filtering), UUID extraction, parallel detail download to `eudamed_json/` as individual JSON files (with resume support), Basic UDI-DI download (for MDR mandatory fields), and firstbase JSON conversion via `cargo run firstbase`.

The `--srn` option uses server-side filtering via the API's `srn=` parameter, which matches manufacturer SRN (`manufacturerSrn`) and authorised representative SRN (`authorisedRepresentativeSrn`). **Note:** Swiss SRNs (`CH-MF-*`, `CH-AR-*`) are not registered in EUDAMED — use the actual EU/EEA manufacturer SRNs (e.g. `DE-MF-*`, `BE-MF-*`) instead. Multiple SRNs can be specified after `--srn` and their results are combined. Listing data is stored in temp files (only used for UUID extraction) — device details are saved directly as `eudamed_json/<uuid>.json`.

## Manual Usage

### Mode 1: XML (DTX PullResponse)

1. Place EUDAMED XML files in the `xml/` directory
2. Run: `cargo run`
3. Output: `firstbase_json/firstbase_dd.mm.yyyy.json`
4. Successfully processed XML files move to `xml/processed/`

### Mode 2: EUDAMED JSON (individual device files) — primary mode

1. Place EUDAMED JSON files in the `eudamed_json/` directory
2. Run: `cargo run firstbase` or `cargo run firstbase <directory>`
3. Output: one firstbase JSON file per input file in `firstbase_json/`
4. EUDAMED files stay in `eudamed_json/detail/` and `eudamed_json/basic/` — version DB tracks what's been processed
5. Auto-detects file type:
   - **UDI-DI level** (has `primaryDi`): full conversion with GTIN, trade name, clinical sizes, market info (ORIGINAL_PLACED/ADDITIONAL split), storage, warnings, substances (CMR/endocrine/medicinal → ChemicalRegulationModule), product designer (EPD contact with address/email/phone), secondary DI, direct marking, unit of use, related devices (REPLACED/REPLACED_BY), regulatory module (MDR/IVDR+EU), packaging hierarchy from `containedItem` (nested CatalogueItemChildItemLink with PACK_OR_INNER_PACK/CASE descriptors, EMA/EAR contacts on package DIs). Merges Basic UDI-DI data from cache for MDR mandatory fields (active, implantable, measuringFunction, multiComponent, tissue, manufacturer/AR SRN, risk class). On cache miss, fetches Basic UDI-DI on demand from EUDAMED API.
   - **Device level** (Basic UDI-DI, no `primaryDi`): manufacturer/AR contact info, risk class, device flags — no GTIN

### Mode 3: API Listing (NDJSON, legacy)

1. Place listing NDJSON files in a directory
2. Run: `cargo run ndjson` or `cargo run ndjson <directory>`
3. Output: `firstbase_json/firstbase_eudamed_*_dd.mm.yyyy.json`

### Mode 4: API Detail (NDJSON with listing merge, legacy)

1. Run: `cargo run detail <details.ndjson> [listing.ndjson]`
2. The optional listing file provides manufacturer SRN, authorised rep SRN, and risk class
3. Output: batch file `firstbase_json/firstbase_eudamed_*_details_dd.mm.yyyy.json` plus individual `firstbase_json/<uuid>.json` per device

### Mode 5: XLSX Export

1. Run: `cargo run xlsx <details.ndjson>`
2. Output: `xlsx/<input_stem>.xlsx`
3. Flattens detail NDJSON into a spreadsheet with columns: UUID, Primary DI, Issuing Agency, Trade Name, Reference, Device Status, Sterile, Single Use, Latex, Reprocessed, Base Quantity, Direct Marking, Clinical Sizes, Markets, Additional Info URL, Version Date, plus certificate columns from Basic UDI-DI cache: Cert Type, Cert Number, Cert Revision, Cert Expiry, Cert Start, Cert Issue Date, Cert NB Name, Cert NB Number, Cert NB Provided (MFR/NB), Cert Status (issued/supplemented/amended). Multiple certificates per device are newline-separated within cells.

## Configuration

Copy `config.sample.toml` to `config.toml` and fill in your values. `config.toml` is gitignored so secrets never end up in the repository.

```toml
[provider]
gln         = "7612345000480"
party_name  = "EUDAMED Public Download Importing"
publish_gln = "7612345000527"          # Default recipient GLN for pushes

[target_market]
country_code = "097"

[gpc]
segment_code = "51000000"
class_code = "51150100"
family_code = "51150000"
category_code = "10005844"
category_name = "Medical Devices"

[gmail]
p12_key       = "/path/to/your-service-account.p12"
service_email = "your-service-account@your-project.iam.gserviceaccount.com"

[endocrine_substances.Estradiol]
ec_number = "200-023-8"
cas_number = "50-28-2"
```

The `[gmail]` section is only needed for `cargo run mailto`. All other fields have embedded defaults that work without a `config.toml` file.

## Project Structure

```
src/
  main.rs                    # Entry point: GUI (no args) or CLI routing for download/xml/ndjson/detail/eudamed_json modes
  download.rs                # Shared EUDAMED download module (listings, version check, parallel fetch, retry)
  mirror.rs                  # `mirror` subcommand: full local SQLite mirror of public EUDAMED (crawl/details/flatten, resumable)
  gui.rs                     # Cross-platform GUI (egui/eframe): SRN input, credentials, download+convert pipeline
  config.rs                  # config.toml parsing
  eudamed.rs                 # EUDAMED XML parsing (roxmltree DOM)
  api_json.rs                # EUDAMED API listing NDJSON parsing (serde)
  api_detail.rs              # EUDAMED API detail + Basic UDI-DI parsing (serde, substances, MDR booleans)
  eudamed_json.rs            # EUDAMED JSON file parsing (serde, individual device files)
  firstbase.rs               # GS1 firstbase JSON output model (serde)
  transform.rs               # XML -> firstbase conversion logic
  transform_api.rs           # API listing -> firstbase conversion logic
  transform_detail.rs        # API detail -> firstbase conversion (substances, EPD contact, sales split, related devices)
  transform_eudamed_json.rs  # EUDAMED JSON -> firstbase conversion (1:1 file mapping)
  mappings.rs                # Code mapping tables (country, risk class, clinical sizes, units, issuing agency, CMR, multiComponent)
  xlsx_export.rs             # NDJSON detail -> XLSX spreadsheet export
  version_db.rs              # SQLite version tracking DB (per-section change detection)
  scan.rs                    # Fast parallel GTIN scanner for push_to_firstbase.sh (rayon, string search)
  swissdamed.rs              # Swissdamed M2M API mapper (EUDAMED JSON → Swissdamed JSON, ~1:1)

build.rs                   # Windows icon embedding (winresource)
bundle_macos.sh            # macOS .app bundle (--universal, --sign, --dmg, --notarize)
entitlements.plist         # Hardened Runtime entitlements (Developer ID distribution)
entitlements-appstore.plist # Mac App Store entitlements (sandboxed)
assets/                    # App icons: icon.icns (macOS), icon.ico (Windows), icon_256x256.png (GUI)
windows/                   # AppxManifest.xml + Store tile assets for MSIX/Microsoft Store
.github/workflows/         # CI/CD: build + sign + publish to GitHub/MS Store/App Store on tag push
download.sh                # Unified download + convert script (listing + detail + Basic UDI-DI + convert)
download_10k.sh            # Legacy: download 10k listings
download_details.sh        # Legacy: download details from UUID list
firstbase_validation.py    # Schema validation against GS1 Product API Swagger spec
push_to_firstbase.sh       # Push firstbase JSON to GS1 Catalogue Item API (Live+Publish for all devices)
push_to_swissdamed.sh      # Push swissdamed JSON to Swissdamed M2M API (OAuth2 Azure CIAM, per-legislation endpoints)
swissdamed_json/           # Swissdamed M2M JSON output (526K+ devices: MDR/MDD/SPP/IVDR/IVDD/AIMDD)
winit-patched/             # Patched winit 0.30.13 (removed private macOS API for App Store compliance)
log/                       # API push logs (MM.HH_DD.MM.YYYY.log.html with GTIN-mapped errors + raw API JSON)
```

## What it does

- Wraps output in DraftItem envelope: `{"DraftItem": {"TradeItem": ..., "Identifier": "Draft_<uuid>"}}`
- Writes both batch JSON and individual per-UUID files in detail mode
- Parses EUDAMED PullResponse XML with full namespace handling
- Reconstructs packaging hierarchy (base unit -> intermediate -> outermost package)
- Translates all EUDAMED codes to GS1 equivalents:
  - Country codes (alpha-2 -> numeric)
  - Risk class (CLASS_IIA -> EU_CLASS_IIA, etc.)
  - Device status (ON_THE_MARKET -> ON_MARKET, etc.)
  - Production identifiers (SERIALISATION_NUMBER -> SERIAL_NUMBER, etc.)
  - Clinical size types (~65 CST codes)
  - Measurement units (~136 MU codes)
  - Storage handling conditions
  - Substance types (CMR, endocrine, medicinal, human product)
  - Sterilisation: sterile=true → UNSPECIFIED, false → NOT_STERILISED; sterilization-before-use=true → UNSPECIFIED, false → NO_STERILISATION_REQUIRED
  - Issuing agency (GS1/HIBC/ICCBBA/IFA)
- Only GS1 identifiers (GTIN/GMN) are written to the `Gtin` field; non-GS1 primary DIs (HIBC, IFA/PPN) are placed in `AdditionalTradeItemIdentification` with the appropriate type code. An IFA DI goes out as `PZN` (digits without the `PZN-` label) or `PPN` (12 characters starting with `11`) — GS1's code list has no `IFA`, which was G541 (fixed 18.11.2026, 18/18 US-MF-000006765 devices accepted on TEST and Production)
- Maps substances to ChemicalRegulationInformation (WHO for medicinal/human, ECHA for CMR/endocrine)
- Extracts contact information (manufacturer, authorised representative, product designer)
- Generates market info with country-specific sales conditions
- Maps Notified Body certificates (CertificateLink) to `CertificationInformationModule` — see [EUDAMED UDI Registration Process](#eudamed-udi-registration-process) below

## EUDAMED UDI Registration Process

Per the [EUDAMED UDI Registration Process](https://health.ec.europa.eu/document/download/c3231845-228e-437a-8d77-510ecc3a548b_de?filename=md_eudamed-udi-registration-process_en.pdf), high-risk class devices follow a two-phase registration:

1. **Manufacturer registers** the device: Basic UDI-DI → UDI-DI information → **Certificate information** (DeviceCertificateInfo, FLD-UDID-60..64). Certificate information is required for MDR Class III and Class IIb, and IVDR Class D, C, and B with Self-testing or Near patient testing. After submission, the device is "SUBMITTED" but **not yet publicly available**.

2. **Notified Body confirms** the device data by registering the relevant product certificate (**CertificateLink**, FLD-UDID-344..361). Only after NB confirmation does the device become **REGISTERED** and publicly available in EUDAMED (MDR Art 29(3), IVDR Art 26(2)).

Both certificate types are stored in `deviceCertificateInfoListForDisplay` in the Basic UDI-DI record, distinguished by the `nbProvidedCertificate` flag:

| Source | Entity | EUDAMED Fields | GS1 CertificationStandard examples |
|---|---|---|---|
| Manufacturer | DeviceCertificateInfo | FLD-UDID-60..64 | MDR_TECHNICAL_DOCUMENTATION, MDR_TYPE_EXAMINATION |
| Notified Body | CertificateLink | FLD-UDID-344..361 | MDR_QUALITY_MANAGEMENT_SYSTEM, MDR_QUALITY_ASSURANCE |

CertificateLink field mapping status (7 of 10 mapped):

| FLD-UDID | Field | GS1 Mapping | Status |
|---|---|---|---|
| 360 | Certificate Type | CertificationStandard | ✅ mapped |
| 344 | Certificate Number | CertificationValue | ✅ mapped |
| 345 | Revision Number | CertificationIdentification | ✅ mapped |
| 346 | Issue Date | (fallback for StartingValidityDate) | ✅ mapped |
| 347 | Starting Validity Date | CertificationEffectiveStartDateTime | ✅ mapped |
| 348 | Expiry Date | CertificationEffectiveEndDateTime | ✅ mapped |
| 349 | Notified Body | EU_NOTIFIED_BODY_NUMBER | ✅ mapped |
| 350 | Certificate Status | — | ❌ no GDSN pendant |
| 357 | Decision Date | — | ❌ no GDSN pendant |
| 361 | Starting Decision Applicability Date | — | ❌ no GDSN pendant |

The 3 unmapped fields (Certificate Status, Decision Date, Starting Decision Applicability Date) are deserialized from EUDAMED but have no corresponding GDSN attribute. Possible options: AvpList (GS1 extension mechanism), XLSX export column, or not needed. Needs clarification with GS1.

For hospital customers receiving the EUDAMED data dump via GS1 firstbase, the CertificateLink data provides proof that the Notified Body has confirmed the device — essential for high-risk device procurement decisions.

**Multi-certificate emission.** When EUDAMED holds multiple certificates of different `CertificationStandard` for the same device (typical MDR pattern: `MDR_QUALITY_MANAGEMENT_SYSTEM` + `MDR_TECHNICAL_DOCUMENTATION`), each is emitted as its own element in the `CertificationInformation` array — the GDSN schema requires this because `CertificationStandard` is a single-string field per object. End-to-end verified on 2026-04-27 by re-pushing all 306 devices for SRN `IT-MF-000029499` to GS1 firstbase TEST: 306 accepted, 0 rejected, both standards visible in Firstbase. Across our reference set, 344 of 788 devices carry ≥2 `CertificationInformation` entries.

## Local EUDAMED Mirror (`mirror`)

`mirror` builds and refreshes a **complete local SQLite mirror** of the public EUDAMED
device data. There is no official bulk export and no official read API for the public
corpus — the only way to analyse it as a whole is to mirror it.

```bash
eudamed2firstbase mirror --crawl      # page the listing  -> devices_listing (4.77 M devices on 03.11.2026)
eudamed2firstbase mirror --details    # per-device detail + Basic-UDI -> device_details
eudamed2firstbase mirror --flatten    # parse stored JSON -> device_details_flat (~70 columns)
eudamed2firstbase mirror --all        # all three (also the default with no phase flag)

  --db <path>          target DB (default: db/eudamed_DD.MM.YYYY.db under the app data dir)
  --gtin-file <path>   restrict --details to these GTINs (one per line)
  --threads N          worker threads (default 8)
  --rate-ms N          ms between paced requests (default 120)
```

Each phase is **independently runnable and resumable**: completed listing pages are
checkpointed in `crawl_pages`, fetched devices in `device_details`. An interrupted run
continues where it stopped, and a later run picks up devices registered in the meantime.
A page's rows and its checkpoint are written in one transaction, so a crash can never
duplicate or lose a page.

Both payloads are stored **verbatim as JSON** (`detailJson`, `basicJson`). The API is
undocumented and its schema can change without notice — when it does, re-run `--flatten`
instead of re-crawling for hours.

**Throughput is server-bound, not CPU-bound.** EUDAMED allowed roughly 60 requests per
minute per IP when the mirror was written (June 2026) and about 20 since October 2026
(measured; a burst gets `HTTP 429` with `Retry-After: 60`). The mirror's default
`--rate-ms 120` predates the lower budget — pass `--rate-ms 3200` to stay under it. All requests
go through the shared `download::eudamed_get` choke-point, paced by `RateLimiter`, so
the mirror uses that budget fully without tripping it. Since October 2026 a listing page
takes 30–75 s to answer, so a few requests must be in flight at once to reach the budget:
`--threads 16 --rate-ms 3200` (the limiter still starts at most one request every 3.2 s;
more threads only wait). A full listing crawl took ~5 h at the June budget; on 03.11.2026
EUDAMED listed 4'770'705 devices = 15'903 pages ≈ 15 h at 18 pages per minute.

**Listing quirks (measured 03.11.2026):**

- EUDAMED sometimes answers **200 with an empty placeholder** (`"content": []`,
  `"totalElements": 0`, `"pageable": "INSTANCE"`) after ~10 s instead of an error. The crawl
  asks such a page again (4 attempts, 15 s apart); a page that stays empty is **not**
  checkpointed, so the next run fetches it instead of keeping a silent gap.
- **No `sort`:** `sort=primaryDi,asc` returned that placeholder for page 1 every time while
  deep pages worked. Without it the same page fetched twice came back identical, and the
  last page held exactly `totalElements` − 300 × (pages − 1) devices.
- Rows are written with `INSERT OR REPLACE` under a unique `uuid` index, so a device that
  shifts between pages during a long crawl is stored once. An older mirror that already
  holds duplicate uuids keeps working without the index.

Tables written:

| Table | Content |
|---|---|
| `devices_listing` | one row per device from the listing endpoint + `rawJson` |
| `crawl_pages` | page checkpoints for resume |
| `device_details` | `detailJson` + `basicJson` per device, verbatim |
| `device_details_flat` | parsed columns: CND nomenclature, risk class, legislation, manufacturer (name/SRN/country/address), AR, sterile/latex/single-use/reusable/implantable, storage conditions, critical warnings, clinical sizes, certificate numbers, market countries, UDI-PI flags |

## EUDAMED Public API

The download script uses the EUDAMED public API at `https://ec.europa.eu/tools/eudamed/api/devices/udiDiData`:

- **Listing endpoint**: `GET ?page=N&size=300` — basic device info (GTIN, risk class, manufacturer). `size` is honoured up to 300; the similar `pageSize` is capped at 20 per page.
- **Listing with SRN filter**: `GET ?page=N&size=300&srn=<SRN>` — server-side filtering by manufacturer or authorised rep SRN
- **Listing by GTIN**: `GET ?page=0&pageSize=5&primaryDi=<GTIN-14>` — the one device with that primary DI; the only device-code filter that works
- **Detail endpoint**: `GET /{uuid}?languageIso2Code=en` — full device data (clinical sizes, substances, market info, warnings)

- **Basic UDI-DI endpoint**: `GET /basicUdiData/udiDiData/{uuid}?languageIso2Code=en` — Basic UDI-DI record for a UDI-DI UUID

The detail endpoint provides richer data but lacks manufacturer/AR SRN, risk class, and MDR mandatory boolean fields (active, implantable, measuringFunction, multiComponent, tissue). These are merged from the Basic UDI-DI cache (`eudamed_json/basic/`) and/or listing data.

## Validation

### Offline: Swagger Schema Validation

Validates generated firstbase JSON against two GS1 Swagger schemas:

- **Product API** (recipient): 978 definitions, 189 TradeItem properties — `test-productapi-firstbase.gs1.ch`
- **Catalogue Item API** (sender): 1043 definitions, 188 TradeItem properties — `test-webapi-firstbase.gs1.ch:5443`

If you're directly working inside the Swiss firstbase ecosystem (web UI + API for Swiss suppliers, importers, hospitals/pharmacies), you will most often use the [Product API](https://test-productapi-firstbase.gs1.ch/helpPages/productapi/index). If you're doing classic GDSN data synchronisation (send/receive product data with international partners or in GDSN format), you will usually interact with the [Catalogue Item API](https://test-webapi-firstbase.gs1.ch:5443/helpPages/catalogueItemApi/index).

```bash
python3 firstbase_validation.py                          # validate all files in firstbase_json/
python3 firstbase_validation.py file.json                # validate specific file(s)
python3 firstbase_validation.py --verbose                # show per-file pass/fail detail
python3 firstbase_validation.py --dump-schema TradeItem  # inspect a schema definition
python3 firstbase_validation.py --refresh                # re-download Swagger spec
```

Checks field names, data types, enum values, and nested module structures recursively, including packaging hierarchy children.

You can drill into any nested type the same way, e.g.:

```bash
python3 firstbase_validation.py --dump-schema MedicalDeviceInformation
python3 firstbase_validation.py --dump-schema HealthcareItemInformation
python3 firstbase_validation.py --dump-schema SalesInformation
```

### Online: Catalogue Item API Validation

You can upload generated JSON directly to the GS1 firstbase Catalogue Item API for server-side validation. This catches issues that the offline Swagger check misses (e.g. GTIN check digits, code list membership).

**Environments:**

- **Test**: `https://test-webapi-firstbase.gs1.ch:5443` — default, safe for validation
- **Production**: `https://webapi-firstbase.gs1.ch` — real data. The GUI has an Environment radio (Test/Production) in the firstbase credentials panel; selecting Production shows a red warning. Production requires separate credentials and a production-valid `Publish To GLN`. From the CLI, the `repush-srn` subcommand pushes to Production when `FIRSTBASE_ENV=Production` is set (anything else, including unset, stays on Test); the NO_LONGER + already-ACCEPTED skip ([#10](https://github.com/zdavatz/eudamed2firstbase/issues/10)) is tracked per environment. Supplier/recipient GLNs come from `config.toml` `[provider]` (`gln` = `7612345000480` EUDAMED Public Importer → token + `DataSource`; `publish_gln` = `7612345000527` Data from EUDAMED → `PublishToGln`), overridable via `FIRSTBASE_PUBLISH_GLN`.

#### 1. Get an Access Token

The API uses token-based authentication via the GS1 Platform Auth SSO.

**First-time setup — password reset:**

1. Open the [M2M Quick Guide PDF](maik/5329.pdf) (page 10) in a PDF viewer
2. Click the **"Platform Auth (UAT) password reset for API"** hyperlink — this is a different link than the Web-UI SSO reset
3. Enter your email and set a password
4. Use this password for API token requests

**Important:** The Web-UI password reset link (`uat-sso.tradeconnectors.org/ResetPassword/ChangePassword?...redirectAfterResetPasswordUrl=https://test-firstbase.gs1.ch/`) resets the **Media API / Web-UI** password, not the REST API password. You must use the "Platform Auth (UAT) password reset for API" link from the PDF.

**Request a token:**

```bash
curl -s -X POST 'https://test-webapi-firstbase.gs1.ch:5443/Account/Token' \
  -H 'Content-Type: application/json' \
  -d '{"UserEmail":"you@example.com","Password":"your-api-password","Gln":"7612345000480"}'
```

This returns a JWT bearer token (valid ~48h).

#### 2. Create a Draft

```bash
TOKEN="<your-token>"
curl -s -X POST 'https://test-webapi-firstbase.gs1.ch:5443/CatalogueItem/Draft/CreateOne' \
  -H 'Content-Type: application/json' \
  -H "Authorization: bearer $TOKEN" \
  -d @firstbase_json/<uuid>.json
```

The response contains `ResponseStatusCode: "ACCEPTED"` on success, or `AttributeException` / `GS1Error` details on validation failure.

#### 3. Publish to a Recipient

After creating drafts, publish them to a recipient GLN (e.g. `7612345000527` for GS1 Switzerland UDI Data Dump):

```bash
curl -s -X POST 'https://test-webapi-firstbase.gs1.ch:5443/CatalogueItemPublication/AddMany' \
  -H 'Content-Type: application/json' \
  -H "Authorization: bearer $TOKEN" \
  -d '{
    "Items": [{
      "Identifier": "Draft_<uuid>",
      "DataSource": "7612345000480",
      "Gtin": "06944233413739",
      "TargetMarket": "097",
      "PublishToGln": ["7612345000527"]
    }]
  }'
```

You can publish multiple items in a single request by adding more objects to the `Items` array. The response returns a `RequestIdentifier` on success.

#### 4. Bulk Workflow: push_to_firstbase.sh

The `push_to_firstbase.sh` script handles the full workflow:

- **All devices** (MDR/IVDR/MDD/AIMDD/IVDD) → `Live/CreateMany` (batches of 100) → poll `RequestStatus/Get` until Done → `AddMany` (publish to recipient) → poll `RequestStatus/Get` until Done

`Live/CreateMany` creates/updates items in the supplier account (7612345000480). `AddMany` publishes them to the recipient GLN (e.g. 7612345000527). Both are async — the script polls `RequestStatus/Get` after each step until Done (up to 6 minutes, 15s intervals). Two HTML logs are written per push: one for CreateMany, one for AddMany.

Since 2026-03-10, GS1 rule 097.096 was downgraded from error to warning — legacy devices (MDD/AIMDD/IVDD) can now be published too. Includes automatic throttling (1s for ≤60 files, 8s for larger batches), HTTP 429 retry with `retry-after` backoff.

```bash
./push_to_firstbase.sh 7612345000527                    # push all UUID files in firstbase_json/
./push_to_firstbase.sh -v 7612345000527                 # verbose: show curl connection details
./push_to_firstbase.sh 7612345000527 --dir /path/to/dir # push files from a custom directory
./push_to_firstbase.sh 7612345000527 --dry-run          # show what would be pushed, no API calls
./push_to_firstbase.sh --status <reqid>                  # query status of a previous request
```

The first positional argument is the recipient GLN (PublishToGln) — the GLN of the data pool or company to publish to (e.g. `7612345000527` for GS1 Switzerland UDI Data Dump, `7612345000350` for SuperAdmin Company CH).

Environment variables for credentials:

```bash
export FIRSTBASE_EMAIL="you@example.com"
export FIRSTBASE_PASSWORD="your-api-password"
export FIRSTBASE_GLN="7612345000480"
./push_to_firstbase.sh 7612345000527
```

All devices are created as live products via `Live/CreateMany` (batches of 100, `DocumentCommand: "Add"`). The script polls `RequestStatus/Get` until async processing is Done (up to 6 minutes), refreshes the auth token, then publishes to the specified recipient GLN via `AddMany` and polls until Done. Both steps retry HTTP 429 with `retryAfter` backoff. Per-UUID ACCEPTED/REJECTED results are logged to `push_log`, `push_session`, and `push_error` tables in `db/version_tracking.db`. Successfully sent files are moved to `firstbase_json/processed/`; rejected files stay in `firstbase_json/` for retry via "Repush failed" button. GTIN deduplication prefers MDR/IVDR over MDD/legacy when same GTIN exists in multiple files. Files without a valid numeric GTIN (HIBC/IFA devices) are automatically skipped to prevent whole-batch rejection.

**Credentials:** `FIRSTBASE_EMAIL` and `FIRSTBASE_PASSWORD` must be set as environment variables (in `~/.bashrc`). The script will abort if they are not set.

**Packaging hierarchy handling:** Files with `CatalogueItemChildItemLink` (packaging hierarchy) are sent with children nested inline — the GS1 API requires parent and child items in the same document structure. Flattening children into separate `Items` array entries causes G472 ("corresponding item record must be populated inside the same CIN document"). Both parent and child GTINs are published via `AddMany`.

**Important:** Do NOT pass `DataRecipient` in `Live/CreateMany` — it causes 910.031 "not allowed to create private version". `AddMany` only works on live products — it will fail with 910.033 on draft-only items.

#### Validation Error Fixes Applied

After initial submission of 100 devices (1341 errors, 15 patterns), the following fixes were applied:

| Error | Count | Fix |
|---|---|---|
| G572 lastChangeDateTime in future | 88x | lastChangeDateTime uses current UTC time (avoids SYS25 on re-uploads and G572 future-date rejection from timezone mismatch); effectiveDateTime uses `version_date` from EUDAMED; discontinuedDateTime=today+1 for NO_LONGER_ON_THE_MARKET |
| G641 device self-replacement | 10x | Skip referenced trade items where linked DI = own DI |
| 097.011 missing MDR boolean fields | 648x | Use real values from Basic UDI-DI cache; fall back to false |
| 097.010 missing multiComponent/tissue | 264x | Use real multiComponent from Basic UDI-DI; fall back to `DEVICE` |
| 097.025 missing globalModelNumber | 176x | Use primary DI code as fallback; globalModelDescription uses `deviceName` (FLD-UDID-22) from Basic UDI-DI |
| 097.025 missing globalModelDescription en | — | Treat `allLanguagesApplicable` as English; fallback to `primaryDi.code` (not tradeName) |
| 097.025 MODEL_NUMBER from deviceModel | — | `deviceModel` (FLD-UDID-20) from Basic UDI-DI mapped to `additionalTradeItemIdentification` with typeCode `MODEL_NUMBER` for all devices (not just legacy) |
| 097.013 uDIProductionIdentifierTypeCode | — | From `udiPiType` (mandatory under MDR/IVDR, never null). Legacy devices stripped per 097.095. BATCH_NUMBER fallback removed |
| G541 invalid country code 826 (UK/NI) | — | Skip GB from market sales conditions post-Brexit. XI (Northern Ireland) is valid again since the GDSN 2026 release / GS1 UDI Connector Profile Apr 2026 V1.1 and is emitted since v1.0.106 (it was wrongly skipped v1.0.49–v1.0.105, see below) |
| 097.072 missing additionalDescription | 60x | Resolved by defaulting multiComponentDeviceTypeCode to DEVICE |
| 097.020 ON_MARKET needs ORIGINAL_PLACED | 25x | Use `placedOnTheMarket` country when `marketInfoLink` is null; enforce exactly one ORIGINAL_PLACED country. Final fallback: manufacturer country (if EU/EEA) or DE — Member State info is OOS for swissdamed |
| 097.074 storage description missing (BR-UDID-028) | 9x | Fix `extract_descriptions` to handle `language: null` (default to "en"). SHC codes requiring description per BR-UDID-028: SHC06/07/08/09/10/13/21/22/23/25/45 — fallback to code as placeholder only when EUDAMED provides no text |
| 097.005 invalid risk class | 5x | Set MDR vs IVDR regulatory act based on risk class |
| 097.022 Class I implantable conflict | 36x | Data quality issue in EUDAMED (not fixable) |
| 097.009 EMA contact with SRN required | 16x | Already generated from Basic UDI-DI cache (99.2% coverage); remaining files lack cache entries |
| 097.003 missing risk class system 76 | — | Always emit classification system 76; fallback to EU_CLASS_I |
| 097.005 risk class system/code mapping | — | System 76 (MDR/IVDR): EU_CLASS_A/B/C/D for IVDR; System 85 (IVDD/AIMDD): IVDD_GENERAL, IVDD_DEVICES_SELF_TESTING, IVDD_ANNEX_II_LIST_A/B, AIMDD |
| 097.015 implantable IIB exempt field | — | Add `IsDeviceExemptFromImplantObligations` (default false) for implantable + EU_CLASS_IIB |
| 097.009 missing EMA contact with SRN | — | Always emit EMA contact with manufacturer SRN; fallback `XX-MF-000000000` when no Basic UDI-DI data available |
| 097.026 missing Actor contactTypeCode | — | EMA always emitted (was sometimes missing when no Basic UDI-DI cache) |
| 097.054 non-EU needs EAR contact | — | Add EAR contact for non-EU manufacturers only when AR exists in EUDAMED (no fallback). EEA-only countries (IS, LI, NO) treated as non-EU per EUDAMED validation |
| 097.046 IVDR boolean fields missing | — | Add 7 IVDR fields (reagent, instrument, self-testing, etc.) default false |
| 097.047 IVDR isNewDevice missing | — | Default `IsNewDevice` to false for IVDR devices |
| 097.080 CMR/endocrine missing description | — | Always include `regulatedChemicalDescription` with `languageCode: "en"` for CMR/endocrine substances |
| 097.081 endocrine missing description | — | ENDOCRINE_SUBSTANCE always gets description even when CAS/EC identifiers present |
| 097.101 MDR/IVDR certificates | — | Parse `deviceCertificateInfoListForDisplay` from Basic UDI-DI; maps both DeviceCertificateInfo (manufacturer, FLD-UDID-60..64) and CertificateLink (NB-provided, FLD-UDID-344..361) certificate types: MDR/IVDR technical-documentation, type-examination, quality-management-system, quality-assurance; `certificateRevision` → `CertificationIdentification`; `issueDate` fallback for `startingValidityDate` |
| 097.070 DEVICE_SIZE_TEXT_SPECIFY description | — | Add `ClinicalSizeDescription` with text value when `ClinicalSizeTypeCode` is `DEVICE_SIZE_TEXT_SPECIFY` (BR-UDID-722) |
| 097.002 legacy risk class system 85 | — | MDD/AIMDD/IVDD devices use classification system 85 (not 76) per BR-DTX-UDID-002 |
| 097.025 legacy MODEL_NUMBER | — | Legacy devices (no globalModelInformation) get `MODEL_NUMBER` in additionalTradeItemIdentification as Basic UDI-DI reference |
| 097.095 legacy device forbidden fields | — | Strip directPartMarkingIdentifier, udidDeviceCount, uDIProductionIdentifierTypeCode, annexXVIIntendedPurposeTypeCode, CMR/endocrine substances for MDD/AIMDD/IVDD devices (BR-DTX-UDID-089). Since v1.0.54: globalModelNumber/globalModelDescription are emitted for legacy too (GS1 097.116 narrowed to MDR/IVDR-only, [#29](https://github.com/zdavatz/eudamed2firstbase/issues/29)) |
| 097.105 MDD certificate required | — | Map MDD legacy certificates (ii-4→MDD_II_4, ii-excluding-4→MDD_II_EX_4, iii→MDD_III, iv→MDD_IV, v→MDD_V, vi→MDD_VI); warn when missing |
| 097.118 GS1 direct marking 14 digits | — | Skip GS1 direct marking DI if not exactly 14 digits (BR-UDID-003) |
| 097.096 legacy device publication | — | Since 2026-03-10 downgraded from error to warning — legacy devices now publishable via Live/CreateMany + AddMany |
| 097.091 SOFTWARE_IDENTIFICATION needs SOFTWARE | — | Add `SpecialDeviceTypeCode: SOFTWARE` when production identifiers include `SOFTWARE_IDENTIFICATION` (BR-DTX-UDI-104) |
| 097.101 MDR Class III certificate required | — | Warning emitted for MDR EU_CLASS_III devices missing MDR_TECHNICAL_DOCUMENTATION or MDR_TYPE_EXAMINATION certificate |
| 097.006 missing MANUFACTURER_PART_NUMBER | — | Always emit `MANUFACTURER_PART_NUMBER` in additionalTradeItemIdentification; falls back to primary DI code when device reference is empty |
| 097.087 secondary DI type code | — | Secondary DI uses correct type code from issuing agency (HIBC/IFA/ICCBBA/GS1) instead of hardcoded GTIN_14 (BR-UDID-020) |
| SCHEMA additionalTradeItemIdentification too long | 14x | Truncate `deviceModel` (MODEL_NUMBER) and `reference` (MANUFACTURER_PART_NUMBER) to 80 characters — GDSN max length for additionalTradeItemIdentificationValue |
| 097.042 certification org identifier type | — | Notified body number (e.g. "0197") in `AdditionalCertificationOrganisationIdentifier` with type `EU_NOTIFIED_BODY_NUMBER` (was `SRN`) |
| 097.105 MDD CertificationValue required | — | `CertificationValue` set to `certificateNumber` from EUDAMED (was missing) |
| G541 DIRECTION_OF_VIEW | 1x | CST63 coming with GDSN May release |

#### UDID → GDSN Mapping Decisions

| EUDAMED field | GDSN field | Mapping |
|---|---|---|
| singleUse=true, numberOfReuses=0 | ManufacturerDeclaredReusabilityTypeCode | SINGLE_USE |
| singleUse=false, numberOfReuses>0 | ManufacturerDeclaredReusabilityTypeCode | LIMITED_REUSABLE + MaximumUsageCycleNumber |
| singleUse=false, no numberOfReuses | ManufacturerDeclaredReusabilityTypeCode | REUSABLE |
| — (not derivable) | ManufacturerDeclaredReusabilityTypeCode | REUSABLE_SAME_PATIENT — cannot be derived from EUDAMED |
| UDI-DI | TradeItemUnitDescriptorCode | BASE_UNIT_OR_EACH |
| Package DI (inner) | TradeItemUnitDescriptorCode | PACK_OR_INNER_PACK |
| Package DI (outer) | TradeItemUnitDescriptorCode | CASE |
| — (not derivable) | TradeItemUnitDescriptorCode | PALLET — not used, cannot be derived from EUDAMED |
| highest level unit | IsTradeItemADespatchUnit | true (BASE_UNIT_OR_EACH when no packaging, CASE for outermost) |
| all units | IsTradeItemAnOrderableUnit | true |
| BASE_UNIT_OR_EACH | IsTradeItemABaseUnit | true |
| (current UTC time) | lastChangeDateTime | Current UTC time at conversion (avoids SYS25 on re-uploads and G572 future-date rejection) |
| versionDate | effectiveDateTime | EUDAMED last update date |
| status=NO_LONGER_ON_THE_MARKET | discontinuedDateTime | today + 1 day |
| languageCode=ANY (allLanguagesApplicable) | languageCode | "en" (single entry, no additional languages) |
| unitOfUse (FLD-UDDI-135) | TradeItemInformation.TradeItemComponents.ComponentInformation | ComponentNumber=1, ComponentIdentification=GTIN with issuing agency, ComponentQuantity=baseQuantity |

## Version Tracking

The `eudamed_json` mode uses a SQLite database (`db/version_tracking.db`) to track per-section version numbers for each UDI-DI. EUDAMED versions each section independently — a manufacturer address change increments `manufacturer.versionNumber` without touching the UDI-DI root version.

Version numbers are indexed into `udi_versions` at two points:
- **On download**: newly downloaded detail files are automatically indexed (parallel parse + batch DB insert)
- **On conversion**: per-section version comparison determines what changed

On each converter run:
1. Computes SHA256 of the Detail API JSON (fast path: if hash unchanged → skip)
2. If hash differs, compares per-section version numbers to identify what changed
3. Logs a change summary: `NEW`, `MFR+CERT`, `STATUS+MARKET`, etc.
4. Updates the DB after successful conversion

**Skip-safety fallback (since v1.0.41):** the download step indexes `udi_versions` *before* convert runs (so repeat runs of `download --srn X` can skip unchanged devices without re-converting). On the very first download of a new SRN that caused step 1 to say "unchanged" even though the converter had never actually produced output, leaving `firstbase_json/` empty and therefore nothing to push. The converter now verifies that either `firstbase_json/<uuid>.json` or `firstbase_json/processed/<uuid>.json` exists before trusting an "unchanged" verdict; if neither is present, it falls through to actual conversion so the output is produced. Fixes both the full GUI pipeline (`gui.rs`) and the `firstbase`/`eudamed_json` subcommand (`main.rs`).

Tracked sections per UDI-DI (UUID):

| Section | Source | Version fields |
|---|---|---|
| UDI-DI root | Detail API `/{uuid}` | `versionNumber`, `versionDate` |
| Basic UDI-DI | BUDI API | `versionNumber`, `versionDate` |
| Manufacturer | BUDI → `manufacturer` | `versionNumber`, `lastUpdateDate` |
| Authorised Rep | BUDI → `authorisedRepresentative` | `versionNumber`, `lastUpdateDate` |
| Certificates | BUDI → `deviceCertificateInfoList[*]` | `[versionNumber, ...]` |
| Package | Detail → `containedItem` | `versionNumber`, `versionDate` |
| MarketInfo | Detail → `marketInfoLink` | `versionNumber`, `versionDate` |
| DeviceStatus | Detail → `deviceStatus` | status code, `statusDate` |
| ProductDesigner | Detail → `productDesigner` | `versionNumber`, `versionDate` |

```bash
# Inspect the version DB
sqlite3 db/version_tracking.db "SELECT uuid, gtin, udi_version, mfr_version, device_status FROM udi_versions LIMIT 10"

# Query push history for a UUID
sqlite3 db/version_tracking.db "SELECT pushed_at, status, error_code, error_msg FROM push_log WHERE uuid='<uuid>' ORDER BY pushed_at DESC"

# Summary of last push
sqlite3 db/version_tracking.db "SELECT status, COUNT(*) FROM push_log WHERE request_id='<req_id>' GROUP BY status"
```

## Known EUDAMED Bugs

Bug reports are tracked as [GitHub Issues](https://github.com/zdavatz/eudamed2firstbase/issues):

| # | Category | Title | GS1 Errors | Status |
|---|---|---|---|---|
| [#1](https://github.com/zdavatz/eudamed2firstbase/issues/1) | BR-UDID-073 | Status propagation to container packages | 097.039, 097.040, 910.004 | Open |
| [#2](https://github.com/zdavatz/eudamed2firstbase/issues/2) | Data Quality | ON_MARKET without country information | 097.020, 097.010, 097.011, G541 | 097.020 fixed (fallback) |
| [#3](https://github.com/zdavatz/eudamed2firstbase/issues/3) | Data Quality | Null MDR mandatory boolean fields | 097.010, 097.011 | Open (reduced) |
| [#4](https://github.com/zdavatz/eudamed2firstbase/issues/4) | Data Quality | MDR Class III missing certificate | 097.101 | Closed (resolved 12.03.2026) |
| [#5](https://github.com/zdavatz/eudamed2firstbase/issues/5) | GS1 Rule | NOT_INTENDED_FOR_EU_MARKET rejected for non-EU market devices | 097.039 | Closed (warning since 25.03.2026) |
| [#6](https://github.com/zdavatz/eudamed2firstbase/issues/6) | Mapping | 1:n Mapping Gaps: EUDAMED → GS1 fallback resolvers | — | Open (17 gaps documented) |
| [#7](https://github.com/zdavatz/eudamed2firstbase/issues/7) | Mapping | GDSN mandatory gaps: packaging hierarchy & issuingEntityCode | — | Open (2 gaps, 6 implemented) |
| [#8](https://github.com/zdavatz/eudamed2firstbase/issues/8) | Data | GTIN deduplication: MDR/IVDR priority over MDD/AIMDD/IVDD | v1.0.28 | Closed (dedup v1.0.28, MDD files moved to processed/) |
| [#9](https://github.com/zdavatz/eudamed2firstbase/issues/9) | Data Quality | MDR Class IIB implantable without certificate | 097.041 | Open (332x, EUDAMED) |
| [#10](https://github.com/zdavatz/eudamed2firstbase/issues/10) | GS1 Rule | Updateable rules block field changes after first sync | 097.029, 097.036, G485 | Open (v1.0.53 skips NO_LONGER+ACCEPTED; long-term: CORRECT, see [#40](https://github.com/zdavatz/eudamed2firstbase/issues/40)) |
| [#11](https://github.com/zdavatz/eudamed2firstbase/issues/11) | Mapping | Language mismatch in StorageHandling fallback | 097.078 | Closed (fixed 26.03.2026) |
| [#12](https://github.com/zdavatz/eudamed2firstbase/issues/12) | Data Quality | Non-EU manufacturers missing Authorised Representative SRN | 097.054 | Open (150x, EUDAMED) |
| [#13](https://github.com/zdavatz/eudamed2firstbase/issues/13) | Data Quality | medicinalProduct=true without regulated substance data | 097.083 | Open (6x, EUDAMED) |
| [#18](https://github.com/zdavatz/eudamed2firstbase/issues/18) | Mapping | Duplicate languageCode in tradeItemDescription | 097.078 | Fixed v1.0.28 (merge with " / ") |
| [#29](https://github.com/zdavatz/eudamed2firstbase/issues/29) | Mapping | Legacy MDD/AIMDD/IVDD globalModelNumber + globalModelDescription | 097.116 | Closed v1.0.54 (TC narrowed 097.116 to MDR/IVDR-only) |
| [#35](https://github.com/zdavatz/eudamed2firstbase/issues/35) | Mapping | Country code table: complete 250-entry ISO 3166-1 (was 48) | G541 | Closed v1.0.49 |
| [#36](https://github.com/zdavatz/eudamed2firstbase/issues/36) | Mapping | Package levels hardcode ON_MARKET + null discontinued | 910.004, 910.005, 097.040 | Closed v1.0.49 |
| [#40](https://github.com/zdavatz/eudamed2firstbase/issues/40) | GS1 Rule | DocumentCommand: "CORRECT" support for protected fields | 097.029, 097.036, G485 | Open (blocked on GS1 confirmation: full TradeItem vs diff payload) |
| [#55](https://github.com/zdavatz/eudamed2firstbase/issues/55) | GS1 Rule | NO_LONGER base unit that is a packaging child: discontinuedDateTime shape | 910.004, 910.003, 097.123 | Open (rule contradiction; CreateMany payload sent to GS1 06.08.2026; child-GTIN reject masking fixed v1.0.100) |

Push 26.03.2026: 274 SRNs, 18,007 items → 7,009 ACCEPTED, 1,862 REJECTED. G541 mapping fixes deployed (SPP_PROCEDURE_PACK, COLOUR, BODY_WEIGHT_KG, MU999). G361 empty address fix deployed. GTIN batch filter added.

**Note on Target Market:** Pilot runs with TM=097 (Austria). The 097.xxx validation rules (097.038/039/040/020) must remain as errors — they prevent DRIFT before EUDAMED M2M errors are produced. The 756.xxx (Swiss) rules are not yet fully implemented. Only 097.040 has a Swiss equivalent (756.540). A TM=097→756 swap to bypass blocking rules is deferred.

## Screenshots

### macOS App Store (2560×1600 Retina)

Screenshots in `screenshots/macos/`:

| Screenshot | Description |
|---|---|
| `screenshot_1_main.png` | Main window — empty state with SRN input |
| `screenshot_2_running.png` | Download in progress with live log output |
| `screenshot_3_done.png` | Completed pipeline with success summary |
| `screenshot_4_swissdamed.png` | Swissdamed target with credentials and dry run |
| `screenshot_5_firstbase_creds.png` | GS1 firstbase credentials expanded |

Generated via `generate_screenshots.py` (requires Pillow).

### Windows Store (3840×2160 4K)

Screenshots in `screenshots/windows/` — light theme, Windows 11 title bar:

| Screenshot | Description |
|---|---|
| `screenshot_1_main.png` | Main window — empty state with SRN input |
| `screenshot_2_running.png` | Download in progress with live log output |
| `screenshot_3_done.png` | Completed pipeline with success summary |
| `screenshot_4_swissdamed.png` | Swissdamed target with credentials and dry run |
| `screenshot_5_firstbase_creds.png` | GS1 firstbase credentials expanded |

Generated via `generate_screenshots_windows.py` (requires Pillow).

## Dependencies

- `roxmltree` - XML DOM parsing with namespace support
- `serde` / `serde_json` - JSON serialization
- `uuid` - v4 UUID generation for catalogue item identifiers
- `chrono` - date handling
- `anyhow` - error handling
- `toml` - config file parsing
- `regex` - text processing
- `rust_xlsxwriter` - Excel XLSX generation
- `rayon` - parallel processing for Basic UDI-DI cache loading and per-device transformation
- `ureq` - lightweight HTTP client for on-demand Basic UDI-DI API fetches
- `rusqlite` - SQLite database for version tracking (bundled)
- `sha2` - SHA256 hashing for change detection
- `qrcode` - QR code generation for in-GUI WhatsApp device pairing
- `@whiskeysockets/baileys` (Node) - WhatsApp Web protocol client; runs as a subprocess in `whatsapp/`

## v1.0.118 — discarded UDI-DIs are ignored by the download and the hand-off too (05.12.2026)

The v1.0.117 filter sat in the converter only. The nightly still counted a discarded device as "changed" (its Basic UDI-DI is missing) and the hand-off asked the operator to download that Basic UDI-DI by hand — all 21 UUIDs on the list of 03./04.12.2026 were discarded. `cached_detail_discarded` now removes such devices from the change set (`Version check: …, N discarded in EUDAMED (ignored)`) and from `log/handoff/uuids.txt`.

## v1.0.117 — discarded UDI-DIs are no longer converted or pushed (30.11.2026)

EUDAMED keeps serving the detail of a UDI-DI the manufacturer has **discarded** (`versionState` = `refdata.eudamed-entity-version-status.discarded`, with `discardedDate`), while the public listing drops it. Until v1.0.116 the converter ignored that state, so a device listed and discarded on the same day was pushed to GS1 and stayed in firstbase although EUDAMED no longer has it (Basic UDI-DI 942102849MDCCB8G: 82 base units in firstbase vs 61 in EUDAMED). Every converter path now skips discarded devices (`Skip <uuid>: discarded in EUDAMED (<date>)`) and removes a stale `firstbase_json/<uuid>.json`; the new read-only command `discarded [--csv <out>]` lists all discarded details in the cache with their last Production push. Devices already in firstbase cannot be deleted through the API — their removal is GS1's call.

## License

This project is licensed under the [GNU General Public License v3.0](LICENSE).
