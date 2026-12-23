"""Exercise Linux wheel metadata and integrity checks on disposable archives."""

import base64
import csv
from hashlib import sha256
import io
from zipfile import ZipFile

import pytest

from vector2.cli import wheel as verify
from vector2.core.errors import CliError


DIST = "vector2api-0.2.0.dist-info"
METADATA = f"{DIST}/METADATA"
WHEEL = f"{DIST}/WHEEL"
RECORD = f"{DIST}/RECORD"
NATIVE = "vector2/_native.cpython-315-x86_64-linux-gnu.so"


@pytest.fixture
def package(tmp_path):
    def build(*, change=None, manifest=None, tag=verify.TAG):
        files = {"vector2/__init__.py": b"", "native/include/vector2.h": b"/* C23 */",
                 "native/include/vector2.hpp": b"/* C++26 */", NATIVE: b"\x7fELF\x02\x01\x01" + bytes(9) + b"\x03\0\x3e\0",
                 METADATA: b"Name: vector2api\nVersion: 0.2.0\n",
                 WHEEL: f"Root-Is-Purelib: false\nTag: {verify.TAG}\n".encode()}
        if change is not None:
            change(files)
        records = [[name, "sha256=" + base64.urlsafe_b64encode(sha256(value).digest()).decode().rstrip("="), str(len(value))]
                   for name, value in sorted(files.items())]
        records.append([RECORD, "", ""])
        if manifest is not None:
            manifest(records)
        output = io.StringIO(newline="")
        csv.writer(output).writerows(records)
        files[RECORD] = output.getvalue().encode()
        path = tmp_path / f"vector2api-0.2.0-{tag}.whl"
        with ZipFile(path, "w") as archive:
            for name, contents in files.items():
                archive.writestr(name, contents)
        return path

    return build


def test_wheel_verifies_bytes(package):
    path = package()
    assert verify.inspect_wheel(path) == sha256(path.read_bytes()).hexdigest()


def test_wheel_requires_the_pinned_platform(package):
    with pytest.raises(CliError, match="tag"):
        verify.inspect_wheel(package(tag="cp315-cp315-linux_x86_64"))


def test_wheel_requires_sdk_headers(package):
    with pytest.raises(CliError, match="headers"):
        verify.inspect_wheel(package(change=lambda files: files.pop("native/include/vector2.h")))


def test_wheel_restricts_package_contents(package):
    with pytest.raises(CliError, match="outside"):
        verify.inspect_wheel(package(change=lambda files: files.update({"local-settings.txt": b"fixture"})))


def test_wheel_requires_matching_internal_version(package):
    with pytest.raises(CliError, match="version"):
        verify.inspect_wheel(package(change=lambda files: files.update({METADATA: b"Name: vector2api\nVersion: 9.2\n"})))


def test_wheel_requires_matching_tags(package):
    with pytest.raises(CliError, match="tags"):
        verify.inspect_wheel(package(change=lambda files: files.update({WHEEL: b"Root-Is-Purelib: false\nTag: cp314\n"})))


def test_wheel_requires_native_metadata(package):
    wheel = f"Root-Is-Purelib: true\nTag: {verify.TAG}\n".encode()
    with pytest.raises(CliError, match="native wheel"):
        verify.inspect_wheel(package(change=lambda files: files.update({WHEEL: wheel})))


def test_wheel_rejects_incorrect_member_hash(package):
    def damage(records):
        records[0][1] = "sha256=wrong"

    with pytest.raises(CliError, match="digest"):
        verify.inspect_wheel(package(manifest=damage))


def test_wheel_rejects_incorrect_member_size(package):
    def damage(records):
        records[0][2] = "999"

    with pytest.raises(CliError, match="length"):
        verify.inspect_wheel(package(manifest=damage))


def test_wheel_requires_complete_record(package):
    with pytest.raises(CliError, match="every wheel member"):
        verify.inspect_wheel(package(manifest=lambda records: records.pop(0)))


def test_wheel_refuses_multiple_records_for_one_file(package):
    with pytest.raises(CliError, match="exactly once"):
        verify.inspect_wheel(package(manifest=lambda records: records.append(records[0])))


def test_wheel_requires_extension(package):
    with pytest.raises(CliError, match="extension"):
        verify.inspect_wheel(package(change=lambda files: files.pop(NATIVE)))


def test_wheel_refuses_a_second_native_build(package):
    with pytest.raises(CliError, match="one native"):
        verify.inspect_wheel(package(change=lambda files: files.update({"vector2/_native.so": files[NATIVE]})))


def test_wheel_requires_x86_64_elf(package):
    with pytest.raises(CliError, match="x86 Linux"):
        verify.inspect_wheel(package(change=lambda files: files.update({NATIVE: b"not an ELF file"})))
