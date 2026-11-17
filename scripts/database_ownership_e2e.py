#!/usr/bin/env python3
"""Real cross-process ownership, connection bounds and keeper-loss fencing."""
from database_migration_e2e import main


if __name__ == "__main__":
    raise SystemExit(main(
        target="external_ownership",
        scope="real cross-process ownership, configured physical connection cap, keeper loss and restart fencing",
        index="ownership-result.json",
        extra_sources=("scripts/database_ownership_e2e.py",),
    ))
