# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
P=$HOME/vector2/proof/web-app; cd $P
C="curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4435:127.0.0.1"
echo "== preflight, no query string"; $C -X OPTIONS -D - -o /dev/null -H "Origin: https://app.example.test" -H "Access-Control-Request-Method: GET" https://localhost:4435/report | grep -i "^HTTP\|access-control-allow-origin" | tr -d '\r'
echo "== preflight, with query string"; $C -X OPTIONS -D - -o /dev/null -H "Origin: https://app.example.test" -H "Access-Control-Request-Method: GET" "https://localhost:4435/report?word=a" | grep -i "^HTTP\|access-control-allow-origin" | tr -d '\r'
