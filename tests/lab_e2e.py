"""Exercise offline branching against the real HTTP engine and SQLite recordings."""
import hashlib
from urllib.error import HTTPError

from e2e import demo, request


def service_files(workspace):
    # Include sidecars so that a service write hidden in SQLite WAL is observable.
    return {
        p.name: hashlib.sha256(p.read_bytes()).hexdigest()
        for p in workspace.iterdir() if p.is_file() and not p.name.startswith("engine.db")
    }


def reject(url, payload):
    try:
        request(url, payload)
    except HTTPError as error:
        assert 400 <= error.code < 500, error.read()
        return
    raise AssertionError(f"Invalid request was accepted: {payload}")


def check_evidence(url, events):
    query = request(f"{url}/query", {"query": 'FIRST CHANGE "gateway/discount_cents"'})
    assert query["result"]["cursor"] == 5, query
    before = request(f"{url}/state?cursor=4")["state"]
    after = request(f"{url}/state?cursor=5")["state"]
    assert "gateway/discount_cents" not in before and after["gateway/discount_cents"] == 0
    assert events[-1]["kind"] == "order_failed"
    explanation = request(f"{url}/explain?cursor={len(events)}")
    path = explanation["path"]
    assert path[0] == 5 and path[-1] == len(events), explanation
    assert explanation["evidence"] == [events[n - 1]["id"] for n in path]
    assert explanation["alternatives"]
    reject(f"{url}/fork", {"cursor": 5, "label": "late",
                          "intervention": {"kind": "discount_cents", "value": 500}})
    reject(f"{url}/fork", {"cursor": 4, "label": "bad type",
                          "intervention": {"kind": "discount_cents", "value": "500"}})


def check_model_clocks(events):
    last = {}
    for event in events:
        vector = event["vector"]
        previous = last.get(event["service"], {})
        assert all(vector.get(k, 0) >= v for k, v in previous.items())
        assert vector[event["service"]] > previous.get(event["service"], 0)
        last[event["service"]] = vector


def check_sweep(runs, parent, root):
    # All seven model decisions are changed independently on the repaired checkout.
    cases = {
        "discount_cents": (0, "order_total_incorrect"),
        "api_approved": (False, "payment_declined"),
        "job_success": (False, "job_failed"),
        "payment_first": (True, "order_completed"),
        "db_success": (False, "database_failure"),
        "timeout_ms": (15, "timeout"),
        "duplicate": (True, "duplicate_delivery"),
    }
    choices = request(f"{parent}/interventions?cursor=4")
    assert {item["kind"] for item in choices} == set(cases)
    jobs = [
        {"cursor": 4, "label": f"Vary {kind}", "intervention": {"kind": kind, "value": value}}
        for kind, (value, _) in cases.items()
    ]
    reject(f"{parent}/sweep", {"requests": []})
    reject(f"{parent}/sweep", {"requests": jobs + jobs})
    batch = request(f"{parent}/sweep", {"requests": jobs})
    assert len(batch) == len(jobs) and len({b["id"] for b in batch}) == len(jobs), batch
    children = {}
    for job, branch in zip(jobs, batch):
        kind = job["intervention"]["kind"]
        assert branch["intervention"] == job["intervention"], branch
        assert f"{runs}/{branch['parent_id']}" == parent
        assert f"{runs}/{branch['root_id']}" == root
        assert branch["control_matches_recorded_state"] and branch["first_divergence"]
        assert branch["after"] == ("complete" if kind == "payment_first" else "failed")
        url = f"{runs}/{branch['id']}"
        events = request(f"{url}/events")
        check_model_clocks(events)
        assert any(e["kind"] == cases[kind][1] for e in events)
        children[url] = branch["sha256"]
        if kind == "timeout_ms":
            deadline = url

    # Only one worker fits in 15 virtual ms. Change its identity in a third generation.
    nested = request(f"{deadline}/fork", {
        "cursor": 4, "label": "Capture before deadline",
        "intervention": {"kind": "payment_first", "value": True},
    })
    assert f"{runs}/{nested['root_id']}" == root and nested["after"] == "failed"
    assert nested["minimum"]["minimum_size"] == 3, nested["minimum"]
    assert nested["minimum"]["trials"] == 8
    assert {item["kind"] for item in nested["minimum"]["sets"][0]} == {
        "discount_cents", "timeout_ms", "payment_first",
    }
    comparison = request(f"{deadline}/compare/{nested['id']}")
    assert comparison["left"]["inventory/stock/widget"] == 9
    assert "payment/charged_cents" not in comparison["left"]
    assert comparison["right"]["payment/charged_cents"] == 4500
    assert "inventory/stock/widget" not in comparison["right"]
    children[f"{runs}/{nested['id']}"] = nested["sha256"]
    return children


def main():
    fixes = {
        "wrong_total": ("discount_cents", 500),
        "job_failure": ("job_success", True),
        "duplicate": ("duplicate", False),
    }
    with demo() as services:
        runs = f"{services.engine}/api/runs"
        originals = {}
        for scenario in fixes:
            result = request(services.gateway, {"scenario": scenario})
            assert not result["success"]
            url = f"{runs}/{result['run_id']}"
            events = request(f"{url}/events")
            originals[scenario] = (url, result["order_id"], events)

        for worker in ("gateway", "payment", "inventory"):
            services.stop(worker)
        files = service_files(services.tmp)
        assert "payment.db" in files and "inventory.db" in files
        assert not any(name.endswith(".receipt") for name in files)
        check_evidence(originals["wrong_total"][0], originals["wrong_total"][2])

        branches = {}
        siblings = {}
        for scenario, (kind, value) in fixes.items():
            url, order, events = originals[scenario]
            branch = request(f"{url}/fork", {
                "cursor": 4, "label": f"Fix {scenario}", "intervention": {"kind": kind, "value": value},
            })
            assert branch["after"] == "complete", branch
            branch_url = f"{runs}/{branch['id']}"
            compare = request(f"{url}/compare/{branch['id']}")
            changes = {c["key"]: c for c in compare["changes"]}
            assert changes[f"gateway/order/{order}"]["before"] == {"status": "failed"}
            assert changes[f"gateway/order/{order}"]["after"] == {"status": "complete"}
            assert changes["payment/charged_cents"]["after"] == 4500
            if scenario == "wrong_total":
                assert branch["first_divergence"] == 5, branch
                early = request(f"{url}/fork", {
                    "cursor": 4, "label": "Mismatch and timeout",
                    "intervention": {"kind": "timeout_ms", "value": 5},
                })
                check_model_clocks(request(f"{runs}/{early['id']}/events"))
                siblings[f"{runs}/{early['id']}"] = early["sha256"]
                assert branch["minimum"]["minimum_size"] == 1
                assert branch["minimum"]["sets"] == [[{"kind": "discount_cents", "value": 500}]]
                assert branch["control_path"][0] == branch["branch_path"][0] == 5
                assert branch["branch_path"][-1] == len(request(f"{branch_url}/events"))
                duplicate = request(f"{url}/fork", {
                    "cursor": 0, "label": "Reproduce", "intervention": {"kind": kind, "value": value},
                })
                assert duplicate["sha256"] == branch["sha256"] and duplicate["id"] != branch["id"]
                assert request(f"{runs}/{duplicate['id']}/verify")["reproduced"]
                siblings[f"{runs}/{duplicate['id']}"] = duplicate["sha256"]
                assert changes["gateway/total_cents"]["before"] == 5000
                assert changes["gateway/total_cents"]["after"] == 4500
            if scenario == "job_failure":
                assert not changes["payment/charged_cents"]["before_present"]
            if scenario == "duplicate":
                assert changes["payment/charged_cents"]["before"] == 9000
            model = request(f"{branch_url}/events")
            check_model_clocks(model)
            assert all(not e["external"] and not e["kind"].startswith("file_") for e in model[4:])
            verified = request(f"{branch_url}/verify")
            assert verified["reproduced"] and verified["verified"], verified
            branches[scenario] = (branch_url, verified["sha256"], model)
            assert request(f"{url}/events") == events
            print(f"{scenario}: {kind}={value} -> complete, verified without checkout services")

        nested = check_sweep(runs, branches["wrong_total"][0], originals["wrong_total"][0])
        services.stop("engine", crash=True)
        services.start("engine")
        for scenario, (url, digest, model) in branches.items():
            verified = request(f"{url}/verify")
            assert verified["reproduced"] and verified["sha256"] == digest, verified
            assert request(f"{url}/events") == model
            original, _, events = originals[scenario]
            assert request(f"{original}/events") == events
        for url, digest in (nested | siblings).items():
            verified = request(f"{url}/verify")
            assert verified["reproduced"] and verified["sha256"] == digest, verified
        assert files == service_files(services.tmp), "service files changed while services were offline"
        print("LAB E2E PASS: evidence, three repairs, seven interventions, nested scheduling and crash recovery")


if __name__ == "__main__":
    main()
