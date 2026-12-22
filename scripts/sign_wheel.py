#!/usr/bin/env python3
"""Sign the Windows extension (.pyd) inside a wheel, and keep the wheel valid.

A signed .pyd changes its bytes, so the wheel RECORD hashes must be rewritten.
The steps below do that with `python -m wheel unpack` and `python -m wheel pack`.

Typical CI order (see .github/workflows/wheels.yml):

  unpack   WHEEL DIR       unpack the wheel into DIR
  (sign the .pyd files under DIR: Azure Artifact Signing action, or `pfx-sign`)
  check    DIR             every .pyd must be Authenticode "Valid"
  pack     DIR OUTDIR      repack; RECORD hashes are rewritten
  verify   WHEEL           every .pyd inside the final wheel must be "Valid"
  smoke    WHEEL           install into a fresh venv and import vector2._native

Works on Linux too for unpack, pack and smoke (used to prove the repack
round trip). check, verify and pfx-sign need Windows (PowerShell and signtool).

Secrets: pfx-sign reads the PFX password from the PFX_PASSWORD environment
variable and never prints it. Nothing here prints secret values.
"""

from __future__ import annotations

import argparse
import glob
import os
import shutil
import subprocess
import sys
import tempfile
import venv
import zipfile
from pathlib import Path

DEFAULT_TIMESTAMP_URL = "http://timestamp.digicert.com"


def _need_wheel_module() -> None:
    try:
        import wheel  # noqa: F401
    except ImportError:
        sys.exit("this script needs the 'wheel' package: python -m pip install wheel==0.45.1")


def _run(cmd: list[str], cwd: Path | None = None) -> None:
    print("+", " ".join(str(c) for c in cmd), flush=True)
    subprocess.run([str(c) for c in cmd], check=True, cwd=cwd)


def _require_windows() -> None:
    if sys.platform != "win32":
        sys.exit("this command needs Windows (PowerShell Get-AuthenticodeSignature / signtool)")


def _find_pyds(root: Path) -> list[Path]:
    return sorted(root.rglob("*.pyd"))


def _unpacked_dir(root: Path) -> Path:
    """The folder `wheel unpack` made: DIR/<name>-<version>/ with a .dist-info inside."""
    hits = [p for p in root.iterdir() if p.is_dir() and any(p.glob("*.dist-info"))]
    if len(hits) != 1:
        sys.exit(f"expected one unpacked wheel folder in {root}, found {len(hits)}")
    return hits[0]


def _authenticode_status(path: Path) -> str:
    shell = shutil.which("pwsh") or shutil.which("powershell")
    if not shell:
        sys.exit("PowerShell not found")
    quoted = str(path).replace("'", "''")
    script = f"(Get-AuthenticodeSignature -LiteralPath '{quoted}').Status"
    result = subprocess.run(
        [shell, "-NoProfile", "-NonInteractive", "-Command", script],
        capture_output=True,
        text=True,
        check=True,
    )
    return result.stdout.strip()


def _check_paths(paths: list[Path]) -> int:
    if not paths:
        sys.exit("no .pyd files found")
    bad = 0
    for path in paths:
        status = _authenticode_status(path)
        print(f"{status:12} {path}")
        if status != "Valid":
            bad += 1
    return bad


def cmd_unpack(args: argparse.Namespace) -> None:
    _need_wheel_module()
    dest = Path(args.dir).resolve()
    dest.mkdir(parents=True, exist_ok=True)
    _run([sys.executable, "-m", "wheel", "unpack", args.wheel, "-d", dest])
    print(f"unpacked {len(_find_pyds(dest))} .pyd file(s) into {dest}")


def cmd_check(args: argparse.Namespace) -> None:
    _require_windows()
    bad = _check_paths(_find_pyds(Path(args.dir).resolve()))
    if bad:
        sys.exit(f"{bad} .pyd file(s) are not signed and valid")
    print("all .pyd files are Authenticode Valid")


def cmd_pfx_sign(args: argparse.Namespace) -> None:
    _require_windows()
    password = os.environ.get("PFX_PASSWORD", "")
    if not password:
        sys.exit("set the PFX_PASSWORD environment variable")
    tool = shutil.which("signtool") or next(
        iter(sorted(glob.glob(r"C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe"))),
        None,
    )
    if not tool:
        sys.exit("signtool.exe not found")
    pyds = _find_pyds(Path(args.dir).resolve())
    if not pyds:
        sys.exit("no .pyd files found")
    for path in pyds:
        # The password is passed on the command line only; it is not printed.
        subprocess.run(
            [
                tool, "sign", "/fd", "SHA256",
                "/f", args.pfx, "/p", password,
                "/tr", args.timestamp_url, "/td", "SHA256",
                str(path),
            ],
            check=True,
        )
        print(f"signed {path}")


def cmd_pack(args: argparse.Namespace) -> None:
    _need_wheel_module()
    src = _unpacked_dir(Path(args.dir).resolve())
    dest = Path(args.outdir).resolve()
    dest.mkdir(parents=True, exist_ok=True)
    _run([sys.executable, "-m", "wheel", "pack", src, "-d", dest])
    print(f"packed into {dest}")


def cmd_verify(args: argparse.Namespace) -> None:
    _require_windows()
    with zipfile.ZipFile(args.wheel) as archive, tempfile.TemporaryDirectory() as tmp:
        names = [n for n in archive.namelist() if n.endswith(".pyd")]
        for name in names:
            archive.extract(name, tmp)
        bad = _check_paths([Path(tmp, n) for n in names])
    if bad:
        sys.exit(f"{bad} .pyd file(s) inside the wheel are not valid")
    print("all .pyd files inside the wheel are Authenticode Valid")


def cmd_smoke(args: argparse.Namespace) -> None:
    wheel = Path(args.wheel).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        env_dir = Path(tmp, "venv")
        venv.create(env_dir, with_pip=True)
        py = env_dir / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        _run([py, "-m", "pip", "install", "--quiet", wheel])
        # Run from outside the source tree so the installed package is imported.
        _run([py, "-c", "import vector2, vector2._native; print('ok', vector2.__file__)"], cwd=Path(tmp))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("unpack", help="unpack a wheel into DIR")
    p.add_argument("wheel")
    p.add_argument("dir")
    p.set_defaults(func=cmd_unpack)

    p = sub.add_parser("check", help="every .pyd under DIR must be Authenticode Valid")
    p.add_argument("dir")
    p.set_defaults(func=cmd_check)

    p = sub.add_parser("pfx-sign", help="sign every .pyd under DIR with a PFX file (PFX_PASSWORD env)")
    p.add_argument("dir")
    p.add_argument("pfx")
    p.add_argument("--timestamp-url", default=DEFAULT_TIMESTAMP_URL)
    p.set_defaults(func=cmd_pfx_sign)

    p = sub.add_parser("pack", help="repack DIR into OUTDIR (rewrites RECORD)")
    p.add_argument("dir")
    p.add_argument("outdir")
    p.set_defaults(func=cmd_pack)

    p = sub.add_parser("verify", help="every .pyd inside WHEEL must be Authenticode Valid")
    p.add_argument("wheel")
    p.set_defaults(func=cmd_verify)

    p = sub.add_parser("smoke", help="install WHEEL in a fresh venv and import vector2._native")
    p.add_argument("wheel")
    p.set_defaults(func=cmd_smoke)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
