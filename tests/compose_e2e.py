"""End-to-end test for the running Docker Compose environment."""
import json
import os
from pathlib import Path
import subprocess
import time
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
ENGINE = os.environ.get("CHRONOS_URL", "http://localhost:8080")
GATEWAY = os.environ.get("CHRONOS_GATEWAY_URL", "http://localhost:8081")


def request(url, data=None):
    body = None if data is None else json.dumps(data).encode()
    with urlopen(Request(url, data=body, headers={"Content-Type": "application/json"}), timeout=7) as response:
        return json.load(response)


def ready(url):
    for _ in range(100):
        try:
            return request(url)
        except Exception:
            time.sleep(0.1)
    raise RuntimeError(f"not ready: {url}")


def main():
    ready(f"{ENGINE}/api/health")
    ready(f"{GATEWAY}/health")
    expected = {
        "normal": (True, set()),
        "latency": (False, {"timeout_cascade", "orphaned_reservation"}),
        "outage": (False, {"service_failure"}),
        "drop": (False, {"message_dropped"}),
        "database": (False, {"database_failure"}),
        "race": (True, {"concurrent_write"}),
        "inconsistent": (False, {"inconsistent_state"}),
    }
    created = []
    for scenario, (success, required) in expected.items():
        result = request(f"{GATEWAY}/demo/run", {"scenario": scenario})
        run_id = result["run_id"]
        created.append(run_id)
        events = request(f"{ENGINE}/api/runs/{run_id}/events")
        findings = request(f"{ENGINE}/api/runs/{run_id}/findings")
        state = request(f"{ENGINE}/api/runs/{run_id}/state?cursor={len(events)}")
        assert result["success"] == success, (scenario, result)
        assert required <= {finding["kind"] for finding in findings}, (scenario, findings)
        assert state["total"] == len(events)
        assert all(event["run_id"] == run_id for event in events)
        print(f"{scenario}: {len(events)} events, {len(findings)} findings")
    subprocess.run(["docker", "compose", "restart", "engine"], cwd=ROOT, check=True, stdout=subprocess.DEVNULL)
    ready(f"{ENGINE}/api/health")
    persisted = {run["id"] for run in request(f"{ENGINE}/api/runs")}
    assert set(created) <= persisted, "recorded runs did not survive engine restart"
    for run_id in created:
        assert request(f"{ENGINE}/api/runs/{run_id}/state")["total"] > 0
    print("COMPOSE E2E PASS: 7 scenarios, reconstruction and restart persistence")


if __name__ == "__main__":
    main()
