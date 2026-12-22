# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
D=$HOME/vector2/proof/docker-ctx; cd $D
C="curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:8443:127.0.0.1"
$C -o body.out -w 'GET /report HTTP %{http_code} via %{http_version}, %{size_download} bytes\n' "https://localhost:8443/report?word=ab"; head -c 12 body.out; echo
$C -X OPTIONS -D - -o /dev/null -H "Origin: https://app.example.test" -H "Access-Control-Request-Method: GET" "https://localhost:8443/report?word=ab" | grep -i "^HTTP\|access-control-allow-origin" | tr -d '\r'
echo "runtime user: $(podman exec wprf-app id 2>&1)"
