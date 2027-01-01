# vector2 dev

`vector2 dev` serves the app and loads it again after each change of a `.py` or
`.toml` file. The old version serves until the new one has loaded, so a mistake
in the code does not stop the server. It stops before the new one starts: when a
start hook fails, or a database or broker cannot be opened, nothing serves until
the next change.

At a change the old version gets about 1 second to finish the requests it still
answers. A request that runs longer is cut. While you try a slow request, do not
save.

```
vector2 dev [TARGET] [--host HOST] [--port PORT] [--full] [--debug [PORT]] [--debug-wait]
```

## What is loaded again

No file is ever imported again in a process that has seen it: old classes would
stay behind. On Linux, `dev` keeps processes that have imported ahead and have
started nothing, and a new version is a fork of one of them:

- one with the libraries of the app, and no file of the app;
- one that also has the files of the app that the last edit does not touch.

So a second edit in the same feature imports only that feature and the target
file. The line says it:

```
reloaded orders (3 files) in 84 ms
```

## When a fresh process is started

The line says why, such as `restarted in 610 ms: ...`:

- a package was installed or changed, or a library's file changed;
- a new file hides a library of the same name;
- an import starts a thread, or leaves a file, socket or database open;
- the processes that import ahead are not ready yet;
- forks did not load twice;
- `--full` or `--debug`, and every change on macOS and Windows.

A change of a `.toml` file forks the process with the libraries only.

If an app does something at import that a fork must not copy and that these
checks do not see, use `--full`.

## Breakpoints

`--debug` opens a port for a debugger: [debugger.md](debugger.md).

## Split app

With `[shape] kind = "services"`, a service is not started again when the edited
files belong to features it does not have, and nothing of its own features or of
`core/` imports them.

## File events

On local Linux file systems a save is seen at once. On Windows folders in WSL,
network folders and other systems, `dev` looks at the files every 200 ms.

## What prints at import

A line that a file prints when it is imported also shows when `dev` imports it
ahead, and not again on a reload that keeps it.
