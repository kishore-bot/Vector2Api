# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
A=$HOME/vector2/proof/mail-app; cd $A
export PATH="$HOME/vector2/venv-wprf1/bin:$HOME/.local/bin:$PATH"
podman rm -f wprf-pg >/dev/null 2>&1
PW=$(openssl rand -hex 12)
podman run -d --name wprf-pg -p 127.0.0.1:55432:5432 -e POSTGRES_USER=vector -e POSTGRES_PASSWORD=$PW -e POSTGRES_DB=vector_mail docker.io/postgis/postgis:17-3.5-alpine >/dev/null
for i in $(seq 1 60); do podman exec wprf-pg pg_isready -U vector >/dev/null 2>&1 && break; sleep 1; done
podman exec wprf-pg pg_isready -U vector
# the app's vector.toml: replace the sqlite block with postgres
sed -i '/^\[database\]/,$d' vector.toml
printf '\n[database]\nname = "vector_mail"\nuser = "vector"\nhost = "127.0.0.1"\nport = 55432\n' >> vector.toml
rm -rf .vector secrets.toml
vector secrets init >/dev/null 2>&1
printf '%s' "$(cat pw.txt)" | vector secrets set mail.password >/dev/null 2>&1
printf '%s' "$(cat inbound.txt)" | vector secrets set mail.inbound_secret >/dev/null 2>&1
printf '%s' "$PW" | vector secrets set database.password >/dev/null 2>&1
vector secrets list 2>&1 | tr '\n' ' '; echo
