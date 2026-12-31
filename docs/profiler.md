# The profiler: where the CPU time goes

```
vector2 install profiler
vector2 profiler [--pid PID] [--seconds N] [--rate HZ] [--json]
```

It samples one running worker and writes a report: the functions with the most CPU time, in themselves
and with what they call. A function is one row, with its busiest line. The
number with what it calls can be too high for a function that calls itself.

## The sampler

On Python 3.15 and newer it is `python -m profiling.sampling`; nothing else is
needed. On 3.13 and 3.14 it is the program [py-spy](https://github.com/benfred/py-spy)
(MIT licence, tried with 0.4.4), which Vector does not install:

```
python -m pip install py-spy      # or: uv pip install py-spy
```

The profiler looks for it beside itself and in `PATH`. The command, the report,
the limits and the JSON line are the same. py-spy stops the process for a moment
at each sample: on a busy server lower `--rate`, such as `--rate 100`.

## The limits

- Off until you run it. A run lasts 10 seconds, at most 60, in every flavor.
- One run at a time in an app folder.
- It opens no port and answers no client. Only a process of your own is
  sampled.
- The report and the samples are in `.vector/profile/`, readable by you only.
  The newest 20 of each stay. They hold paths and function names of your code.

Run it in the folder of the app. With one worker and `[pulse] enabled = true`
it finds the process itself; otherwise give `--pid`.

`--json` prints one line in place of the report: the 20 functions with the most
time in themselves, those of the app first, each with `library`. Code outside
the app folder and in its environment is a library.

In Vector Studio: tab **Inspect**, part **Slow code**, button **Look for 10
seconds**. The app must get requests during that time.

## Windows

With Python 3.15 it works on Windows 11 with a running app, without administrator rights, for a
process of the same user (tried with Python 3.15.3). Now and then the sampler
cannot read the line of a call; the function then shows another of its lines, or
line 0.

## What is not there

- Rust frames of the engine.
- A split by route: the samples carry no route.

## When the sampler is refused

Linux may forbid one process to read another. Set
`kernel.yama.ptrace_scope = 0` while you measure, or give the Python of the
environment the right `CAP_SYS_PTRACE`. With py-spy the right goes to its
program: `sudo setcap cap_sys_ptrace+ep "$(which py-spy)"`. Do not run the
profiler with `sudo`: it samples only processes of the user who runs it. On
macOS py-spy needs root, so there the profiler needs Python 3.15. The profiler
changes no system setting.
