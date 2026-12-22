# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
P=$HOME/vector2/proof/files-app; cd $P
C="curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4434:127.0.0.1"
H="Authorization: Bearer proof-token-acme"
echo "== W1 PUT /dav/hello.txt"; $C -X PUT -H "$H" --data-binary 'hello webdav over h3' -w 'HTTP %{http_code} via %{http_version}\n' https://localhost:4434/dav/hello.txt
echo "== W2 GET"; $C -H "$H" -w '\nHTTP %{http_code}\n' https://localhost:4434/dav/hello.txt
echo "== W3 PROPFIND depth 1"; $C -X PROPFIND -H "$H" -H 'Depth: 1' -w '\nHTTP %{http_code}\n' https://localhost:4434/dav/ | head -c 400; echo
echo "== W4 MKCOL /dav/docs"; $C -X MKCOL -H "$H" -w 'HTTP %{http_code}\n' https://localhost:4434/dav/docs
echo "== W5 no token GET"; $C -w 'HTTP %{http_code}\n' https://localhost:4434/dav/hello.txt
echo "== W6 other tenant GET (globex)"; $C -H "Authorization: Bearer proof-token-globex" -w '\nHTTP %{http_code}\n' https://localhost:4434/dav/hello.txt
echo "== app log"; grep -i "error\|Traceback" app.log | tail -3 | cut -c1-200
