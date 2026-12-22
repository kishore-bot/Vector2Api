# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
A=$HOME/vector2/proof/mail-app; cd $A
echo "== 3. stop the relay, then queue mail"
podman stop wprf-mailpit >/dev/null
curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4433:127.0.0.1 -X POST -w '\nHTTP %{http_code} via %{http_version}\n' 'https://localhost:4433/send?to=reader%40example.test&subject=P52%20proof%20two%20retry'
sleep 25
echo "== job state while relay is down"
podman exec wprf-pg psql -U vector -d vector_mail -tAc "select name, state, attempts from vector2_jobs order by created_at" 2>&1 | tail -4
echo "== app log (retries)"; grep -i "mail\|retry\|outbox" app.log | tail -4 | cut -c1-200
echo "== 4. start the relay again"
podman start wprf-mailpit >/dev/null
for i in $(seq 1 120); do n=$(curl -s http://127.0.0.1:8025/api/v1/messages | grep -o '"Subject":"P52 proof two retry"' | wc -l); [ "$n" -ge 1 ] && break; sleep 2; done
curl -s http://127.0.0.1:8025/api/v1/messages | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(m["From"]["Address"], "->", [t["Address"] for t in m["To"]], repr(m["Subject"])) for m in d["messages"]]; print("total", d["total"])'
podman exec wprf-pg psql -U vector -d vector_mail -tAc "select name, state, attempts from vector2_jobs order by created_at" 2>&1 | tail -4
