"""`vector connect pins NAME`: list one `[connect]` connection's tools and print the pins to paste.

It never writes vector.toml, and missing or old pins do not stop it: finding them is its job.
Remote text is shown with every non-printable character escaped, so escape codes cannot reach the terminal.
"""

import asyncio

from vector2.ai.connect import Connections, read_connections, safe_text
from vector2.cli.load import folder_of
from vector2.config.settings import FILE, Config
from vector2.core.errors import CliError, Forbidden, Unavailable

SHOWN = 300  # characters of each description printed; the pin still covers all of it


def register(subparsers) -> None:
    connect = subparsers.add_parser("connect", help="Work with the [connect] remote services")
    actions = connect.add_subparsers(dest="action", required=True)
    pins = actions.add_parser("pins", help="List a connection's tools and print the pins to paste into vector.toml")
    pins.add_argument("name", help="the connection, for example weather for [connect.weather]")
    pins.add_argument("--app", default="app.py", help="file or module with the app; its folder holds vector.toml")


def command(args) -> int:
    # The app itself is not loaded: it does not start before its pins are written.
    config = Config(folder_of(args.app) / FILE)
    raw = config.raw("connect")
    if args.name not in raw:
        raise CliError(f"vector.toml has no [connect.{args.name}] table")
    specs = read_connections({args.name: raw[args.name]}, require_pins=False)
    tokens = {}
    if specs[0].token_name is not None:
        found = config.secret(specs[0].token_name)
        if found is not None:
            tokens[specs[0].token_name] = found
    connections = Connections(specs, tokens=tokens)
    try:
        digests = asyncio.run(connections.digests(args.name))
    except (Unavailable, Forbidden) as error:
        raise CliError(f"{safe_text(args.name)}: {error}") from None
    current = specs[0].pins
    lines = []
    for tool, (description, digest) in digests.items():
        state = "pin matches" if current.get(tool) == digest else ("pin differs" if tool in current else "no pin yet")
        shown = safe_text(description[:SHOWN])
        more = f" ... ({len(description)} characters in all)" if len(description) > SHOWN else ""
        print(f"{safe_text(args.name)}.{safe_text(tool)}  [{state}]")
        print(f"  {shown}{more}")
        lines.append(f'{safe_text(tool)} = "{digest}"')
    if lines:
        print()
        print("Paste into the table of this connection in vector.toml:")
        print(f"pins = {{ {', '.join(lines)} }}")
    return 0
