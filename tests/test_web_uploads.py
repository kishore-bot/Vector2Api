"""Multipart uploads: streaming to disk, limits, path safety, cleanup on failure."""

import pytest

from vector2.core.errors import Invalid
from vector2.web import uploads
from vector2.web.uploads import Limits, TooLarge, boundary_of, read_multipart, safe_name

B = "XyZ-boundary-123"


def part(name, content, filename=None):
    disposition = f'form-data; name="{name}"'
    if filename is not None:
        disposition += f'; filename="{filename}"'
    head = f"Content-Disposition: {disposition}".encode()
    if filename is not None:
        head += b"\r\nContent-Type: application/octet-stream"
    return b"--" + B.encode() + b"\r\n" + head + b"\r\n\r\n" + content + b"\r\n"


def body(*parts) -> bytes:
    return b"".join(parts) + b"--" + B.encode() + b"--\r\n"


def one_by_one(data: bytes):
    for index in range(len(data)):
        yield data[index:index + 1]


def files_in(folder):
    return sorted(p.name for p in folder.iterdir()) if folder.exists() else []


def test_a_field_and_a_file_are_read(tmp_path):
    data = body(part("title", b"hello"), part("doc", b"file bytes\r\nline two", filename="notes.txt"))
    form = read_multipart([data], B, tmp_path / "up")
    assert form.values == {"title": "hello"}
    assert len(form.files) == 1
    upload = form.files[0]
    assert upload.field == "doc" and upload.filename == "notes.txt"
    assert upload.size == len(b"file bytes\r\nline two")
    assert upload.path.read_bytes() == b"file bytes\r\nline two"
    assert upload.content_type == "application/octet-stream"


def test_the_stored_name_is_random_and_inside_the_folder(tmp_path):
    folder = tmp_path / "up"
    data = body(part("a", b"1", filename="x.txt"), part("b", b"2", filename="x.txt"))
    first, second = read_multipart([data], B, folder).files
    assert first.path != second.path
    assert first.path.parent == folder and second.path.parent == folder
    assert first.path.name != "x.txt"


@pytest.mark.parametrize("filename, expected", [
    ("../../etc/passwd", "passwd"),
    ("..\\..\\windows\\evil.exe", "evil.exe"),
    ("/abs/path/file.txt", "file.txt"),
    ("bad\x00name\x07.txt", "badname.txt"),
    ("..", "upload"),
    (".", "upload"),
    ("", "upload"),
    ("a" * 300, "a" * 255),
])
def test_client_file_names_are_cleaned_and_never_used_as_paths(filename, expected):
    assert safe_name(filename) == expected


def test_a_hostile_file_name_is_kept_only_as_text(tmp_path):
    folder = tmp_path / "up"
    data = body(part("doc", b"x", filename="../../../escape.txt"))
    upload = read_multipart([data], B, folder).files[0]
    assert upload.filename == "escape.txt"
    assert upload.path.parent == folder
    assert not (tmp_path / "escape.txt").exists()


def test_the_body_arrives_one_byte_at_a_time(tmp_path):
    payload = b"abc\r\n--" + B.encode()[:-1] + b"-not-the-end"
    data = body(part("a", b"field"), part("f", payload, filename="f.bin"))
    form = read_multipart(one_by_one(data), B, tmp_path)
    assert form.values == {"a": "field"}
    assert form.files[0].path.read_bytes() == payload


def test_a_boundary_inside_content_without_a_line_break_stays_content(tmp_path):
    payload = b"x--" + B.encode() + b"y"
    form = read_multipart([body(part("f", payload, filename="f"))], B, tmp_path)
    assert form.files[0].path.read_bytes() == payload


def test_a_file_over_its_limit_is_refused_and_removed(tmp_path):
    folder = tmp_path / "up"
    data = body(part("ok", b"small", filename="a"), part("big", b"x" * 100, filename="b"))
    with pytest.raises(TooLarge):
        read_multipart([data], B, folder, Limits(max_file=50))
    assert files_in(folder) == []


def test_the_whole_upload_over_its_limit_is_refused_and_removed(tmp_path):
    folder = tmp_path / "up"
    data = body(part("a", b"x" * 60, filename="a"), part("b", b"y" * 60, filename="b"))
    with pytest.raises(TooLarge):
        read_multipart([data], B, folder, Limits(max_file=100, max_total=100))
    assert files_in(folder) == []


def test_a_field_over_its_limit_is_refused(tmp_path):
    with pytest.raises(TooLarge):
        read_multipart([body(part("text", b"z" * 100))], B, tmp_path, Limits(max_field=10))


def test_too_many_parts_are_refused(tmp_path):
    data = body(*(part(f"f{i}", b"v") for i in range(5)))
    with pytest.raises(TooLarge):
        read_multipart([data], B, tmp_path, Limits(max_parts=3))


def test_a_missing_closing_boundary_is_refused_and_partial_files_are_removed(tmp_path):
    folder = tmp_path / "up"
    data = body(part("doc", b"complete", filename="a.txt"))[:-(len(B) + 8)]
    with pytest.raises(Invalid):
        read_multipart([data], B, folder)
    assert files_in(folder) == []


def test_truncated_in_the_middle_of_a_file_is_refused(tmp_path):
    folder = tmp_path / "up"
    data = part("doc", b"half a file", filename="a.txt")
    with pytest.raises(Invalid):
        read_multipart([data], B, folder)
    assert files_in(folder) == []


def test_a_body_that_does_not_start_with_its_boundary_is_refused(tmp_path):
    with pytest.raises(Invalid):
        read_multipart([b"garbage" + body(part("a", b"1"))], B, tmp_path)


def test_an_empty_body_is_refused(tmp_path):
    with pytest.raises(Invalid):
        read_multipart([], B, tmp_path)


def test_a_part_without_form_data_is_refused(tmp_path):
    bad = b"--" + B.encode() + b"\r\nContent-Disposition: attachment\r\n\r\nx\r\n--" + B.encode() + b"--\r\n"
    with pytest.raises(Invalid):
        read_multipart([bad], B, tmp_path)


def test_a_part_without_a_name_is_refused(tmp_path):
    bad = b"--" + B.encode() + b"\r\nContent-Disposition: form-data\r\n\r\nx\r\n--" + B.encode() + b"--\r\n"
    with pytest.raises(Invalid):
        read_multipart([bad], B, tmp_path)


def test_headers_that_are_too_long_are_refused(tmp_path):
    head = b"--" + B.encode() + b"\r\nContent-Disposition: form-data; name=\"" + b"n" * 500 + b"\"\r\n\r\nx\r\n"
    with pytest.raises(Invalid):
        read_multipart([head + b"--" + B.encode() + b"--\r\n"], B, tmp_path, Limits(max_header=100))


def test_a_field_that_is_not_utf8_is_refused(tmp_path):
    with pytest.raises(Invalid):
        read_multipart([body(part("t", b"\xff\xfe"))], B, tmp_path)


def test_a_bad_boundary_in_the_read_call_is_refused(tmp_path):
    with pytest.raises(Invalid):
        read_multipart([body(part("a", b"1"))], "bad;boundary", tmp_path)


def test_a_boundary_is_read_from_the_content_type():
    assert boundary_of('multipart/form-data; boundary="abc-123"') == "abc-123"
    assert boundary_of("multipart/form-data; boundary=abc") == "abc"


@pytest.mark.parametrize("content_type", [
    None,
    "application/json",
    "multipart/form-data",
    "multipart/form-data; boundary=",
    "multipart/form-data; boundary=" + "a" * 71,
    "multipart/form-data; boundary=a\"b",
    "multipart/form-data; boundary=\"ends-with-space \"",
])
def test_a_bad_content_type_is_refused(content_type):
    with pytest.raises(Invalid):
        boundary_of(content_type)



def test_upload_limits_come_from_settings(tmp_path):
    from vector2.web.settings import UploadSettings

    limits = uploads.limits_from(UploadSettings(max_file_bytes=10, max_total_bytes=20, max_parts=2,
                                                max_field_bytes=5))
    assert (limits.max_file, limits.max_total, limits.max_parts, limits.max_field) == (10, 20, 2, 5)
    with pytest.raises(TooLarge):
        read_multipart([body(part("a", b"x" * 11, filename="a"))], B, tmp_path,
                       uploads.limits_from(UploadSettings(max_file_bytes=10)))
