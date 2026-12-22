"""`vector new --docker` writes a multi-stage Dockerfile and a safe .dockerignore."""

from pathlib import Path

from vector2.cli.new import new_project
from vector2.web.docker import DOCKERFILE, DOCKERIGNORE


def test_a_plain_new_project_has_no_docker_files(tmp_path):
    files = new_project("shop", tmp_path)
    assert len(files) == 10
    assert not (tmp_path / "shop" / "Dockerfile").exists()


def test_docker_files_are_written_with_the_project_name(tmp_path):
    files = new_project("shop", tmp_path, docker=True)
    names = {path.name for path in files}
    assert {"Dockerfile", ".dockerignore"} <= names
    text = (tmp_path / "shop" / "Dockerfile").read_text(encoding="utf-8")
    assert "Build: docker build -t shop ." in text
    assert "NAME" not in text


def test_the_dockerfile_is_multi_stage_and_non_root():
    assert DOCKERFILE.count("FROM ") == 2
    assert " AS build" in DOCKERFILE
    assert "USER 10001:10001" in DOCKERFILE
    assert "useradd" in DOCKERFILE
    assert "--chown=vector:vector" in DOCKERFILE
    assert 'CMD ["vector", "run"]' in DOCKERFILE


def test_the_dockerfile_does_not_use_latest_or_a_curl_probe():
    assert ":latest" not in DOCKERFILE
    assert "curl" not in DOCKERFILE


def test_the_dockerfile_exposes_udp_for_http3():
    assert "EXPOSE 8443/udp" in DOCKERFILE


def test_the_dockerignore_keeps_secrets_keys_and_local_data_out():
    lines = {line.strip() for line in DOCKERIGNORE.splitlines()}
    for entry in (".git", ".venv", ".vector/", "secrets.toml", "*.pem", "*.key", "*.db", "*.sqlite", ".env"):
        assert entry in lines, entry


def test_the_image_installs_the_wheel_not_the_project():
    assert "pip install ." not in DOCKERFILE
    assert "COPY wheels/ /wheels/" in DOCKERFILE
    assert "--no-index --find-links /wheels vector2api" in DOCKERFILE


def test_uploads_are_kept_out_of_the_image():
    assert "uploads/" in {line.strip() for line in DOCKERIGNORE.splitlines()}
