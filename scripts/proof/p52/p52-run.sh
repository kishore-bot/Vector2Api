# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
# P52 proof driver: mailpit (STARTTLS + AUTH) in podman, our app over HTTP/3, independent curl client.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
V=$HOME/vector2/venv-wprf1/bin
export PATH="$V:$HOME/.local/bin:$PATH"
A=$HOME/vector2/proof/mail-app; mkdir -p $A && cd $A || exit 1
cp "$HERE/serve.py" $A/serve.py
[ -f cert.pem ] || openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 -keyout key.pem -out cert.pem -subj /CN=localhost -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" 2>/dev/null
[ -f pw.txt ] || { openssl rand -hex 16 > pw.txt; openssl rand -hex 16 > inbound.txt; printf 'sender@example.test:%s\n' "$(cat pw.txt)" > smtp-auth.txt; }
cat > vector.toml <<TOML
[mail]
host = "localhost"
port = 1025
tls = "starttls"
username = "sender@example.test"
sender = "noreply@example.test"
ca_file = "$A/cert.pem"
inbound_secret_set_in_vault = true
TOML
sed -i '/inbound_secret_set_in_vault/d' vector.toml
sed -i '/^\[mail\]/a inbound_secret_placeholder_removed = true' vector.toml; sed -i '/inbound_secret_placeholder_removed/d' vector.toml
echo "--- vault"
rm -rf .vector secrets.toml
vector secrets init 2>&1 | tail -2 || true
printf '%s' "$(cat pw.txt)" | vector secrets set mail.password 2>&1 | tail -2
printf '%s' "$(cat inbound.txt)" | vector secrets set mail.inbound_secret 2>&1 | tail -2
vector secrets list 2>&1 | tail -3
echo "--- mailpit"
podman rm -f wprf-mailpit >/dev/null 2>&1
podman run -d --name wprf-mailpit -p 127.0.0.1:1025:1025 -p 127.0.0.1:8025:8025 \
  -v $A:/certs:ro docker.io/axllent/mailpit:latest \
  --smtp-tls-cert /certs/cert.pem --smtp-tls-key /certs/key.pem --smtp-auth-file /certs/smtp-auth.txt 2>&1 | tail -1
for i in $(seq 1 30); do curl -s http://127.0.0.1:8025/api/v1/info >/dev/null && break; sleep 1; done
curl -s http://127.0.0.1:8025/api/v1/info; echo
echo "--- app"
python serve.py $A 4433 > app.log 2>&1 &
echo $! > app.pid
for i in $(seq 1 60); do grep -q READY app.log && break; sleep 1; done
grep -c READY app.log; tail -3 app.log
