"""Install project-scoped MCP configuration after checking a local server."""

import json
import shutil
import sys
import warnings
from pathlib import Path

from vector2.cli import agent_config, agent_files, agent_hook, agent_probe
from vector2.devtools.guard import store as guard_store
from vector2.devtools.guard.policy import Policy
from vector2.devtools.guard.guard import Guard
from vector2.core.errors import CliError


def _arguments(args):
    policy = Policy(args.role, args.level, args.allow_tests, args.allow_db_doctor)
    if policy.level == "write" and not policy.allows("create_unit"):
        raise CliError("Only the coding role can create units. Choose read or execute.")
    result = ["mcp", "--role", policy.role, "--level", policy.level]
    for enabled, flag, tool in ((args.allow_tests, "--allow-tests", "run_tests"),
                                (args.allow_db_doctor, "--allow-db-doctor", "check_database")):
        if enabled:
            if not policy.allows(tool):
                raise CliError(f"Remove {flag} or choose a role and level that allow it.")
            result.append(flag)
    return result


def _project(root):
    return any(not (root / name).is_symlink() and (root / name).is_file()
               for name in ("app.py", "vector.toml"))


def _hook(root, client):
    # Ignore tool payloads. The hook only checks the local project, never a
    # path or command supplied by an editor event.
    codes = ["G003"]
    try:
        hook_file = agent_config.paths(client)[1]
        for folder in (root, *root.parents[:12]):
            if _project(folder) and (folder / hook_file).is_file():
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore", SyntaxWarning)
                    codes = Guard(folder, Policy()).check("live")["codes"]
                break
            if (folder / ".git").exists():
                break
    except (OSError, ValueError, RecursionError):
        pass
    if not codes:
        print("{}")
        return 0
    message = "Vector Guard found " + ", ".join(codes) + ". Run vector guard live at the project root."
    if client == "copilot":
        print(json.dumps({"additionalContext": message}))
    elif client == "codex":
        print(json.dumps({"systemMessage": message}))
    else:
        print(json.dumps({"decision": "block", "reason": message}))
    return 0


def command(root: Path, args) -> int:
    """Plan or apply setup or handle a pre- or post-tool event."""
    if args.action == "hook":
        if args.pre:
            return agent_hook.pre_tool(args.client)
        return _hook(root, args.client)
    if not _project(root):
        raise CliError("Run setup at the project root containing app.py or vector.toml.")
    if args.client == "codex" and not (root / "AGENTS.md").exists():
        for parent in root.parents:
            if (parent / "AGENTS.md").exists():
                raise CliError("Run Codex setup at the existing AGENTS.md root to avoid nested instructions.")
    launch = _arguments(args)
    try:
        guard_store.rules(root)
        paths = agent_config.paths(args.client)
        before = agent_files.read_files(root, paths)
        try:
            after = agent_config.render(args.client, before, launch)
        except ValueError as error:
            raise CliError(str(error)) from None
        agent_files.validate_contents(after)
    except (OSError, ValueError, RecursionError, OverflowError):
        raise CliError("Check project permissions, approved Guard rules and conflicting client files. "
                       "Use regular UTF-8 files and review existing Vector settings.") from None
    if not args.dry_run:
        try:
            executable = shutil.which("vector")
            if not executable or not Path(executable).samefile(Path(sys.executable).with_name("vector")):
                raise CliError("Activate the Vector environment so the same vector command is on PATH.")
            agent_probe.verify(root, launch)
        except (OSError, ValueError, RecursionError):
            raise CliError("MCP verification failed. Check the installed Vector command and Guard permissions.") from None
        try:
            agent_files.apply_files(root, before, after)
        except (OSError, ValueError):
            raise CliError("Setup could not commit its files. Check permissions and concurrent changes, "
                           "then repeat with --dry-run.") from None
    print("Preview" if args.dry_run else "Verified local MCP connection and denial checks")
    print("Server command  vector", *launch)
    if args.client in ("claude", "copilot"):
        print("Claude Code and Copilot share the workspace .mcp.json permissions.")
    for path in paths:
        operation = "unchanged" if before[path] == after[path] else "create" if before[path] is None else "update"
        print(f"{operation:9}  {path}")
    if not args.dry_run:
        print("Review the files and trust prompts. Restart the client at this root with vector on PATH.")
    return 0
