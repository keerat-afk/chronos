"""Benchmark Studio against a sealed synthetic counter file without recording new data.

Run cargo build --release --bins and npm --prefix web run build first.
Use a dedicated benchmark database with its engine stopped.
"""
import os
from pathlib import Path
import sqlite3
import subprocess
import sys

from e2e import ROOT, port, wait


def main():
    db = Path(sys.argv[1]).resolve(strict=True)
    with sqlite3.connect(db.as_uri() + "?mode=ro", uri=True) as conn:
        runs = conn.execute("SELECT id,scenario,sealed FROM runs").fetchall()
        if runs != [("benchmark", "synthetic", 1)]:
            raise SystemExit("Expected one sealed synthetic counter recording")
    engine_port, studio_port = port(), port()
    while studio_port == engine_port:
        studio_port = port()
    engine = f"http://127.0.0.1:{engine_port}"
    studio = f"http://127.0.0.1:{studio_port}"
    web = ROOT / "web"
    workers = []
    try:
        env = os.environ | {
            "PORT": str(engine_port), "CHRONOS_BIND": "127.0.0.1",
            "CHRONOS_ENGINE": engine, "CHRONOS_DB": str(db),
            "CHRONOS_LAB": "0", "CHRONOS_SERVICES": "", "STUDIO_URL": studio,
        }
        workers.append(subprocess.Popen(
            [ROOT / "target/release/chronos-engine"], env=env, stdout=subprocess.DEVNULL,
        ))
        wait(engine + "/api/health")
        workers.append(subprocess.Popen(
            [web / "node_modules/.bin/vite", "preview", "--host", "127.0.0.1",
             "--port", str(studio_port), "--strictPort"],
            cwd=web, env=env, stdout=subprocess.DEVNULL,
        ))
        wait(studio + "/api/health")
        subprocess.run(["node", "tests/studio.mjs", "--bench", "--existing"],
                       cwd=web, env=env, timeout=120, check=True)
    finally:
        for worker in reversed(workers):
            if worker.poll() is None:
                worker.terminate()
                try:
                    worker.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    worker.kill()
                    worker.wait()


if __name__ == "__main__":
    main()
