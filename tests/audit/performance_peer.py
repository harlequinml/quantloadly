#!/usr/bin/python3
"""Deterministic latency model for PerformanceProbe, copied beside it as quantloadlyd."""
from concurrent.futures import ThreadPoolExecutor
import json
import sys
import time
from mock_viewmodel_daemon import FIXED_RESULTS


def respond(request):
    time.sleep(0.010)
    print(json.dumps(dict(jsonrpc="2.0", id=request["id"], result=FIXED_RESULTS[request["method"]])), flush=True)


with ThreadPoolExecutor(4) as pool:
    for line in sys.stdin:
        pool.submit(respond, json.loads(line))
