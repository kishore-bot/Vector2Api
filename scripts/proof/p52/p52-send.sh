# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
A=$HOME/vector2/proof/mail-app; cd $A
echo "curl: $(curl -V | head -1 | cut -d' ' -f1-2)"
echo "== 1. queue via HTTP/3 (curl --http3-only)"
curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4433:127.0.0.1 -H 'content-type: application/json' \
  -X POST -w '\nHTTP %{http_code} via %{http_version}\n' 'https://localhost:4433/send?to=reader%40example.test&subject=P52%20proof%20one'
for i in $(seq 1 30); do n=$(curl -s http://127.0.0.1:8025/api/v1/messages | grep -o '"Subject":"P52 proof one"' | wc -l); [ "$n" -ge 1 ] && break; sleep 1; done
echo "== 2. mailpit API after delivery"
curl -s http://127.0.0.1:8025/api/v1/messages | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(m["From"]["Address"], "->", [t["Address"] for t in m["To"]], repr(m["Subject"])) for m in d["messages"]]; print("total", d["total"])'
echo "== app log"; tail -4 app.log
