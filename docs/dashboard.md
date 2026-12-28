# The dashboard: Pulse in the terminal

```
vector2 install dashboard
vector2 dashboard [--app FILE] [--flavor F] [--routes-every SECONDS]
```

Run it in the folder of the app, as the user who runs the app. The app needs:

```toml
[pulse]
enabled = true
```

It shows requests each second, 5xx and 4xx answers, slow ones, percentiles,
requests in flight, memory, the processor (100 % is one core), the routes (slowest p95 first) and the kept
requests. Ctrl+C quits.

## Where the numbers come from

The dashboard loads no app and opens no port. It runs two commands:

- `vector2 pulse --follow --json` for the numbers of each second and the kept
  requests. Kept requests are errors, slow ones and samples, not all requests.
- `vector2 pulse --json` for the routes, since the workers started. It runs at
  the start, on Enter, and every 30 seconds (`--routes-every`, `0` for never).
  Each run imports your app. Code that runs at import runs each time.

A number that nothing measured is shown as `-` or `not there`. Jobs, events,
databases and streams are `not there`: `pulse` does not measure them.

Without a running app it says so and shows no zeros. After 5 seconds without
numbers it says `STALE`.

## Terminal

- Made for 80 columns and more. Signs outside ASCII are shown as `?`.
- `NO_COLOR=1` draws without color.
- When the output is no terminal (a pipe, a file, `TERM=dumb`), it writes plain
  lines.
- A slow terminal never slows the app. What cannot be written in time is
  dropped, and `dropped here` counts the lines this program did not take.
- Text of the app is cleaned of control characters before it is shown.
