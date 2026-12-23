"""Templates for `vector new --docker`: a multi-stage image that runs as a non-root user.

The image tags are placeholders. Check them before you build, and pin a digest.
"""

DOCKERFILE = """\
# Multi-stage image for NAME. Build: docker build -t NAME .
# Check the base image tags before use. Pin a digest for release builds.
ARG BUILD_IMAGE=python:3.15
ARG RUN_IMAGE=python:3.15-slim

FROM ${BUILD_IMAGE} AS build
# Put the vector2api wheel and the uvloop wheel (the event loop) in ./wheels before the
# build. The image installs them from there, with no network.
COPY wheels/ /wheels/
RUN python -m venv /opt/venv \\
    && /opt/venv/bin/pip install --no-cache-dir --no-index --find-links /wheels vector2api

FROM ${RUN_IMAGE}
RUN groupadd --system --gid 10001 vector \\
    && useradd --system --uid 10001 --gid vector --no-create-home --shell /usr/sbin/nologin vector
COPY --from=build /opt/venv /opt/venv
ENV PATH=/opt/venv/bin:$PATH PYTHONUNBUFFERED=1
WORKDIR /app
COPY --chown=vector:vector . .
# Keys and certificates come in at run time, see .dockerignore.
USER 10001:10001
# HTTP/3 runs over UDP. Set [server] host = "0.0.0.0" in vector.toml for the container.
EXPOSE 8443/udp
CMD ["vector", "run"]
"""

DOCKERIGNORE = """\
# Keep secrets, keys, certificates and local data out of the image.
.git
.venv
.vector/
.vector
secrets.toml
*.pem
*.key
*.db
*.sqlite
*.sqlite3
.env
.env.*
__pycache__/
*.pyc
.pytest_cache/
.mypy_cache/
target/
dist/
build/
uploads/
*.log
"""
