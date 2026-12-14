"""Instrument one synthetic Python process using only its standard library.

Start an isolated engine with CHRONOS_SERVICES=warehouse and PORT=18090.
Run python3 examples/warehouse.py. Only the explicit calls below emit data.
"""
import argparse
import json
import time
from urllib.request import Request, ProxyHandler, build_opener
from uuid import uuid4


class Recorder:
    """A single actor. Do not share this scalar clock across concurrent actors."""

    def __init__(self, port):
        self.origin = f"http://127.0.0.1:{port}/api"
        self.http = build_opener(ProxyHandler({}))
        self.run = self.post("/runs", {"scenario": "warehouse_example"})["id"]
        self.trace = uuid4().hex
        self.tick = 0
        self.parent = None

    def post(self, route, data):
        req = Request(self.origin + route, data=json.dumps(data).encode(),
                      headers={"Content-Type": "application/json"})
        with self.http.open(req, timeout=8) as res:
            return json.load(res)

    def emit(self, kind, span, detail, *, stock=None):
        self.tick += 1
        event_id = uuid4().hex
        self.post("/events", {
            "run_id": self.run, "id": event_id, "kind": kind, "service": "warehouse",
            "lamport": self.tick, "vector": {"warehouse": self.tick},
            "parents": [self.parent] if self.parent else [],
            "trace_id": self.trace, "span_id": span, "time_ms": time.time_ns() // 1_000_000,
            "detail": {"schema_version": 1, **detail},
            "effect": None if stock is None else {"op": "set", "key": "stock", "value": stock},
            "external": False,
        })
        self.parent = event_id


def reserve(stock, requested, recorder):
    span = uuid4().hex[:16]
    call = {"function": "reserve", "call_id": span}
    recorder.emit("function_call", span, {**call, "requested": requested})
    try:
        if requested > stock:
            raise ValueError("out of stock")
        stock -= requested
        recorder.emit("variable_mutation", span, {
            **call, "variable": "stock", "reads": ["warehouse/stock"],
        }, stock=stock)
    except ValueError as error:
        # Capture only the approved classification. Never serialize local variables.
        recorder.emit("exception", span, {
            **call, "class": type(error).__name__, "reads": ["warehouse/stock"],
        })
        raise
    recorder.emit("function_return", span, {**call, "value": stock, "reads": ["warehouse/stock"]})
    return stock


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=18090)
    port = parser.parse_args().port
    record = Recorder(port)
    stock = 3
    record.emit("stock_counted", uuid4().hex[:16], {"unit": "boxes"}, stock=stock)
    stock = reserve(stock, 2, record)
    try:
        reserve(stock, 2, record)
    except ValueError:
        pass
    base = "/runs/" + record.run
    record.post(base + "/seal", {})
    before = record.post(base + "/query", {"query": 'BEFORE CALL "reserve"'})["result"]
    preceding = record.post(base + "/query", {"query": "PRECEDING EXCEPTION"})["result"]
    after = record.post(base + "/query", {"query": "STATE AT 6"})["result"]
    print(json.dumps({"run_id": record.run, "initial": before["state"]["warehouse/stock"],
                      "remaining": after["state"]["warehouse/stock"],
                      "exception_at": preceding["before"]}))


if __name__ == "__main__":
    main()
