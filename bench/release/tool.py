"""What release.sh needs to know and check. No third-party package.

modules SRC [NAME...]          the modules to build and what they need (default: all)
app SRC                        the modules that the training app loads
trained SRC SHOW APP... -- NAME...   which libraries the profile has counts for
scan WHEEL...                  stop when a wheel holds a path of a computer
same OUT TRY                   stop when two folders of `publish` differ in more than the address
about OUT KEY=VALUE...         write OUT/about.txt with the SHA-256 of each wheel
publish SRC LINUX WINDOWS OUT BASE   OUT/index: the engines, each with the list of the modules;
                               OUT/release: the modules, which users get from BASE
"""

import base64
import hashlib
import re
import shutil
import sys
import tomllib
import zipfile
from pathlib import Path

# Crates that are linked into the engine alone.
ENGINE_CRATES = ("_engine", "v2_server")
# Linux, WSL, macOS (not after a word: that is an address of a web page) and Windows,
# where `D:\a` is the work folder of the runners of GitHub.
FORBIDDEN = re.compile(
    rb"(/root/|/home/|/mnt/c/Users|(?<![\w.:/-])/Users/[\w.-]+/"
    rb"|(?<![A-Za-z])[A-Za-z]:[\\/]+(?:(?i:users)|a)[\\/])[^\x00\"']{0,60}"
)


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


def members(wheel: Path) -> dict[str, tuple[int, bytes]]:
    """Each file of a wheel, without what names the address of the modules."""
    found = {}
    with zipfile.ZipFile(wheel) as archive:
        for one in archive.infolist():
            data = archive.read(one)
            if one.filename == LIST:
                data = data.partition(b"\n")[2]
            elif one.filename.endswith(".dist-info/RECORD"):
                lines = data.splitlines(keepends=True)
                data = b"".join(line for line in lines if not line.startswith(f"{LIST},".encode()))
            found[one.filename] = (one.external_attr, data)
    return found


def same(out: Path, tried: Path) -> list[str]:
    """What differs between the folder that is published and the one that was tested.
    Only the address in the list of an engine, and so its line in RECORD, may."""
    faults = []
    for folder in ("index", "release"):
        published = {one.name: one for one in (out / folder).iterdir()}
        tested = {one.name: one for one in (tried / folder).iterdir()}
        if not published or published.keys() != tested.keys():
            faults.append(f"{folder}: not the same files: {sorted(published.keys() ^ tested.keys())}")
        for name in sorted(published.keys() & tested.keys()):
            if folder == "release":
                if published[name].read_bytes() != tested[name].read_bytes():
                    faults.append(f"{folder}/{name}: not the file that was tested")
                continue
            one, other = members(published[name]), members(tested[name])
            differ = sorted(m for m in one.keys() | other.keys() if one.get(m) != other.get(m))
            if differ:
                faults.append(f"{folder}/{name}: not what was tested: {', '.join(differ)}")
    return faults


def about(out: Path, facts: list[str]) -> str:
    lines = [fact.replace("=", ": ", 1) for fact in facts]
    lines.append("")
    for wheel in sorted(out.glob("*.whl")):
        lines.append(f"{hashlib.sha256(wheel.read_bytes()).hexdigest()}  {wheel.name}")
    return "\n".join(lines) + "\n"


LIST = "vector2/_modules.txt"
# Only the engine is built for each of them.
PYTHONS = ["cp313", "cp314", "cp315"]


def parts(wheel: Path) -> tuple[str, str]:
    """The name and the version in the name of a wheel."""
    name, version = wheel.name.split("-")[:2]
    return name, version


def with_list(wheel: Path, out: Path, text: bytes) -> None:
    """A copy of an engine wheel that has the list, also in its RECORD."""
    digest = base64.urlsafe_b64encode(hashlib.sha256(text).digest()).rstrip(b"=").decode()
    with zipfile.ZipFile(wheel) as old, zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as new:
        if LIST in old.namelist():
            raise SystemExit(f"tool: {wheel.name} has a list already")
        records = [one for one in old.infolist() if one.filename.endswith(".dist-info/RECORD")]
        if len(records) != 1:
            raise SystemExit(f"tool: {wheel.name} has {len(records)} RECORD files")
        for one in old.infolist():
            data = old.read(one)
            if one is records[0]:
                made = zipfile.ZipInfo(LIST, one.date_time)
                made.external_attr, made.compress_type = 0o644 << 16, zipfile.ZIP_DEFLATED
                new.writestr(made, text)
                data = f"{LIST},sha256={digest},{len(text)}\n".encode() + data
            new.writestr(one, data)


def publish(src: Path, linux: Path, windows: Path, out: Path, base: str) -> list[str]:
    """Makes the two folders of a release, after a look at whether it is whole."""
    if not base.endswith("/"):
        raise SystemExit("tool: BASE ends with /")
    found = {"linux": sorted(linux.glob("*.whl")), "windows": sorted(windows.glob("*.whl"))}
    ends = {"linux": "x86_64.whl", "windows": "win_amd64.whl"}
    versions, engines, modules = set(), [], {}
    pythons = {system: [] for system in found}
    for system, wheels in found.items():
        names = set()
        for wheel in wheels:
            name, version = parts(wheel)
            versions.add(version)
            names.add(name)
            pure = wheel.name.endswith("-any.whl")
            if not pure and not wheel.name.endswith(ends[system]):
                raise SystemExit(f"tool: {wheel.name} is no wheel for {system}")
            if name == "vector2api":
                engines.append(wheel)
                pythons[system].append(wheel.name.split("-")[2])
            elif pure and system == "windows":
                # The one of Linux has the same name and is for both.
                continue
            else:
                modules[wheel.name] = wheel
        wanted = {"vector2api"} | {"vector2api_" + name.replace("-", "_") for name in catalog(src)}
        if names != wanted:
            raise SystemExit(f"tool: {system}: missing {sorted(wanted - names)}, too much {sorted(names - wanted)}")
    if len(versions) != 1:
        raise SystemExit(f"tool: versions {sorted(versions)}")
    for system, tags in pythons.items():
        if sorted(tags) != PYTHONS:
            raise SystemExit(f"tool: {system}: engines for {sorted(tags)}, not for {PYTHONS}")
    if faults := scan([*engines, *modules.values()]):
        raise SystemExit("\n".join(faults))
    for folder in ("index", "release"):
        (out / folder).mkdir(parents=True)
    lines = [f"{hashlib.sha256(wheel.read_bytes()).hexdigest()}  {name}" for name, wheel in sorted(modules.items())]
    text = "\n".join([base, *lines]) + "\n"
    for name, wheel in modules.items():
        shutil.copyfile(wheel, out / "release" / name)
    for wheel in engines:
        with_list(wheel, out / "index" / wheel.name, text.encode())
    (out / "release" / "SHA256SUMS").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    return [f"version {versions.pop()}", f"{len(engines)} engines", f"{len(modules)} files of modules"]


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
        case ["publish", src, linux, windows, out, base]:
            print("\n".join(publish(Path(src), Path(linux), Path(windows), Path(out), base)))
        case ["scan", *wheels] if wheels:
            faults = scan([Path(one) for one in wheels])
            print("\n".join(faults) if faults else f"{len(wheels)} wheels hold no path of a computer")
            return 1 if faults else 0
        case ["same", out, tried]:
            faults = same(Path(out), Path(tried))
            print("\n".join(faults) if faults else "the tested folder has the published files")
            return 1 if faults else 0
        case ["about", out, *facts]:
            Path(out, "about.txt").write_text(about(Path(out), facts), encoding="utf-8")
        case _:
            print(__doc__, file=sys.stderr)
            return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
