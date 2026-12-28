# VS Code

The extension in `editors/vscode` runs your app, shows its routes, calls them
and shows what `vector2 check` found. It uses the `vector2` of the project's
`.venv`. How to build and install it: [its README](../editors/vscode/README.md).

## Suggestions

The second view lists the problems by kind, with a number on the view. A line
has **Show**, **Fix** (only when a change may be made now) and **Ignore with a
reason** (only for warnings about circles; it writes
`# vector2: allow CODE REASON` above the line).

The tab **Advisor** of Vector Studio shows one of them with why, the ideas, a
drawing of a circle, the change as a diff with **Apply**, and **Copy for my AI
agent**.

The same tab has **Connect an AI**, **Show what is sent** and **Explain with AI**
([advisor](advisor.md)).

## Agents

The tab **Agents** of Vector Studio shows the runs of your app's agents while
they run; a click opens the steps. In the flavor `dev` it also lists which tools
a coding agent asked of `vector2 context`, how long each took and whether it
worked. What is needed and what is kept: [ai](ai.md#see-what-an-agent-does).

## App

The tab **App** of Vector Studio shows what runs (address, flavor, versions,
workers, modules, last reload) with **Run**, **Stop** and **Restart**, six charts
of the last 5 minutes (CPU, memory, requests and errors a second, p95 time,
requests in flight) and the newest 200 requests that Pulse keeps. CPU 100 % is
one core fully used. No value of `vector.toml` or `secrets.toml` is shown.

The numbers need the module `pulse` and, in `vector.toml`:

```toml
[modules]
use = ["pulse"]

[flavors.dev.pulse]
enabled = true
sample_every = 1   # keep every request, not only errors and slow ones
```

`vector2 new` writes this for the flavor `dev` when the module can be had.

## Logs

The tab **Logs** holds the newest 2,000 lines of the app. It follows the end
until you scroll up. **Pause**, **Clear**, **Copy**, **Wrap**, **Compact** and
**Restart** are beside one query box:

| Term | Shows |
| --- | --- |
| `level:warning` | this level and higher |
| `logger:shop` `message:tea` `route:/shop` | lines that contain it |
| `request:ID` | the lines of one request |
| `age:5m` | the last 5 minutes (`s`, `m`, `h`, `d`) |
| `is:error` `is:traceback` | errors; lines with a traceback |
| `tea` | a word without a key searches the message |

`-` in front means "not". The same key twice is "or", two keys are "and". There
are no patterns and no brackets. A line with an error has **Ask the assistant**:
it fills in the question of the tab Advisor and sends nothing.

## Inspect

The tab **Inspect** looks closer at the running app. It works only with the
flavor `dev`. The part **Requests** has a time line and a list of the last
minute, the last 5 minutes or all requests that are kept. Choose a request to
see its route, status, outcome, time by part and log lines. A part within another
is counted there too. Database time and the names of queries are not recorded,
and no header and no body is kept.

**Slow code** has the button **Look for 10 seconds**. It runs `vector2
profiler` (module `profiler`, [pulse] enabled) and lists the 20 functions with
the most own CPU time, those of the app first, libraries marked. A click on a
file of the project opens the line. The app must get requests during that time.
On Windows this is not yet proven, see [the profiler](profiler.md).

**Jobs** shows the background jobs of the module `jobs`: name, state, tries,
next time, the class of the last error and the id. Never the input of a job. The
list is read when the part is opened, on **Refresh** and every 5 seconds while it
is open (not while **Pause** is pressed); each read loads the app. **Run again**
and **Remove** stand on failed jobs only, and **Remove** asks first. Scheduled
runs are not listed apart.

**Database** shows the tables of the app, their columns and indexes, and the
newest rows, as `vector2 db rows` gives them ([Database](database.md)). It reads
when you choose a table and on **Refresh**, and writes nothing. A table with a
tenant asks for one first; personal data shows only after **Show personal
data**, off again with each table. It reads the database `[db]`,
and no other `[db.NAME]`.

## Format

The button **Format** runs `vector2 format` on the project. **Format Document**
and the setting `vector2api.formatOnSave` (off at first) format one file.
All three need the module: `vector2 install format`. See [format](format.md).

## When a file is changed

Only after a click. Only a file inside the project, saved, and with the text
that was checked. The change can be undone, is saved, and the check runs again.
It is not checked before it is made.
