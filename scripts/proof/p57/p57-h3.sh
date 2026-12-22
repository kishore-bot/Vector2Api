# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
export PATH="$HOME/vector2/venv-wprf1/bin:$HOME/.local/bin:$PATH"
P=$HOME/vector2/proof/web-app; cd $P
C="curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4435:127.0.0.1"
TOK=$(cat tok.txt)
echo "== C1 CORS preflight, allowed origin"
$C -X OPTIONS -i -H "Origin: https://app.example.test" -H "Access-Control-Request-Method: GET" https://localhost:4435/report?word=a | grep -i "^HTTP\|access-control" | tr -d '\r'
echo "== C2 CORS, foreign origin on a GET"
$C -i -H "Origin: https://evil.example.test" "https://localhost:4435/report?word=a" | grep -i "^HTTP\|access-control-allow-origin" | tr -d '\r'; echo "(no allow-origin line above = refused)"
echo "== C3 CORS, allowed origin on a GET"
$C -i -H "Origin: https://app.example.test" "https://localhost:4435/report?word=a" | grep -i "^HTTP\|access-control-allow-origin" | tr -d '\r'
echo "== Z1 compression: gzip requested"
$C -i -H "Accept-Encoding: gzip" -o z.out "https://localhost:4435/report?word=ab" | grep -i "^HTTP\|content-encoding" | tr -d '\r'
echo "   wire size $(stat -c %s z.out) bytes (plain body would be 4000 + JSON quotes)"
echo "== Z2 same request, decoded with curl --compressed"
$C --compressed -o plain.out -w 'decoded size %{size_download} bytes via %{http_version}\n' "https://localhost:4435/report?word=ab"
echo "== M1 metrics without token"
$C -o /dev/null -w 'HTTP %{http_code}\n' https://localhost:4435/metrics
echo "== M2 metrics with token"
$C -H "Authorization: Bearer $TOK" -o metrics.txt -w 'HTTP %{http_code} via %{http_version} %{size_download} bytes\n' https://localhost:4435/metrics
head -5 metrics.txt
