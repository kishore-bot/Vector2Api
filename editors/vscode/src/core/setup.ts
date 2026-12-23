// What Studio's setup card says when the `vector` CLI cannot run. Pure, so it is unit tested.

export type SetupAction = "pickCli" | "createVenv" | "openSettings" | "reopenWsl" | "reload" | "showOutput";

export interface SetupCard {
  kind: "ok" | "no-project" | "cli-missing" | "wsl-needed" | "load-failed";
  title: string;
  detail: string;
  hint: string; // one more line: the exact command to try
  actions: SetupAction[];
  where: string; // "Windows", "WSL (archlinux)", "Linux", ...
}

export interface SetupInput {
  platform: string; // process.platform of the extension host
  remoteName: string | undefined; // vscode.env.remoteName: "wsl", "ssh-remote", ... or undefined
  distro: string; // WSL_DISTRO_NAME of the extension host, "" when none
  root: string | undefined; // the project folder
  cli: string; // the CLI the extension runs: a path, or "vector" from the PATH
  cliSetting: string; // vector2api.cliPath, "" when not set
  venv: { dir: boolean; windowsCli: boolean; linuxCli: boolean }; // what .venv holds
  pyproject: boolean;
  problem: "cli-missing" | "load" | undefined; // from the last `vector explain`
  problemText: string;
}

export function isWslPath(root: string): boolean {
  return /^\\\\wsl(\$|\.localhost)\\/i.test(root) || /^\/\/wsl(\$|\.localhost)\//i.test(root);
}

export function whereLabel(platform: string, remoteName: string | undefined, distro: string): string {
  if (remoteName === "wsl") {
    return distro === "" ? "WSL" : `WSL (${distro})`;
  }
  if (remoteName) {
    return `remote (${remoteName})`;
  }
  return platform === "win32" ? "Windows" : platform === "darwin" ? "macOS" : "Linux";
}

export function setupCard(input: SetupInput): SetupCard {
  const where = whereLabel(input.platform, input.remoteName, input.distro);
  if (!input.root) {
    return { kind: "no-project", title: "Open a Vector2API project", detail: "Open a folder with vector.toml at its top. Make one with: vector new my_app", hint: "", actions: [], where };
  }
  const local = input.platform === "win32" && input.remoteName === undefined;
  // A Linux .venv (bin/vector) seen from Windows, or a folder that lives inside WSL: the CLI must run in WSL.
  // Only while the CLI does not run: a working vector2api.cliPath (this card's own advice) clears it.
  if (local && input.problem === "cli-missing" && (isWslPath(input.root) || (input.venv.linuxCli && !input.venv.windowsCli))) {
    return {
      kind: "wsl-needed",
      title: "This project runs in WSL",
      detail: isWslPath(input.root)
        ? "The folder lives inside WSL, but VS Code runs this extension on Windows, where the Linux vector CLI cannot start."
        : "Its .venv was made on Linux (.venv/bin/vector), so Windows cannot run it.",
      hint: "Reopen the folder in WSL (needs the WSL extension), or set vector2api.cliPath to a Windows vector.exe.",
      actions: ["reopenWsl", "pickCli", "openSettings"],
      where,
    };
  }
  if (input.problem === "cli-missing") {
    const venvHint = input.platform === "win32" ? ".venv\\Scripts\\vector.exe" : ".venv/bin/vector";
    let detail: string;
    if (input.cliSetting !== "") {
      detail = `The setting vector2api.cliPath points to ${input.cliSetting}, and nothing runs there.`;
    } else if (input.venv.dir) {
      detail = `The project has a .venv, but no ${venvHint} in it, and no vector on the PATH.`;
    } else {
      detail = `No ${venvHint} in the project, and no vector on the PATH.`;
    }
    return {
      kind: "cli-missing",
      title: "The vector CLI was not found",
      detail,
      // Vector2API is not on PyPI, so neither `uv sync` nor a bare venv would give a working CLI.
      hint: "Create .venv makes .venv and installs Vector2API into it from a wheel (.whl) or a checkout folder that you pick.",
      actions: ["pickCli", "createVenv", "openSettings"],
      where,
    };
  }
  if (input.problem === "load") {
    return {
      kind: "load-failed",
      title: "The app did not load",
      detail: input.problemText,
      hint: "The routes below are from the last load that worked. Fix the code and save, or reload.",
      actions: ["reload", "showOutput"],
      where,
    };
  }
  return { kind: "ok", title: "", detail: "", hint: "", actions: [], where };
}

/** What Create .venv runs, as `python -c VENV_SCRIPT <wheel or checkout>` in the project folder: one
 *  Python process, so it needs no shell syntax (PowerShell, cmd and bash differ). On a failure it
 *  waits for Enter, so the terminal keeps the error on screen. */
export const VENV_SCRIPT = [
  "import os, subprocess, sys, venv",
  "try:",
  "    print('Making .venv with Python ' + sys.version.split()[0] + ' ...', flush=True)",
  "    venv.create('.venv', with_pip=True)",
  "    py = os.path.join('.venv', 'Scripts' if os.name == 'nt' else 'bin', 'python')",
  "    code = subprocess.call([py, '-m', 'pip', 'install', '--disable-pip-version-check', sys.argv[1]])",
  "except Exception as error:",
  "    print(f'Could not make .venv: {error}', flush=True)",
  "    code = 1",
  "print('Done. Vector Studio reloads now.' if code == 0 else f'Stopped with code {code}.', flush=True)",
  "if code != 0:",
  "    try:",
  "        input('Press Enter to close this terminal.')",
  "    except EOFError:",
  "        pass",
  "sys.exit(code)",
].join("\n");
