# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
A=$HOME/vector2/proof/mail-app; cd $A
SECRET=$(cat inbound.txt)
printf 'From: sender@example.test\r\nTo: inbox@example.test\r\nSubject: P52 inbound proof\r\nContent-Type: text/plain\r\n\r\nSigned inbound body from curl.\r\n' > inbound.eml
STAMP=$(date +%s)
SIG=$( (printf '%s.' "$STAMP"; cat inbound.eml) | openssl dgst -sha256 -hmac "$SECRET" | awk '{print $NF}')
echo "== 5. signed inbound POST (curl --http3-only)"
curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4433:127.0.0.1 -X POST \
  -H 'content-type: message/rfc822' -H "x-vector-timestamp: $STAMP" -H "x-vector-signature: sha256=$SIG" \
  --data-binary @inbound.eml -w '\nHTTP %{http_code} via %{http_version}\n' https://localhost:4433/mail/inbound
echo "== 6. same body with a wrong signature"
curl -s --http3-only --max-time 20 --cacert cert.pem --resolve localhost:4433:127.0.0.1 -X POST \
  -H 'content-type: message/rfc822' -H "x-vector-timestamp: $STAMP" -H "x-vector-signature: sha256=$(printf '0%.0s' $(seq 1 64))" \
  --data-binary @inbound.eml -w '\nHTTP %{http_code} via %{http_version}\n' https://localhost:4433/mail/inbound
echo "== 7. mailpit log: AUTH seen"
podman logs wprf-mailpit 2>&1 | grep -i "auth" | head -3 | cut -c1-160
