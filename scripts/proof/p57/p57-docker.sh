# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
export PATH="$HOME/vector2/venv-wprf1/bin:$HOME/.local/bin:$PATH"
D=$HOME/vector2/proof/docker-ctx; rm -rf $D; mkdir -p $D/wheels && cd $D
cp $HOME/vector2/work-wprf1/wheels/*.whl wheels/
cp $SCRATCH/p57_docker_app.py app.py
cat > vector.toml <<TOML
[server]
host = "0.0.0.0"

[cors]
origins = ["https://app.example.test"]
TOML
python -c "
from vector2.web.docker import DOCKERFILE, DOCKERIGNORE
open('Dockerfile','w').write(DOCKERFILE.replace('NAME','p57app'))
open('.dockerignore','w').write(DOCKERIGNORE)" && head -3 Dockerfile
cp $HOME/vector2/proof/web-app/cert.pem $HOME/vector2/proof/web-app/key.pem .
podman rm -f wprf-app >/dev/null 2>&1
timeout 900 podman build -t wprf-p57app . > build.log 2>&1; echo "podman build exit $?"; tail -2 build.log | cut -c1-180
