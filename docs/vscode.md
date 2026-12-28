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

## Format

The button **Format** runs `vector2 format` on the project. **Format Document**
and the setting `vector2api.formatOnSave` (off at first) format one file.
All three need the module: `vector2 install format`. See [format](format.md).

## When a file is changed

Only after a click. Only a file inside the project, saved, and with the text
that was checked. The change can be undone, is saved, and the check runs again.
It is not checked before it is made.
