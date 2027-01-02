# Sandbox: run code that nobody has checked

The module `sandbox` runs Python text, for example what a model wrote, in its own
isolated process. It works on Linux only.

```toml
[modules]
use = ["sandbox"]

[sandbox]
permission = "code:run"   # needed for the tool of an agent
# seconds = 5  memory_mb = 256  output_bytes = 65536  runs = 4  python = "/usr/bin/python3"
```

## As a tool of an agent

```python
@agent("Do the calculations.", tools=["sandbox:python"])
async def ask(self, question: str) -> Agent:
    ...
```

Only a user with `[sandbox] permission` gets the code run. Each run waits for a
yes to exactly that code, so the app needs a database. To run without a yes, name
it: `auto=["sandbox:python"]`.

## From your own code

```python
@command(allow="code:run")
async def calculate(self, code: str, sandbox: Inject[Sandbox]) -> str:
    done = await sandbox.run(code)
    return done.stdout.decode(errors="replace")
```

`runs` is shared: while another tenant used the sandbox in the last hour, a
tenant that holds a place already does not get the last free one.

Here the route says who may enter. `done` has `returncode`, `stdout`, `stderr`,
`timed_out`, `truncated` and `ok`.

## What the code gets

- The standard library only. No package and no file of the app.
- New user, mount, network, process, IPC and host name namespaces (`clone3`).
- A private root (`pivot_root`): the system folders and the interpreter,
  read-only (`mount_setattr`); the folder of the app, the folder the server runs
  in, installed packages, `/usr/src`, `/usr/local/src` and `/usr/local/etc` are
  hidden; an app made with `config=` is refused, as its folder is not known; an empty working folder of 64 MiB in memory. No `/proc`, `/home`,
  `/etc` files of the host.
- The code is no argument of the process, which every user of the host could
  read: the interpreter reads it from a sealed file in memory.
- No environment variable, no open file or socket of the server
  (`close_range`), no rights (`no_new_privs`).
- One process and one thread, and no socket of any kind (`seccomp`).
- Limits of time, memory and output (`rlimit`, and a clock outside). The process
  is killed at the end, when the caller stops waiting and when the server stops
  (`pidfd`, `PR_SET_PDEATHSIG`).

## When it refuses

It needs Linux 5.12 or newer and user namespaces for the server's process. Some
containers and distributions turn them off. Then, and on Windows or macOS, `run`
raises `E_UNAVAILABLE` and nothing of the text runs. There is no weaker mode.

Ubuntu turns them off for all programs without an
[AppArmor profile](https://ubuntu.com/blog/ubuntu-23-10-restricted-unprivileged-user-namespaces)
that has the rule `userns,`. Give one to the Python of your app only. The switch for the whole
computer, `kernel.apparmor_restrict_unprivileged_userns=0`, opens it for every program.

The kernel is still shared with the host. Against somebody who has a fault of the
kernel to use, run the app in a virtual machine of its own.

The rest of `/usr` can be read: keep no secret there, and no part of the app
outside its own folder.
