# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
P=$HOME/vector2/proof/files-app; cd $P
C="curl -s --http3-only --max-time 30 --cacert cert.pem --resolve localhost:4434:127.0.0.1"
H="Authorization: Bearer proof-token-acme"
T="Tus-Resumable: 1.0.0"
CT="Content-Type: application/offset+octet-stream"
head -c 3145728 /dev/urandom > big.bin
SIZE=$(stat -c %s big.bin); SHA=$(sha256sum big.bin | cut -d' ' -f1); echo "file $SIZE bytes sha256 ${SHA:0:16}..."
LOC=$($C -X POST -H "$H" -H "$T" -H "Upload-Length: $SIZE" -H "Vector-Path: proof/big.bin" -D - -o /dev/null https://localhost:4434/uploads | grep -i "^location:" | tr -d '\r' | cut -d' ' -f2)
URL="https://localhost:4434$LOC"; echo "== T2 create -> $LOC"
chunk() { tail -c +$(( $1 + 1 )) big.bin | head -c 1048576 > c.bin; }
off() { $C -I -H "$H" -H "$T" "$URL" | grep -i "^upload-offset" | tr -d '\r' | cut -d' ' -f2; }
echo "== T3 PATCH chunk 1 (offset 0)"; chunk 0
$C -X PATCH -H "$H" -H "$T" -H "Upload-Offset: 0" -H "$CT" --data-binary @c.bin -D - -o /dev/null "$URL" | grep -i "^HTTP\|^upload-offset" | tr -d '\r'
OFF=$(off); echo "HEAD offset $OFF"
echo "== T4 PATCH chunk 2 with the client cut at 2 s (rate-limited)"; chunk $OFF
$C -X PATCH -H "$H" -H "$T" -H "Upload-Offset: $OFF" -H "$CT" --limit-rate 200K --max-time 2 --data-binary @c.bin -o /dev/null "$URL"; echo "curl exit $? (28 = timed out by the client)"
OFF2=$(off); echo "== T5 HEAD after the cut: Upload-Offset $OFF2 (was $OFF)"
echo "== T6 resume from $OFF2 in 1 MiB chunks"
while [ "$OFF2" -lt "$SIZE" ]; do chunk $OFF2
  R=$($C -X PATCH -H "$H" -H "$T" -H "Upload-Offset: $OFF2" -H "$CT" --data-binary @c.bin -D - -o /dev/null "$URL" | grep -i "^HTTP" | tr -d '\r' | cut -d' ' -f1-2)
  OFF2=$(off); echo "  PATCH $R -> offset $OFF2"; [ -z "$OFF2" ] && break; done
echo "== T7 final HEAD"; $C -I -H "$H" -H "$T" "$URL" | grep -i "^upload-offset\|^upload-length" | tr -d '\r'
echo "== T8 read back through WebDAV GET /dav/proof/big.bin"
$C -H "Authorization: Bearer proof-token-acme" -o got.bin -w 'HTTP %{http_code} %{size_download} bytes\n' https://localhost:4434/dav/proof/big.bin
echo "sha256 got ${SHA:0:0}$(sha256sum got.bin | cut -c1-16)...  expected ${SHA:0:16}..."
echo "== T9 other tenant cannot see it (globex)"
$C -H "Authorization: Bearer proof-token-globex" -w ' HTTP %{http_code}\n' https://localhost:4434/dav/proof/big.bin
