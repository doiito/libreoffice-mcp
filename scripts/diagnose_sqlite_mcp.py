#!/usr/bin/env python3
"""Run the SQLite MCP contract once with nested initialization errors visible."""
import argparse
from pathlib import Path
import sys
import traceback

from database_backends_e2e import exercise_sqlite_mcp, select_server


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path)
    args = parser.parse_args()
    server = select_server(args.server, True)
    try:
        result = exercise_sqlite_mcp(server)
    except Exception as error:
        traceback.print_exception(error, file=sys.stderr)
        return 1
    print("SQLite MCP contract passed: " + ",".join(sorted(result)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
