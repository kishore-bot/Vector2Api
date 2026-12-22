"""Independent tus client (tuspy) against the proof app over HTTP/1.1 TLS: interrupt after chunk 1, resume."""
import hashlib, os, pathlib, sys
from tusclient import client

work = pathlib.Path(sys.argv[1])
src = work / "tuspy-src.bin"
src.write_bytes(os.urandom(3 * 1024 * 1024))
want = hashlib.sha256(src.read_bytes()).hexdigest()
headers = {"Authorization": "Bearer proof-token-acme", "Vector-Path": "proof/tuspy.bin"}
cli = client.TusClient("https://localhost:4434/uploads", headers=headers)
up = cli.uploader(str(src), chunk_size=1024 * 1024)
print("tuspy:", "create + upload chunk 1, then stop (forced interruption)")
up.upload(stop_at=1024 * 1024)
url = up.url
print("upload url:", url, "offset after stop:", up.offset)
up2 = cli.uploader(str(src), chunk_size=1024 * 1024, url=url)
print("resume: offset from HEAD:", up2.offset)
up2.upload()
print("resumed upload done, offset", up2.offset, "of", src.stat().st_size)
print("local sha256:", want)
