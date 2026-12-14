"""Exercise the public recorder boundary on a private synthetic log."""
import subprocess
import sys
import json
import tempfile
from urllib.error import HTTPError
from e2e import Demo, ROOT, request


def reject(url, data):
    try:
        request(url, data)
    except HTTPError as error:
        assert 400 <= error.code < 500
        return
    raise AssertionError("input should have been rejected")


def main():
    subprocess.run(["cargo", "build", "--locked", "--bins"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        services = Demo(tmp)
        services.start("engine", overrides={"CHRONOS_SERVICES": "warehouse", "CHRONOS_LAB": "0"})
        try:
            api = services.engine + "/api"
            run = request(api + "/runs", {"scenario": "test"})["id"]
            url = api + "/runs/" + run
            event = {
                "id": "e1", "run_id": run, "kind": "variable_mutation", "service": "warehouse",
                "lamport": 1, "vector": {"warehouse": 1}, "parents": [],
                "trace_id": "trace", "span_id": "span", "time_ms": 1, "external": False,
                "detail": {"schema_version": 1, "example": [{"api_key": "synthetic-value"}]},
                "effect": {"op": "set", "key": "contact", "value": "example@example.invalid"},
            }
            submit = api + "/events"
            reject(submit, event | {"service": "other"})
            reject(submit, event | {"detail": {"schema_version": 2}})
            reject(submit, event | {"kind": "file_write", "detail": {"file": "../outside"}})
            assert request(submit, event)["inserted"]
            assert not request(submit, event)["inserted"]
            secret = event | {
                "id": "e2", "parents": ["e1"], "lamport": 2, "vector": {"warehouse": 2},
                "detail": {"variable": "password", "before": "synthetic-old", "after": "synthetic-new"},
                "effect": {"op": "set", "key": "password", "value": "synthetic-new"},
            }
            assert request(submit, secret)["inserted"]
            assert request(url + "/seal", {})["events"] == 2
            reject(submit, event | {"id": "extra"})
            assert not request(url + "/stats")["lab_enabled"]
            assert request(url + "/verify")["verified"]
            history = request(url + "/events?offset=0&limit=1")
            assert history[0]["detail"]["example"][0]["api_key"] == "[redacted]"
            second = request(url + "/events?offset=1&limit=1")[0]
            assert second["detail"] == {"redacted": True}
            assert second["effect"]["value"] == "[redacted]"
            assert request(url + "/state?compact=true")["state"] == {
                "warehouse/contact": "[redacted]", "warehouse/password": "[redacted]",
            }
            assert request(url + "/search?q=contact")[0]["cursor"] == 1
            reject(url + "/sweep", {"requests": [{"label": "off", "cursor": 0,
                   "intervention": {"kind": "db_success", "value": False}}]})
            sample = json.loads(subprocess.check_output([
                sys.executable, ROOT / "examples/warehouse.py", "--port", str(services.ports["engine"]),
            ]))
            assert (sample["initial"], sample["remaining"], sample["exception_at"]) == (3, 1, 6)
            example = api + "/runs/" + sample["run_id"]
            assert request(example + "/verify")["events"] == 6
            assert request(example + "/interventions?cursor=0") == []
            print("CAPTURE PASS: policy, schema, redaction, paging, retries, standalone Python recording")
        finally:
            services.stop("engine")


if __name__ == "__main__":
    main()
