"""Local-process end-to-end test: genuine HTTP, SQLite and fault paths."""
import contextlib
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import time
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def request(url, data=None):
    body = None if data is None else json.dumps(data).encode()
    req = Request(url, data=body, headers={"Content-Type": "application/json"})
    with urlopen(req, timeout=6) as response:
        return json.load(response)


def wait(url):
    for _ in range(100):
        try:
            return request(url)
        except Exception:
            time.sleep(0.05)
    raise RuntimeError(f"server did not start: {url}")


def main():
    subprocess.run([str(Path.home() / ".cargo/bin/cargo"), "build", "--bins"], cwd=ROOT, check=True)
    ports = {name: port() for name in ("engine", "gateway", "inventory", "payment")}
    engine = f"http://127.0.0.1:{ports['engine']}"
    processes = []
    with tempfile.TemporaryDirectory() as tmp:
        try:
            binaries = ROOT / "target/debug"
            for name in ("engine", "gateway", "inventory", "payment"):
                env = os.environ | {
                    "PORT": str(ports[name]), "CHRONOS_DB": f"{tmp}/engine.db",
                    "CHRONOS_ENGINE": engine, "INVENTORY_URL": f"http://127.0.0.1:{ports['inventory']}",
                    "PAYMENT_URL": f"http://127.0.0.1:{ports['payment']}",
                    "CHRONOS_SERVICE_DB": f"{tmp}/{name}.db",
                }
                command = [str(binaries / ("chronos-engine" if name == "engine" else "chronos-service"))]
                if name != "engine":
                    command.append(name)
                processes.append(subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE))
            wait(f"{engine}/api/health")
            for name in ("gateway", "inventory", "payment"):
                wait(f"http://127.0.0.1:{ports[name]}/health")
            expected = {
                "normal": (True, set()), "latency": (False, {"timeout_cascade"}),
                "outage": (False, {"service_failure"}), "drop": (False, {"message_dropped"}),
                "database": (False, {"database_failure"}), "race": (True, {"concurrent_write"}),
                "inconsistent": (False, {"inconsistent_state"}),
            }
            for scenario, (success, required) in expected.items():
                result = request(f"http://127.0.0.1:{ports['gateway']}/demo/run", {"scenario": scenario})
                run_id = result["run_id"]
                events = request(f"{engine}/api/runs/{run_id}/events")
                findings = request(f"{engine}/api/runs/{run_id}/findings")
                state = request(f"{engine}/api/runs/{run_id}/state?cursor={len(events)}")
                assert result["success"] == success, (scenario, result)
                assert required <= {item["kind"] for item in findings}, (scenario, findings)
                assert len(events) >= 8, (scenario, len(events))
                assert len({event["trace_id"] for event in events}) == 1
                assert len({event["span_id"] for event in events}) >= 2
                assert state["total"] == len(events)
                assert any(key.startswith("gateway/order/") for key in state["state"])
                if scenario == "race":
                    with sqlite3.connect(f"{tmp}/inventory.db") as db:
                        quantity = db.execute("SELECT quantity FROM stock WHERE run_id=?", (run_id,)).fetchone()[0]
                    assert quantity == 9, quantity
                    assert sum(event["kind"] == "inventory_reserved" for event in events) == 2
                if scenario == "latency":
                    assert any(event["kind"] == "inventory_reserved" for event in events), "late worker effect missing"
                print(f"{scenario}: {len(events)} events, {len(findings)} findings, success={success}")
            print("E2E PASS: 7 scenarios, HTTP recording, replay, and analysis")
        finally:
            for proc in processes:
                proc.terminate()
            for proc in processes:
                with contextlib.suppress(subprocess.TimeoutExpired):
                    proc.wait(timeout=3)
                if proc.poll() is None:
                    proc.kill()


if __name__ == "__main__":
    main()
