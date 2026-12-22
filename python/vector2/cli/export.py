"""Write offline API descriptions without loading application resources."""

import json
import os
import tempfile
from pathlib import Path

from vector2.core.errors import CliError


def json_bytes(value: dict) -> bytes:
    """Serialize an export with stable ordering and line endings."""
    return (json.dumps(value, ensure_ascii=False, allow_nan=False, sort_keys=True, indent=2) + "\n").encode("utf-8")


def write_export(app, kind: str, destination: Path) -> list[Path]:
    """Write a description file or a Bruno folder and return written paths."""
    if kind == "bruno":
        from vector2.api.collections import bruno

        files = {destination / path: data.encode("utf-8") for path, data in bruno(app).items()}
    elif kind == "postman":
        from vector2.api.collections import postman

        files = {destination: json_bytes(postman(app))}
    elif kind == "proto":
        from vector2.api.grpc import grpc_contracts

        files = {destination: grpc_contracts(app).proto.encode("utf-8")}
    elif kind == "graphql":
        from vector2.api.graphql import graphql_contracts

        files = {destination: graphql_contracts(app).sdl.encode("utf-8")}
    elif kind == "asyncapi":
        from vector2.api.asyncapi import asyncapi

        files = {destination: json_bytes(asyncapi(app))}
    else:
        from vector2.api.openapi import openapi

        files = {destination: json_bytes(openapi(app))}
    for path in files:
        if path.is_symlink() or any(parent.is_symlink() for parent in path.parents):
            raise CliError("Choose an export path without symbolic links.")
        if path.exists() and not path.is_file():
            raise CliError("Choose an export path that is a regular file.")
    for path, content in sorted(files.items()):
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            if path.is_file() and path.stat().st_size == len(content) and path.read_bytes() == content:
                continue
            fd, name = tempfile.mkstemp(dir=path.parent, prefix=".vector-export-")
            staged = Path(name)
            try:
                with os.fdopen(fd, "wb") as file:
                    file.write(content)
                os.replace(staged, path)
            finally:
                staged.unlink(missing_ok=True)
        except OSError as error:
            raise CliError(f"Cannot write the API export. {error.strerror}") from None
    return sorted(files)
