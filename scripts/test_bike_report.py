"""Offline regression tests for `make bike-report`."""
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest


class BikeReportTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name)
        data = self.home / ("Library/Application Support" if sys.platform == "darwin" else "")
        self.db = data / "velocal-trainer/rides.db"
        self.db.parent.mkdir(parents=True)

    def report(self):
        env = dict.fromkeys(("HOME", "XDG_DATA_HOME", "LOCALAPPDATA"), str(self.home))
        script = Path(__file__).with_name("bike-report.py")
        return subprocess.run([sys.executable, script], env={**os.environ, **env},
                              capture_output=True, text=True)

    def ride(self, *summaries):
        """A cleanly closed WAL database, one ride per summary; None is a ride without a report."""
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("PRAGMA journal_mode=WAL")
            db.execute("CREATE TABLE sessions (id INTEGER PRIMARY KEY)")
            db.execute("CREATE TABLE bike_reports (session_id INTEGER, summary TEXT)")
            for i, summary in enumerate(summaries, 1):
                db.execute("INSERT INTO sessions VALUES (?)", (i,))
                if summary:
                    db.execute("INSERT INTO bike_reports VALUES (?, ?)", (i, summary))
            db.commit()
            db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        # The app's SQLite removes these on close, Apple's keeps them.
        for side in ("-wal", "-shm"):
            self.db.with_name(self.db.name + side).unlink(missing_ok=True)

    def test_reads_the_latest_report_after_a_clean_quit(self):
        self.ride("old\n", "new\n")
        before = self.db.read_bytes()
        result = self.report()
        self.assertEqual((result.returncode, result.stdout), (0, "new\n"), result.stderr)
        self.assertEqual(self.db.read_bytes(), before)

    def test_never_falls_back_to_an_older_report(self):
        self.ride("old\n", None)
        result = self.report()
        self.assertEqual((result.returncode, result.stdout), (1, ""))
        self.assertIn("No bike report for the latest ride", result.stderr)

    def test_a_missing_file_is_an_error_and_is_not_created(self):
        result = self.report()
        self.assertEqual((result.returncode, result.stdout), (1, ""))
        self.assertIn("Could not read the bike report", result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        self.assertEqual(list(self.db.parent.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
