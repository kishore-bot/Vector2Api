"""What release.sh needs to know and check. No third-party package.

modules SRC [NAME...]          the modules to build and what they need (default: all)
app SRC                        the modules that the training app loads
trained SRC SHOW APP... -- NAME...   which libraries the profile has counts for
scan WHEEL...                  stop when a wheel holds a path of a computer
about OUT KEY=VALUE...         write OUT/about.txt with the SHA-256 of each wheel
"""

import hashlib
import re
import sys
import tomllib
import zipfile
from pathlib import Path

# Crates that are linked into the engine alone.
ENGINE_CRATES = ("_engine", "v2_server")
FORBIDDEN = re.compile(rb"(/root/|/home/|/mnt/c/Users)[^\x00\"']{0,60}")


def catalog(src: Path) -> dict[str, tuple[Path, dict]]:
    """Every installable module: its folder and its [module] table."""
    found = {}
    for path in sorted((src / "modules").rglob("module.toml")):
        section = tomllib.loads(path.read_text(encoding="utf-8"))["module"]
        if "name" in section and section.get("state") != "planned":
            found[section["name"]] = (path.parent, section)
    return found


def closure(known: dict, names: list[str]) -> list[str]:
    """`names` and the modules that they need. A need with `/` is a service."""
    done: list[str] = []

    def add(name: str) -> None:
        if name not in known:
            raise SystemExit(f"tool: there is no module {name} that can be packed")
        if name in done:
            return
        for need in known[name][1].get("needs", []):
            if "/" not in need and need in known:
                add(need)
        done.append(name)

    for name in names:
        add(name)
    return done


def app_modules(src: Path) -> list[str]:
    settings = tomllib.loads((src / "bench/release/app/vector.toml").read_text(encoding="utf-8"))
    return closure(catalog(src), settings["modules"]["use"])


def crate(folder: Path, section: dict) -> str | None:
    """The crate name of the module's library, or None when it has none."""
    manifest = folder / "Cargo.toml"
    if not section.get("library", True) or not manifest.is_file():
        return None
    cargo = tomllib.loads(manifest.read_text(encoding="utf-8"))
    name = cargo.get("lib", {}).get("name") or cargo["package"]["name"]
    return name.replace("-", "_")


def counted(show: str) -> list[str]:
    """The names of the functions with a count above 0, from `llvm-profdata show
    --all-functions --counts`."""
    names, current = [], None
    for line in show.splitlines():
        if line.startswith("  ") and not line.startswith("   ") and line.endswith(":"):
            current = line[2:-1]
        elif current and line.strip().startswith(("Block counts:", "Function count:")):
            if any(int(number) for number in re.findall(r"\d+", line)):
                names.append(current)
                current = None
    return names


def has_crate(names: list[str], wanted: str) -> bool:
    """A mangled Rust name holds each crate as its length and its name."""
    gap = "_?" if wanted[0] == "_" or wanted[0].isdigit() else ""
    pattern = re.compile(rf"(?<![0-9]){len(wanted)}{gap}{re.escape(wanted)}")
    return any(pattern.search(name) for name in names)


def trained(src: Path, names: list[str], app: list[str], wanted: list[str]) -> tuple[list[str], bool]:
    """One line for each library, and whether all that must be trained are."""
    known = catalog(src)
    engine = any(has_crate(names, one) for one in ENGINE_CRATES)
    # "has counts" is all that a profile can show: LLVM is silent about a function that
    # the trained build does not find again. Only a measurement shows the gain.
    lines, good = [f"engine: {'has training counts' if engine else 'NO training counts'}"], engine
    for name in wanted:
        library = crate(*known[name])
        if library is None:
            lines.append(f"{name}: no library")
            continue
        yes = has_crate(names, library)
        lines.append(f"{name}: {'has training counts' if yes else 'no counts (built without profile data)'}")
        # A module that the training app loads and that left no counts is a fault.
        good = good and (yes or name not in app)
    return lines, good


def scan(wheels: list[Path]) -> list[str]:
    """Each path of a computer that stands in a wheel (they are compressed)."""
    faults = []
    for wheel in wheels:
        with zipfile.ZipFile(wheel) as archive:
            for member in archive.namelist():
                if match := FORBIDDEN.search(archive.read(member)):
                    text = match.group().decode("utf-8", "replace")
                    faults.append(f"{wheel.name}: {member}: {text}")
    return faults


def about(out: Path, facts: list[str]) -> str:
    lines = [fact.replace("=", ": ", 1) for fact in facts]
    lines.append("")
    for wheel in sorted(out.glob("*.whl")):
        lines.append(f"{hashlib.sha256(wheel.read_bytes()).hexdigest()}  {wheel.name}")
    return "\n".join(lines) + "\n"


def main(args: list[str]) -> int:
    match args:
        case ["modules", src, *names]:
            known = catalog(Path(src))
            chosen = names or list(known)
            print(" ".join(closure(known, chosen)))
        case ["app", src]:
            print(" ".join(app_modules(Path(src))))
        case ["trained", src, show, *rest] if "--" in rest:
            at = rest.index("--")
            names = counted(Path(show).read_text(encoding="utf-8", errors="replace"))
            lines, good = trained(Path(src), names, rest[:at], rest[at + 1 :])
            print("\n".join(lines))
            return 0 if good else 1
        case ["scan", *wheels] if wheels:
            faults = scan([Path(one) for one in wheels])
            print("\n".join(faults) if faults else f"{len(wheels)} wheels hold no path of a computer")
            return 1 if faults else 0
        case ["about", out, *facts]:
            Path(out, "about.txt").write_text(about(Path(out), facts), encoding="utf-8")
        case _:
            print(__doc__, file=sys.stderr)
            return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
