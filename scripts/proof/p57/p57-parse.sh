# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
export PATH="$HOME/vector2/venv-wprf1/bin:$HOME/.local/bin:$PATH"
P=$HOME/vector2/proof/web-app; cd $P
C="curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4435:127.0.0.1"
$C -H "Authorization: Bearer $(cat tok.txt)" -o metrics.txt -w 'GET /metrics HTTP %{http_code} via %{http_version}, %{size_download} bytes\n' https://localhost:4435/metrics
python - <<'PY'
import sys
from prometheus_client.parser import text_string_to_metric_families
text = open("metrics.txt").read()
families = list(text_string_to_metric_families(text))
print("prometheus_client parsed families:", len(families))
for f in families: print(" ", f.type, f.name, [s.value for s in f.samples][:1])
PY
