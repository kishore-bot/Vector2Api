# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
export PATH="$HOME/vector2/venv-wprf1/bin:$HOME/.local/bin:$PATH"
uv pip install -q --python $HOME/vector2/venv-wprf1/bin/python prometheus_client 2>&1 | tail -1
P=$HOME/vector2/proof/web-app; mkdir -p $P && cd $P
cp $HOME/vector2/proof/mail-app/cert.pem $HOME/vector2/proof/mail-app/key.pem .
cp $SCRATCH/p57_appmod.py app.py
cp $HOME/vector2/proof/mail-app/serve.py serve.py
cat > vector.toml <<TOML
[cors]
origins = ["https://app.example.test"]

[metrics]
enabled = true
TOML
rm -rf .vector secrets.toml; vector secrets init >/dev/null 2>&1
openssl rand -hex 16 > metrics.txt
printf '%s' "$(cat metrics.txt)" | vector secrets set metrics.token 2>&1 | tail -1
pkill -f "serve.py $P" 2>/dev/null; sleep 1; : > app.log
setsid nohup python serve.py $P 4435 > app.log 2>&1 < /dev/null &
for i in $(seq 1 60); do grep -q READY app.log && break; sleep 1; done; tail -2 app.log
