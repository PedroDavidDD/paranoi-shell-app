# Paranoi music player improvements

Objective: remove control latency first, then add honest navigation over generated audio while preserving Gentle/Paranoi Shell's design system.
Branch: `paranoi` (app) + `windows-native` (player). Delivery: `ask-on-risk`; forecast ~700 authored changed lines. Test runners: `pytest`, `cargo test`.

## Specs

S1. Fix the severe delay in all player controls before implementing the remaining player improvements.

S2. Add a progress bar that can move backward or forward through generated audio, plus `-10 s` and `+10 s` controls.

S3. Add a dropdown that shows the pieces generated during the current session and lets the user play them again.

S4. Disable **Next** visually when there is no other generated piece.

S5. "importante seguir mismo estilo de diseño de la app"

S6. Runtime verification must use an isolated Gentle/Paranoi Shell instance and may control the PC, without interacting with the user's real running app.

## Tasks

- T1 — S1 — inline — complete — persistent `ctl-session`; commit `e23e159` (444 Python tests passed).
- T2 — S1 — inline — in progress — the app reuses one `ctl-session` (commit `fix(music): keep one control session open`); commit `e4f11b30`; the app compiled in CI (run 51162626741); clippy, fmt and tests pending in run 51165628107.
- T3 — S2-S4 — inline — dropped — deferred by L6 in favor of a separate YouTube player.
- T4 — S2-S6 — inline — dropped — deferred by L6 in favor of a separate YouTube player.

## Log

L1. "> Lee en Engram las memorias #4459 y #4458 del proyecto 08-react-hours-payment y continúa con las mejoras del reproductor.\n\n- **#4459:** estado general, con qué está instalado, dónde está cada repo y qué falta comprobar.\n- **#4458:** tu pedido, con las causas del retraso que ya medí y los archivos que"

L2. "y tambine añades feature apr aver la lsita de las canciones con un desplegable"

L3. "importante seguir mismo estilo de diseño de la app"

L4. "recuerda qeu hablamos dle gentle"

L5. "si admeas, de añades feature apr aver la lsita de las canciones con un desplegable . PERO LO IMPORANTAEE PRIMERO ES arreglar el delay que existe , lo peudes probar contorlando la pc"

L6. "ok enteonces si demoras arot noe s necesario implemtnar features de momento"

Evidence: the app opens a new `gentle-stream ctl` process for every action (`crates/app/src/features/music/client.rs`), while the Python daemon already supports multiple requests per authenticated connection (`src/gentle_stream/daemon.py`). A persistent JSONL control subprocess can reuse that connection without duplicating the private multiprocessing protocol in Rust.

Evidence: repeated commands through `ctl-session` measured 1.4–1.9 ms after warm-up, versus the previously measured 540–630 ms process-per-command path.

Next: finish T2, compile in CI after explicit remote authorization, then test an isolated packaged app.

2026-12-22 review of the T2 draft, fixed before committing: a lost or late answer re-sent the request (`next` could run twice); `mood`/`start` held the shared session for up to 120 s; players without `ctl-session` cost two processes per request; an open session would lock the player's files during install/remove on Windows. `ARCHIVE` now pins `e23e159`, so gentle-stream must be pushed before the app.

Evidence: installed 0261f70 exits 2 on `ctl-session`; the new session answers two requests and exits 0 on EOF; the stand-in scripts of the Rust test behave as expected under cmd.exe. Python suite: 443 passed, 30 skipped, 1 failed (`ambient-procedural`, a render-speed threshold; fails again alone, in code this work does not touch). Rust code not compiled yet.

Risk: item 4 (shared session across threads) and item 5 (pinned player version). Independent verification pending once CI compiles.

Next: authorized push of gentle-stream-windows, then of the app; read CI; update the user's player; test in an isolated app.

2026-12-22, after the push: gentle-stream-windows is at `e23e159` and the app at `fe58b601`, both pushed. The user's player was reinstalled and answers `ctl-session`.

Next: read run 51165628107; the user tries the installed app; independent verification (items 4 and 5).
