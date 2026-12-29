"""`python -m vector2` and the `vector2` command: the engine's command line."""

from vector2._engine import main

try:
    raise SystemExit(main())
except KeyboardInterrupt:
    # Ctrl+C before the engine took the signals over: the usual code, no trace.
    raise SystemExit(130) from None
