# Paranoi YouTube player

Objective: add a YouTube audio mode inside the existing Music popover, backed by mpv + yt-dlp, with exclusive playback against gentle-stream and one rollback-friendly commit per repository.
Branch: `paranoi` (app). Delivery: `ask-on-risk`; forecast ~600 authored changed lines. Test runner: `cargo test`; runtime: isolated packaged app.

## Specs

S1. "implementa eso y me avisa cuando ya esté implementado y ya pueda usarlo"

S2. Allow switching between the current original Gentle generative mode and a YouTube-specialized mode.

S3. Never allow the Gentle player and YouTube player to play at the same time.

S4. Prefer the fastest and simplest UI between a mode switch and a separate specialized YouTube icon.

S5. Use yt-dlp for YouTube resolution and add any additional playback tool required.

S6. Keep the change in an independent Conventional Commit so it can be rolled back.

S7. Preserve the existing Paranoi/Gentle design system and localized UI conventions.

S8. Remove the square stop button (`[]`) only in YouTube mode (keep it in Gentle mode) and place the YouTube playlist/history toggle button in its spot; clicking the YouTube header title also toggles the list.

S9. Provide a persisted numbered YouTube playlist/history starting by default with `a little faster by tomorrow` and `廻廻奇譚 - Eve MV(Live Film ver)`, highlighting the currently playing track in the primary accent color, with `.txt` import/export and item removal.

S10. Resolve each search to its best single match (`ytsearch1`), advance automatically to the next track in the list when one finishes, and make `Next` advance through the list and disable on the last track (no cache; resolve with `yt-dlp` on each change).

## Tasks

- T1 — S2-S5 — inline — compiled, `153976eb`, tests pending in CI — implement a local mpv JSON-IPC controller using yt-dlp, including exclusive-mode handoff and focused tests; commit pending.
- T2 — S4,S7 — inline — compiled, `153976eb`, not seen running — add a mode switch inside the existing Music popover and localized controls; commit pending.
- T3 — S1-S7 — inline — verified in CI `51165628107` (`fe58b601`) and tested by user in installed app — install runtime tools, run checks, package via CI, and test in an isolated app.
- T4 — S8-S10 — inline — committed locally (`bfe944c8`), awaiting authorized push & CI — add YouTube numbered playlist/history (with 2 defaults, `.txt` import/export, primary-color active row), replace square stop button in YouTube mode with list toggle (+ clickable title), auto-advance on track finish, and disable Next on last track.

## Log

L1. "ok implementa eso y me avisa cuando ya esté implementado y ya pueda usarlo y cambiar el modo que tien actualmente de gentle normal iorginal y el modo otuube con un switch. Udiado con combinar canciones a la vez. Debe tener un flag para cambiar uno u otro  o mas facil replicar y agregar o troicono pero de yotube especialziado y ya. Depende de ucal veas mas rapdioy facil.  Subes en un commit por si hay rollback posible"

Decision: use a mode switch inside the existing Music popover. This is faster and safer than wiring a second title-bar entity because one `Music` owner serializes the handoff and guarantees exclusivity. mpv owns playback/queue/seek through local JSON IPC; yt-dlp resolves YouTube URLs/search. Starting either mode pauses the other before playback.

Risks: item 5 (new runtime dependencies: mpv and yt-dlp) and item 4 (exclusive-mode ordering). Independent verification is required after the change's own checks.

Next: define and test the mpv command/IPC contract before UI code.

L2 (2026-12-22). "si no hay problema avanza tambien el oyutube rapido"

T1/T2 written: `crates/core/src/youtube.rs` (targets, IPC lines, state), `features/music/youtube.rs` (mpv process and IPC), switch, seek bar, ±10 s, next (disabled at the end of the queue), locales and docs. Exclusivity: `exclusively` pauses the other player before either starts, and the poll pauses the inactive one if both are heard. Stop cancels a search in progress.

Evidence: locale check passes. No Rust toolchain here, so compile, clippy, fmt and tests are pending in CI. Not run against a real mpv or YouTube: mpv and yt-dlp are not installed.

Known limit: if the app crashes, mpv keeps playing until it is closed by hand.

Next: authorized push, CI, install mpv and yt-dlp, test in an isolated app, independent verification of items 4 and 5.

2026-12-22, after the push: run 51162626741 built the installer; its test job failed only because `use super::*` brought gpui's `test` attribute into a plain test module, plus formatting. Fixed in `fe58b601`, pushed; run 51165628107 was in progress.

Evidence: the same mpv flags and IPC commands, sent by a script at volume 0, found 10 results in 8 s; pause, +10 s, seek to 50% and next worked; a bad link went back to idle; quit left no process.

Next: read run 51165628107; the user tries the app (exclusivity, seek, stop during a search); independent verification.

L3 (2026-12-22). "ok veo qeu funciona pero no veo la lsita o hisotrail  o como funciaon eso porque aplasto para \"next result\" y no sale nad se vuevle a buscar y reproducir de 0.  pero no debeir si no hay mas musicas. admea,s la lista o hisotrial de  de musicas no salen: EL defecto quiero a little faster by tomorrow y 廻廻奇譚 - Eve MV(Live Film ver) . Al selecionar el nombre del titulo  y el boton de \"[]\" cuadrado quitalo porque no tiene funcionalidad util"

L4 (2026-12-22). User clarifications:
- Remove `[]` stop button only in YouTube mode (keep it in Gentle) and place the playlist/history button in that spot; clicking the header title also toggles the list.
- Numbered playlist with default songs (`a little faster by tomorrow`, `廻廻奇譚 - Eve MV(Live Film ver)`), active track highlighted in primary color, `.txt` import/export, auto-advance when a song finishes, and `Next` advances through the list and disables on the last song.
- Cache preference: "Sin caché: resuelve con yt-dlp en cada cambio (~3-5s por canción, pero más simple)".

L5 (2026-12-22). "el preview  tambien agregale aentoences aora que existe el historail"
Added Previous (`|<`, `SkipBack`) control for YouTube playlist (disabled on first track), centered transport row with full-width volume row below, and `/gentle:music prev`.
