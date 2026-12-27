# guard

`vector2 guard check` lists what a change does that a person should know.
`vector2 guard setup git --write` makes `git commit` run `vector2 guard gate`:
`refuse` findings stop the commit, `ask` findings stop it until a person runs
`vector2 guard grant` in a terminal (that staged change, once, 10 minutes).

## What it proves

For the change it looked at: none of the rules of `vector2 guard rules` found
something new, or a person at a terminal allowed exactly that change.

## What it cannot do

An agent with a free shell runs as you. It can commit with `--no-verify`,
remove or edit the hook or this program, make itself a pseudo terminal and type
`APPROVE`, write the files in `~/.local/state/vector2/guard/`, or change Git.
The hooks of the agents read the visible text of a command only. A sandbox that
lets the agent write only in the project keeps it from the state, not from the
rest. Rules that hold against an agent belong on a server it cannot write to:
run `vector2 guard check --base main` there.

## Which rules count

`vector.guard.toml` is read from the commit that a change is compared with, so
a change cannot bring the rules that judge it. During a task, `check` compares
with the commit at the start of the task, so that commits of the agent stay in
view, also in its rules. Rules that a person changes and commits during a task
reach `check` only after `vector2 task end` and a new `vector2 task start`. The
gate of a commit compares with `HEAD` and reads the rules from there.

## Settings

A changed key in any section of `vector.toml` is told, also in the app's own
sections. Quiet are only `[openapi]` `title`, `version` and `description`,
`[compression]`, `poll_ms` of `[jobs]` and `[events]`, a lower limit and a
narrower CORS.

## What it does not see

- The `before` hook does not stop an edit of the guard's files or of a file
  outside the task; `check` and `gate` find both afterwards.
- A changed expected value in a test.
- Limits set in code on `Server` or `Feature`.
- Keywords passed as `**options`, and marks used under another name
  (`q = query`).
- Guards in a variable whose content changes (`guards=GUARDS`).
- A unit that moves into a file that was there before, or a file that is moved
  while all its classes and functions get new names.
- SQL whose parts are collected in a list variable and joined later, or that
  comes from another function or file.
- A request to an address that comes from the caller.
- Package sources replaced in `.cargo/config.toml` or `pip.conf`.
- Files that Git ignores.

The rules read Python, `vector.toml`, package lists and file names. They do not
follow values through the program, and they do not judge whether code is right.
