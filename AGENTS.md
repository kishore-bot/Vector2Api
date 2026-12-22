# Vector2API: instructions for any AI tool

This file is the entry point for Claude Code, Codex, Copilot and any other AI tool.

## Every chat, first steps

1. Read [.vector2docs/START.md](.vector2docs/START.md).
2. Read [.vector2docs/PHASES.md](.vector2docs/PHASES.md). It is the only status tracker.
3. Resume the first phase that is not DONE. Its earlier phases must be DONE with a record.
4. Use recorded evidence in `.vector2docs/records/`, never chat memory alone.

## Codex model preferences

- Use GPT-6.3 Astra as advisor and technical lead for planning, architecture, delegation and final review.
- Assign implementation, debugging and test code to the latest available Sol model.
- Use a lower-cost model such as GPT-6 Luna for routine work such as file searches, running checks and summarizing results.
- Check model availability before delegating. If a preferred model is unavailable, disclose any substitution.

## Rules

- The old "Vector Time" project was removed on purpose. Never restore it. The git tag `vector1-final` is for reference only (read with `git show vector1-final:<path>`).
- The owner's raw notes are in `.vector2docs/reference/VECTOR-IDEAS-ORIGINAL.txt`. That file is private and exists only on the owner's PC: never edit, commit or push it. The plan and the docs win over the notes.
- Build for Linux first. Builds run in WSL Arch Linux (`wsl -d archlinux`), under `~/vector2`, not `/mnt/c`.
- Do not commit, push or publish unless the owner asks.
- Keep token use low. Read only the docs the current phase needs. Prefer small, focused edits.
- Do not touch `.vector2docs/reference/`, `LICENSE`, or files outside the current phase.
- Never write the owner's name, email or location into any file.
- A phase is DONE only with real commands and real output in its record, failures included.
- Do not create nested `AGENTS.md` files.

## Where things are

| Path | Content |
| --- | --- |
| `.vector2docs/` | Design docs 01 to 12, `IDEAS.md`, `PHASES.md`, `START.md` |
| `.vector2docs/records/` | One record per finished phase (`Pxx.md`) |
| `crates/`, `native/`, `python/`, `tests/` | Code (created from P01) |
| `../Vector Test/Test 3/` (not in git) | Speed test: load client and the servers we compare with. `Test 1` and `Test 2` are old evidence, never change them |
