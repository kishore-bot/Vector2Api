"""Bind a local MCP session to the directory and capabilities chosen at startup."""

import os
import sys
from pathlib import Path

from vector2.cli import mcp_project, mcp_protocol, mcp_runner, mcp_write
from vector2.cli.agent_perm import Policy
from vector2.cli.guard import Guard


def _tool(name, description, field=None, *, optional=False):
    schema = {"type": "object", "properties": {}, "additionalProperties": False}
    if field:
        maximum = {"contract": 161, "name": 64}.get(field, 80)
        schema["properties"][field] = {"type": "string", "minLength": 1, "maxLength": maximum}
        if not optional:
            schema["required"] = [field]
    return {"name": name, "description": description, "inputSchema": schema}


def start(root: Path, policy: Policy, approval: str | None = None, *, app_tools=None) -> int:
    """Serve one stdio session. Only the local operator can enable subprocess tools."""
    original = root.lstat()
    guard = Guard(root, policy, approval)
    tools = [
        _tool("project_map", "Map the project's statically declared units, routes and types."),
        _tool("explain", "Show the project structure or describe one named unit.", "unit", optional=True),
        _tool("inspect_unit", "List the declared operations of one unit.", "unit"),
        _tool("explain_contract", "Describe a contract by Unit or Unit.member.", "contract"),
        _tool("check_architecture", "Inspect static architecture and unit relationships."),
        _tool("security_scan", "Check for source and config risks offline without importing the application."),
        _tool("inspect_config", "List known configuration sections without returning values."),
        _tool("create_unit", "Create a new feature from fixed templates. Use a lowercase Python name.", "name"),
        _tool("run_tests", "Run pytest on a temporary source copy. Returns status only."),
        _tool("check_database", "Run the dev database doctor. Returns command status only."),
    ]
    tools.append({"name": "propose_change", "description": (
        "Propose a reviewed change to features/ or tests/ Python files, or one generated unit. "
        "Guard checks a private copy first. Only the operator can apply it."), "inputSchema": {
            "type": "object", "additionalProperties": False, "required": ["reason"],
            "properties": {
                "reason": {"type": "string", "minLength": 1, "maxLength": 500},
                "files": {"type": "array", "maxItems": 16, "items": {
                    "type": "object", "additionalProperties": False, "required": ["path", "content"],
                    "properties": {"path": {"type": "string", "maxLength": 200},
                                   "content": {"type": "string", "maxLength": 65536}}}},
                "generate": {"type": "object", "additionalProperties": False, "required": ["kind", "name"],
                             "properties": {"kind": {"type": "string", "enum": ["unit"]},
                                            "name": {"type": "string", "maxLength": 64}}}}}})
    commands = {"run_tests": mcp_runner.run_isolated_tests, "check_database": mcp_runner.run_doctor}
    def call(name, arguments):
        if not os.path.samestat(original, root.lstat()):
            return {"isError": True, "message": "The project moved. Restart Vector in the project directory."}
        if name in commands:
            result = commands[name](root)
            return {"status": result["status"], "message": result["message"], "isError": result["exit_code"] != 0}
        if name == "create_unit":
            try:
                return mcp_write.create_unit(root, arguments["name"])
            except ValueError:
                return {"isError": True, "message": "Check features/ for an existing or partial unit and use a fresh name."}
        if name == "inspect_config":
            return mcp_project.config_summary(root)
        if name == "propose_change":
            from vector2.cli import agent_change
            try:
                return agent_change.propose(root, arguments, policy)
            except (OSError, ValueError):
                return {"isError": True, "message": "Check the proposal rules, approved Guard rules and project permissions."}
        try:
            return mcp_project.invoke(root, name, arguments)
        except ValueError:
            return {"isError": True, "message": "Check the project root and choose a unique name from project_map."}

    def resource(name):
        if not os.path.samestat(original, root.lstat()):
            raise ValueError
        return mcp_project.inspect_project(root)[name]

    return mcp_protocol.serve(sys.stdin.buffer, sys.stdout.buffer, tools, call, resource, policy=policy, guard=guard,
                              app_tools=app_tools)
