# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
D=$HOME/vector2/proof/docker-ctx; cd $D
cat > vector.toml <<TOML
[server]
host = "0.0.0.0"
cert = "/run/keys/cert.pem"
key = "/run/keys/key.pem"

[cors]
origins = ["https://app.example.test"]
TOML
timeout 900 podman build -t wprf-p57app . > build2.log 2>&1; echo "podman build exit $?"
podman rm -f wprf-app >/dev/null 2>&1
podman run -d --name wprf-app -p 127.0.0.1:8443:8443/udp -v $D/cert.pem:/run/keys/cert.pem:ro -v $D/key.pem:/run/keys/key.pem:ro wprf-p57app vector run > run.id 2>&1
sleep 10; podman logs wprf-app 2>&1 | tail -4 | cut -c1-200; podman ps --format '{{.Names}} {{.Status}}' | grep wprf-app
