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

The `before` hook does not stop an edit of the guard's files or of a file
outside the task; `check` and `gate` find both afterwards. Not seen at all: a
changed expected value in a test, limits set in code on `Server` or `Feature`,
route options passed as `**options`, and a request to an address that comes
from the caller.

The rules read Python, `vector.toml`, package lists and file names. They do not
follow values through the program, and they do not judge whether code is right.
Files that Git ignores are not looked at.
