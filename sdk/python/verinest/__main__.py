"""Allow running the unified CLI via ``python -m verinest``."""

from .cli import main

if __name__ == "__main__":
    raise SystemExit(main())
