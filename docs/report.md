# `vector2 report`: help to make the engine better

Something failed in the engine, or the app got slower without a reason? This command writes
what its maker needs to find it. **Nothing goes out by itself.** You read the text, and send it or paste it into an
[issue](https://github.com/kishore-bot/Vector2Api/issues/new?template=report.yml), or you do not.

```bash
vector2 report                    # print it, best while the app is running
vector2 report --save report.md   # write it into a file
vector2 report --send             # show it, ask, and send it after a typed yes
vector2 report --clear            # forget the kept failures
```

## Sending it

`--send` prints the whole text, asks for a line of your own words, and sends both only when
you type `yes`. It needs a terminal, so no program and no coding agent can do it for you. It
goes to the server of the maker of Vector2API, without an account and without your name. The
server keeps the newest 500 reports for at most 180 days, and no address with them. Until
that server is open, the command says so; an issue works at any time, but it is public.

## What is in it

- **Where it runs:** the versions of Vector2API and Python, the system, the number of
  processors, the flavor, and which modules of Vector2API are in use.
- **Failures** of the engine and its modules: the kind of the error, the file and line inside
  the engine, how often, and when first and last.
- **Speed,** with the module `pulse` and an app that is running: requests, answers with 5xx,
  memory, processor, the five slowest routes, and whether the last five minutes were slower
  than the five before.

## What is never in it

The names of your app, its routes, classes and files; messages of errors; values, rows,
bodies, addresses, secrets. A route is `GET no. 1`. Failures of your own code or of another
library are only counted: look at the [log](logs.md) for them.

## Where the failures come from

A served app keeps them in `.vector/faults/`, on this computer only: at most 64 kinds, each
with a count. A failure that comes all the time is written once in a second, so it costs
nothing. Git ignores the folder. Where it cannot be written, as in a read-only container,
nothing is kept.

For the speed, set this up before it happens:

```bash
vector2 install pulse
```

```toml
[pulse]
enabled = true
```
