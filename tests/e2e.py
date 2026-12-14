"""Local-process end-to-end test: genuine HTTP, SQLite and fault paths."""
import argparse
import contextlib
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import socket
import shutil
import sqlite3
import statistics
import subprocess
import tempfile
import time
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
SCENARIOS = {
    "normal": (True, set()),
    "latency": (False, {"timeout_cascade", "orphaned_reservation"}),
    "outage": (False, {"service_failure"}),
    "drop": (False, {"message_dropped"}),
    "database": (False, {"database_failure"}),
    "race": (True, {"concurrent_write"}),
    "inconsistent": (False, {"inconsistent_state"}),
    "duplicate": (False, {"duplicate_delivery"}),
    "wrong_total": (False, {"order_total_incorrect"}),
    "delayed_message": (True, {"message_delayed"}),
    "job_failure": (False, {"job_failed"}),
}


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


def check_trace(events):
    seen = {}
    calls = {}
    assert len({e["trace_id"] for e in events}) == 1
    assert len({e["span_id"] for e in events}) >= 2
    for event in events:
        assert event["id"] not in seen
        for parent_id in event["parents"]:
            parent = seen[parent_id]
            assert parent["lamport"] < event["lamport"]
            assert all(event["vector"][k] >= v for k, v in parent["vector"].items())
        seen[event["id"]] = event
        detail = event["detail"]
        source = detail["source"]
        assert source["file"] in ("src/bin/service.rs", "src/bin/service/jobs.rs")
        lines = source["snippet"].splitlines()
        line = lines[source["line"] - source["start_line"]]
        assert ".event(" in line, source
        assert detail["task_id"] and detail["thread_id"]
        if event["kind"] == "function_call":
            calls[detail["call_id"]] = (detail["function"], event["span_id"])
        if event["kind"] == "function_return":
            assert calls.pop(detail["call_id"]) == (detail["function"], event["span_id"])
    assert not calls


def check_checkout(scenario, state, events):
    kinds = [e["kind"] for e in events]
    assert state["gateway/total_cents"] == (5000 if scenario == "wrong_total" else 4500)
    charges = 0 if scenario in {"job_failure", "inconsistent", "outage", "drop"} else 1
    if scenario == "duplicate":
        charges = 2
        tasks = [e["detail"] for e in events if e["kind"] == "task_scheduled"]
        assert [t["attempt"] for t in tasks] == [1, 2]
        assert tasks[0]["message_id"] == tasks[1]["message_id"]
    if scenario == "job_failure":
        error = next(e["detail"] for e in events if e["kind"] == "exception")
        assert error["transaction"] == "rolled_back"
        assert "job_failed" in kinds
    if scenario == "delayed_message":
        delay = next(e["detail"] for e in events if e["kind"] == "message_delayed")
        assert delay["delay_ms"] >= 120 > delay["budget_ms"]
    if scenario == "wrong_total":
        assert state["gateway/discount_cents"] == 0
        assert "order_total_incorrect" in kinds
    assert kinds.count("task_scheduled") == kinds.count("task_started")
    assert kinds.count("file_write") == kinds.count("file_delete") == charges
    assert state.get("payment/charged_cents", 0) == state["gateway/total_cents"] * charges
    return charges


class Demo:
    """Own only the child processes and temporary files created for this test."""

    def __init__(self, tmp):
        self.tmp = Path(tmp)
        self.processes = {}
        self.ports = {}
        for name in ("engine", "gateway", "inventory", "payment"):
            candidate = port()
            while candidate in self.ports.values():
                candidate = port()
            self.ports[name] = candidate
        self.engine = self.url("engine")
        self.gateway = self.url("gateway") + "/demo/run"

    def url(self, name):
        return f"http://127.0.0.1:{self.ports[name]}"

    def start(self, name, *, overrides=None):
        assert name not in self.processes
        env = os.environ | {
            "PORT": str(self.ports[name]),
            "CHRONOS_BIND": "127.0.0.1",
            "CHRONOS_LAB": "1",
            "CHRONOS_SERVICES": "gateway,inventory,payment",
            "CHRONOS_DB": str(self.tmp / "engine.db"),
            "CHRONOS_ENGINE": self.engine,
            "INVENTORY_URL": self.url("inventory"),
            "PAYMENT_URL": self.url("payment"),
            "CHRONOS_SERVICE_DB": str(self.tmp / f"{name}.db"),
        }
        env.update(overrides or {})
        binaries = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve() / "debug"
        command = [str(binaries / ("chronos-engine" if name == "engine" else "chronos-service"))]
        if name != "engine":
            command.append(name)
        self.processes[name] = subprocess.Popen(command, env=env, cwd=self.tmp, stdout=subprocess.DEVNULL)
        health = "/api/health" if name == "engine" else "/health"
        wait(self.url(name) + health)

    def stop(self, name, *, crash=False):
        child = self.processes.pop(name)
        if crash:
            child.kill()
        else:
            child.terminate()
        try:
            child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


@contextlib.contextmanager
def demo():
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
    subprocess.run([cargo, "build", "--bins"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        services = Demo(tmp)
        try:
            for name in services.ports:
                services.start(name)
            yield services
        finally:
            for name in list(services.processes):
                services.stop(name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--timings", action="store_true", help="also time ten checkouts per scenario")
    timings = parser.parse_args().timings
    with demo() as services:
        engine, gateway, tmp = services.engine, services.gateway, services.tmp
        for scenario, (success, required) in SCENARIOS.items():
            result = request(gateway, {"scenario": scenario})
            run_id = result["run_id"]
            events = request(f"{engine}/api/runs/{run_id}/events")
            findings = request(f"{engine}/api/runs/{run_id}/findings")
            state = request(f"{engine}/api/runs/{run_id}/state?cursor={len(events)}")
            assert result["success"] == success, (scenario, result)
            check_trace(events)
            charges = check_checkout(scenario, state["state"], events)
            with sqlite3.connect(f"{tmp}/payment.db") as db:
                count, amount = db.execute(
                    "SELECT COUNT(*), COALESCE(SUM(cents),0) FROM charges WHERE run_id=?", (run_id,)
                ).fetchone()
            assert count == charges
            assert amount == state["state"].get("payment/charged_cents", 0)
            assert not list(Path(tmp).glob(".chronos-*.receipt"))
            assert required <= {item["kind"] for item in findings}, (scenario, findings)
            assert state["total"] == len(events)
            assert any(key.startswith("gateway/order/") for key in state["state"])
            if scenario == "wrong_total":
                index = next(i for i, e in enumerate(events) if e["detail"].get("variable") == "discount_cents")
                prefix = request(f"{engine}/api/runs/{run_id}/state?cursor={index + 1}")["state"]
                assert prefix["gateway/discount_cents"] == 0 and "gateway/total_cents" not in prefix
            if scenario == "database":
                with sqlite3.connect(f"{tmp}/inventory.db") as db:
                    assert db.execute("SELECT quantity FROM stock WHERE run_id=?", (run_id,)).fetchone() == (10,)
            if scenario == "race":
                with sqlite3.connect(f"{tmp}/inventory.db") as db:
                    quantity = db.execute("SELECT quantity FROM stock WHERE run_id=?", (run_id,)).fetchone()[0]
                assert quantity == 9, quantity
                assert sum(event["kind"] == "inventory_reserved" for event in events) == 2
            if scenario == "latency":
                assert any(event["kind"] == "inventory_reserved" for event in events), "late worker effect missing"
                timeout = next(e["detail"] for e in events if e["kind"] == "timeout")
                assert timeout["evidence"] == "timing_only" and timeout["deadline_ms"] == 300
            print(f"{scenario}: {len(events)} events, {len(findings)} findings, success={success}")
        with ThreadPoolExecutor(max_workers=4) as pool:
            results = list(pool.map(lambda _: request(gateway, {"scenario": "normal"}), range(4)))
        assert all(r["success"] for r in results)
        assert len({r["run_id"] for r in results}) == 4
        for result in results:
            state = request(f"{engine}/api/runs/{result['run_id']}/state")["state"]
            assert state["payment/charged_cents"] == 4500
            assert state[f"gateway/order/{result['order_id']}"]["status"] == "complete"
        print(f"E2E PASS: {len(SCENARIOS)} scenarios, concurrent orders, HTTP recording, replay and analysis")
        if timings:
            for scenario in ("normal", "wrong_total", "duplicate", "job_failure", "delayed_message"):
                samples = []
                for _ in range(10):
                    start = time.perf_counter_ns()
                    result = request(gateway, {"scenario": scenario})
                    samples.append((time.perf_counter_ns() - start) / 1e6)
                    assert result["success"] == SCENARIOS[scenario][0]
                print(f"{scenario}: {statistics.median(samples):.2f} ms median, {max(samples):.2f} ms max")


if __name__ == "__main__":
    main()
