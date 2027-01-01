"""Static files under attack: paths and links that lead out of the folder or to a hidden
file. Needs the module `static` installed and VECTOR2_TEST_STORAGE set (set where the
modules are built); otherwise it is skipped."""

import os

import pytest

from conftest import TCP, file_app

if not os.environ.get("VECTOR2_TEST_STORAGE"):
    pytest.skip("VECTOR2_TEST_STORAGE is not set", allow_module_level=True)

CONFIG = TCP + '[modules]\nuse = ["static"]\n[static]\ndir = "public"\npath = "/assets"\n'


async def test_only_files_of_the_folder_are_sent(serving, tmp_path):
    public = tmp_path / "public"
    (public / "sub").mkdir(parents=True)
    (public / "ok.txt").write_text("fine")
    (public / ".env").write_text("SECRET")
    (tmp_path / "secret.txt").write_text("SECRET")
    try:
        (public / "file-out.txt").symlink_to(tmp_path / "secret.txt")
        (public / "folder-out").symlink_to(tmp_path)
        (public / "sub" / "up.txt").symlink_to("../../secret.txt")
        (public / "to-hidden.txt").symlink_to(".env")
        (public / "inside.txt").symlink_to("ok.txt")
    except OSError:
        pytest.skip("this system makes no symbolic links")
    async with serving(file_app(tmp_path, CONFIG)) as (client, _):
        assert (await client.call("GET", "/assets/ok.txt")).body == b"fine"
        bad = [
            "file-out.txt", "folder-out/secret.txt", "sub/up.txt", "to-hidden.txt", ".env", "sub/../.env",
            "../secret.txt", "%2e%2e/secret.txt", "..%2fsecret.txt", "sub/%2e%2e/%2e%2e/secret.txt",
            "%252e%252e/secret.txt", "..%5csecret.txt", "ok.txt%00.png", "%c0%ae%c0%ae/secret.txt",
            "/etc/passwd", "%2fetc%2fpasswd", "folder-out%2fsecret.txt",
        ]
        for name in bad:
            reply = await client.call("GET", f"/assets/{name}")
            assert reply.status in (400, 404) and b"SECRET" not in reply.body, (name, reply.status, reply.body)
