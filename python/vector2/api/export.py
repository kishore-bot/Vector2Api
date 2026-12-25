"""The files of an offline API description, as bytes. `vector export` writes them."""

import json
from pathlib import Path


def json_bytes(value: dict) -> bytes:
    """Serialize an export with stable ordering and line endings."""
    return (json.dumps(value, ensure_ascii=False, allow_nan=False, sort_keys=True, indent=2) + "\n").encode("utf-8")


def export_files(app, kind: str, destination: Path) -> dict[Path, bytes]:
    """What `kind` writes: each path and its content."""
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
    return files
