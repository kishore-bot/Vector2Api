# Windows

The engine and its modules run on Windows 10 and 11 (x86-64) with Python 3.15. The
commands are the same: `vector2 new`, `check`, `dev`, `run`, `test`, `migrate`.

## What is different

| | On Windows |
| --- | --- |
| Workers | One. `[server] workers` above 1 needs Linux |
| Event loop | The one of Python; uvloop is for Linux and macOS |
| `vector2 dev` | Starts the app again after an edit; the quick way needs Linux |
| `[static]`, `File`, local storage | A link below the folder is not followed. Names that Windows reads in another way, such as `NUL`, `a.txt.` or `ENV~1`, are refused |
| Local storage | `A.txt` and `a.txt` are one file, as everywhere on Windows |
| `.vector/` | Has the rights of the app folder, so keep the app in your own user folder |
| `sandbox` | Needs Linux |
| `kafka` | Not built for Windows yet |
| `vector2 profiler`, Studio "Slow code" | Not proven: the sampler of Python was tried (3.15.3), the whole command with a running app was not |

For a server with much traffic use Linux.

## "An Application Control policy has blocked this file"

Smart App Control of Windows 11 blocks programs without a signature, and the wheels
have none yet. Run the app in WSL then: there it is the Linux build. Whether to turn
that protection off is your decision; Windows says how in *Windows Security, App &
browser control*.
