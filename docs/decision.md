# Project decisions

Install the Context module to record why the code is the way it is. Run these commands inside the project's Git checkout.

~~~sh
vector2 install context
vector2 decision add "Refunds are retained" --why "Reconciliation compares each refund with its payment." --about Orders.refund
vector2 decision list
vector2 decision confirm 0001
~~~

Use one or more `--about` options to name Python declarations. Use a dotted module name when a short name identifies several declarations. The command reads source without importing the app. It stores a SHA-256 hash of each declaration in the Markdown file under `docs/decisions/`.

`list` marks a decision stale when its declaration changed, disappeared, or became ambiguous. An active stale decision or broken file gives exit code 1. After reviewing the current code, `confirm` records its current hashes. When an old decision no longer applies, add one with `--replaces 0001`. Use `--kind lesson` to record a lesson.

The Context MCP server shares those files. It presents the notes as project data. Keep credentials out of titles and reasons.
