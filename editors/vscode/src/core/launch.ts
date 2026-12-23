// The debugpy launch configuration for `vector dev`. Pure, so it is unit tested.

// With the project's Python it runs the CLI as a module (`python -m vector2.cli.main`), which works
// on every system. `program` is only right where `vector` is a Python script: on Windows it is
// vector.exe, which debugpy cannot run.
export function launchConfiguration(
  name: string,
  cli: string,
  python: string | undefined,
  target: string,
): Record<string, unknown> {
  const start = python ? { module: "vector2.cli.main", python } : { program: cli };
  return {
    name,
    type: "debugpy",
    request: "launch",
    ...start,
    args: ["dev", target],
    console: "integratedTerminal",
    cwd: "${workspaceFolder}",
    justMyCode: false,
  };
}
