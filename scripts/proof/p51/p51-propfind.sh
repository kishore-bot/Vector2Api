# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
P=$HOME/vector2/proof/files-app; cd $P
for u in /dav /dav/ /dav/proof /dav/proof/ /dav/rclone; do
  echo "== PROPFIND $u"; curl -s --http1.1 --max-time 20 --cacert cert.pem --resolve localhost:4434:127.0.0.1 -X PROPFIND -H "Depth: 1" -H "Authorization: Bearer proof-token-acme" -o /tmp/pf.out -w 'HTTP %{http_code}\n' https://localhost:4434$u; head -c 160 /tmp/pf.out; echo
done
