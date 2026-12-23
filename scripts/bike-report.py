"""Print only the latest real ride's local summary, never a previous ride's."""
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import sys


def latest(path):
    # Not mode=ro: after a clean quit it cannot open a WAL database.
    with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=rw", uri=True)) as db:
        db.execute("PRAGMA query_only = ON")
        row = db.execute(
            "SELECT summary FROM sessions LEFT JOIN bike_reports "
            "ON bike_reports.session_id = sessions.id ORDER BY sessions.id DESC LIMIT 1"
        ).fetchone()
        return row[0] if row else None


if __name__ == "__main__":
    if sys.platform == "darwin":
        root = Path.home() / "Library/Application Support"
    elif sys.platform == "win32":
        root = Path(os.environ["LOCALAPPDATA"])
    else:
        root = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
    try:
        summary = latest(root / "velocal-trainer/rides.db")
    except sqlite3.Error as error:
        sys.exit(f"Could not read the bike report ({error}). Finish a ride with the new build first.")
    if not summary:
        sys.exit("No bike report for the latest ride. Finish a ride with the new build first.")
    print(summary, end="")
