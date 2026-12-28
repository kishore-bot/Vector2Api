# The profiler: where the CPU time goes

```
vector2 install profiler
vector2 profiler [--pid PID] [--seconds N] [--rate HZ] [--json]
```

It samples one running worker with `python -m profiling.sampling` (Python
3.15) and writes a report: the functions with the most CPU time, in themselves
and with what they call. A function is one row, with its busiest line. The
number with what it calls can be too high for a function that calls itself.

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

The sampler of Python (`profiling.sampling attach`, 3.15.3) was tried on Windows
11: it reads another process of the same user without administrator rights.
`vector2 profiler` as a whole was not run on Windows with a running app, so it
is not proven there.

## What is not there

- Rust frames of the engine.
- A split by route: the samples carry no route.

## When the sampler is refused

Linux may forbid one process to read another. Set
`kernel.yama.ptrace_scope = 0` while you measure, or give the Python of the
environment the right `CAP_SYS_PTRACE`. The profiler changes no system setting.
