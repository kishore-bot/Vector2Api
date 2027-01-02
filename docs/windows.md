# Windows

The engine and its modules run on Windows 10 and 11 (x86-64) with Python 3.13, 3.14 and 3.15. The
commands are the same: `vector2 new`, `check`, `dev`, `run`, `test`, `migrate`.

## What is different

| | On Windows |
| --- | --- |
| Workers | One. `[server] workers` above 1 needs Linux |
| Event loop | `vector2loop`, as on Linux. uvloop is for Linux and macOS: with `loop = "uvloop"` Python's own runs |
| `vector2 dev` | Starts the app again after an edit; the quick way needs Linux |
| `[static]`, `File`, local storage | A link below the folder is not followed. Names that Windows reads in another way, such as `NUL`, `a.txt.` or `ENV~1`, are refused |
| Local storage | `A.txt` and `a.txt` are one file, as everywhere on Windows |
| `.vector/` | Has the rights of the app folder, so keep the app in your own user folder |
| `sandbox` | Needs Linux |
| `vector2 profiler`, Studio "Slow code" | Needs Python 3.15. Works without administrator rights, tried with a running app and 3.15.3 |
| `localhost` | The server listens on 127.0.0.1. Some programs, such as `urllib` of Python, try `::1` first and lose 2 seconds for each call: write `https://127.0.0.1:8443` there |

For a server with much traffic use Linux.

## "An Application Control policy has blocked this file"

Smart App Control of Windows 11 blocks programs without a signature, and the wheels
have none yet. Run the app in WSL then: there it is the Linux build. Whether to turn
that protection off is your decision; Windows says how in *Windows Security, App &
browser control*.
