# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
export PATH="$HOME/vector2/venv-wprf1/bin:$HOME/.local/bin:$PATH"
A=$HOME/vector2/proof/mail-app; cd $A
echo "== 8. wrong AUTH password in the vault: delivery must fail"
printf 'wrong-password-proof' | vector secrets set mail.password >/dev/null 2>&1
pkill -f "serve.py $A"; sleep 1; setsid nohup python serve.py $A 4433 > app.log 2>&1 < /dev/null &
for i in $(seq 1 60); do grep -q READY app.log && break; sleep 1; done
curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4433:127.0.0.1 -X POST -w ' HTTP %{http_code}\n' 'https://localhost:4433/send?to=reader%40example.test&subject=P52%20wrong%20password'
sleep 20
podman exec wprf-pg psql -U vector -d vector_mail -tAc "select state, attempt, error_type, error_code from vector2_jobs order by due_at desc limit 1" 2>&1
echo "== restore the right password"
printf '%s' "$(cat pw.txt)" | vector secrets set mail.password >/dev/null 2>&1
pkill -f "serve.py $A"; sleep 1; setsid nohup python serve.py $A 4433 > app.log 2>&1 < /dev/null &
for i in $(seq 1 60); do grep -q READY app.log && break; sleep 1; done
grep -c READY app.log
