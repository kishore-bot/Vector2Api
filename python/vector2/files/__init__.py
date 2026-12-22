"""File transfer and sharing on top of `Storage`: WebDAV, resumable uploads,
read-only share links, quotas, FTP/FTPS client, and SFTP and SMB bridges.

Each module is a transport-neutral dispatcher or client. Nothing here imports a
third-party package at load time. Internal: the public API is `vector2`.
"""
