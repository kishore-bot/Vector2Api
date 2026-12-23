"""Export the Test 3 native PostgreSQL peer for standalone server benchmarks."""

import argparse
import importlib.util
import json
import os
import sys
from pathlib import Path

from vector2 import App, Caller
from vector2.cli.native_build import MANIFEST, build_manifest, not_native, write_manifest
from vector2.config.vault import KEY_FILE_VARIABLE, Vault


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("harness", type=Path, help="read-only Test 3 directory")
    parser.add_argument("project", type=Path, help="new scratch directory for the manifest and vault")
    args = parser.parse_args()

    # Import the route and database settings without touching the Test 3 tree.
    sys.dont_write_bytecode = True
    peer = args.harness / "peers" / "vector2-db" / "app.py"
    if not peer.is_file():
        parser.error(f"no Test 3 database peer at {peer}")
    spec = importlib.util.spec_from_file_location("test3_vector2_db", peer)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    database = module.database()
    password = database.pop("password")

    # The fixed Test 3 caller identities are supported in dev. Keep the
    # fixture password and its vault key in the scratch project.
    os.environ["VECTOR_FLAVOR"] = "dev"
    os.environ.pop(KEY_FILE_VARIABLE, None)
    args.project.mkdir(mode=0o700, parents=True)
    config = args.project / "vector.toml"
    lines = ["[database]", *(f"{key} = {json.dumps(value)}" for key, value in database.items())]
    config.write_text("\n".join(lines) + "\n", encoding="utf-8")
    vault = Vault(args.project, "dev")
    vault.init()
    vault.set("database.password", password)

    app = App(module.native(), tokens={"demo-blue": Caller("blue"), "demo-green": Caller("green")}, config=config)
    manifest = build_manifest(app, "Test 3 PostgreSQL peer")
    if missing := not_native(manifest):
        parser.error("the Test 3 peer needs Python: " + ", ".join(missing))
    destination = args.project / MANIFEST
    write_manifest(manifest, destination)
    print(destination)


if __name__ == "__main__":
    main()
