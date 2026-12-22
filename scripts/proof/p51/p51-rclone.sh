# Set SCRATCH to the folder with the copied proof app files (p51_appmod.py etc.) before use.
#!/bin/bash -l
P=$HOME/vector2/proof/files-app; cd $P
pgrep -f "serve.py $P" >/dev/null || { echo "app not running"; exit 1; }
export RCLONE_CONFIG=/dev/null
export RCLONE_WEBDAV_URL=https://localhost:4434/dav RCLONE_WEBDAV_VENDOR=other RCLONE_WEBDAV_BEARER_TOKEN=proof-token-acme
R="rclone --ca-cert $P/cert.pem --timeout 20s --retries 1 --low-level-retries 1"
echo "== R1 rclone version"; rclone version | head -1
echo "== R2 lsf /"; $R lsf :webdav: 2>&1 | tail -2
echo "== R3 copyto upload"; echo "rclone proof $(date +%s)" > rc-up.txt; $R copyto rc-up.txt :webdav:rclone/rc-up.txt 2>&1 | tail -3; echo "exit $?"
echo "== R4 cat back"; $R cat :webdav:rclone/rc-up.txt 2>&1 | tail -2
echo "== R5 lsf /dav/proof (tus-completed file)"; $R lsf :webdav:proof 2>&1 | tail -2
