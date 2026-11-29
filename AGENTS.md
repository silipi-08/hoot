# Hoot: Kerem's local fork (read before working)

This checkout is Kerem's personal Windows fork of Coucou, shown on screen as **Hoot** with an owl mascot. `CLAUDE.md` is upstream's general guide; this file covers what is specific to this fork.

**Read first:** `D:\ObsidianMEMORY\HAFIZ\projects\hoot\ozet.md` (Turkish). It has what was built, the build recipe, Kerem's decisions, approaches that already failed, and the open tasks. Feature details: the "Coucou sohbeti kasada" item in `D:\ObsidianMEMORY\HAFIZ\notes\kisisel\bilgisayar-ve-yazilim.md`.

## Rules
- Work on the local `hoot` branch. Never commit to `main` (it tracks upstream) and never push; there is no remote for `hoot`.
- Only `windows/` is used (Tauri: Rust in `windows/src-tauri`, TypeScript in `windows/src`). Do not touch `NotchBuddy/` (macOS).
- On screen the name is Hoot. File paths, the settings folder, the product id and the "OK Coucou" wake word keep the old name; do not rename them.
- Anything a build step downloads goes to `D:\karantina` and is inspected before use. New downloads go to drive D.
- Before calling something done, run the checks from `windows/`: `npx tsc --noEmit`, `npm test` (572/573 expected; the "strings.json is what the generator makes of the Mac's catalog" test failed before Kerem's changes), and `cargo test --workspace` in `src-tauri` inside the `D:/BuildTools` vcvars64 environment. Say which checks you ran and their results.
- Build and install steps are in the summary note. Do not install over `D:\Uygulamalar\Coucou` without Kerem asking.
- Commit finished work to `hoot` with a clear message, so Kerem can tell your changes apart and roll them back.
- **Log every piece of work (required, Kerem's rule).** After each piece of work, and before you tell Kerem it is done, add an entry at the top of `D:\ObsidianMEMORY\HAFIZ\projects\hoot\calisma-gunlugu.md`, right under the `<!-- yeni kayıtlar buranın altına -->` line, in Turkish, following the format described at the top of that file: heading `## YYYY-MM-DD HH:MM · <agent / model> · <short label>` (take the time from `Get-Date`), then what was done, commit hash, checks run with results, what was tried and failed, what is still open. Never edit or delete other entries. If open tasks changed, also update the "Doğrulandı" and "Açık işler" sections of `projects\hoot\ozet.md`. If you cannot write to that file, say so to Kerem instead of skipping it silently.
- Kerem writes in Turkish; answer in Turkish.
