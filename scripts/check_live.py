"""Read-only MCP health check. Run while LumaPort is open. Python 3.9+, standard library.

Checks the local tool list, screen geometry, pause state and stream counters.
With --require-board also requests read-only board status. Never captures the
screen, sends HID input or prints credentials, endpoints or raw errors.
"""
import argparse
import http.client
import json
import math
import re
import sys
import time
from pathlib import Path

PROTOCOL = "2025-06-18"
TOOLS = set("""status screen_info set_screen_size stream_status screenshot tap move_to verify_pointer
long_press swipe type key scroll home_screen pointer_home wait_change observe_change
safety_hold safety_status""".split())


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def percentiles(data):
    if not data:
        return None
    ordered = sorted(data)
    return {f"p{p}": round(ordered[math.ceil(len(data) * p / 100) - 1], 3)
            for p in (50, 95)}


def check(settings, seconds, require_board=False):
    port, key = settings["port"], settings["mcp_key"]
    require(type(port) is int and 1024 < port <= 65535 and
            re.fullmatch(r"[a-fA-F0-9]{32}", key), "Invalid LumaPort settings")
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=4)
    rid = 0

    def call(method, params):
        nonlocal rid
        rid += 1
        body = json.dumps(dict(jsonrpc="2.0", id=rid, method=method, params=params))
        headers = {"Accept": "application/json, text/event-stream",
                   "Content-Type": "application/json", "MCP-Protocol-Version": PROTOCOL}
        connection.request("POST", f"/mcp/{key}", body, headers)
        res = connection.getresponse()
        require(res.status == 200, f"HTTP {res.status} for {method}")
        answer = json.loads(res.read(1024 * 1024))
        require(answer.get("id") == rid and "result" in answer
                and not answer["result"].get("isError"), f"{method} failed")
        return answer["result"]

    def read(tool):
        require(tool in {"screen_info", "safety_status", "stream_status"}
                or (require_board and tool == "status"), "Read-only check")
        return json.loads(call("tools/call", dict(name=tool, arguments={}))["content"][0]["text"])

    try:
        info = call("initialize", dict(protocolVersion=PROTOCOL, capabilities={},
                    clientInfo=dict(name="lumaport-check", version="1")))["serverInfo"]
        require(info["name"] == "lumaport" and re.fullmatch(r"\d+\.\d+\.\d+", info["version"]),
                "Unexpected MCP server")
        tools = [t["name"] for t in call("tools/list", {})["tools"]]
        require(set(tools) == TOOLS and len(tools) == len(TOOLS), "Unexpected tool list")
        screen = read("screen_info")
        width, height = screen["width"], screen["height"]
        require(type(width) is int and type(height) is int and 100 <= width <= height <= 4096,
                "Invalid portrait geometry")
        paused = read("safety_status")["paused"]
        require(type(paused) is bool, "Invalid pause state")
        rtt, samples = [], []
        start = time.monotonic()
        while True:
            t = time.monotonic()
            status = read("stream_status")
            rtt.append((time.monotonic() - t) * 1000)
            require(type(status["connected"]) is bool, "Invalid mirror status")
            if status["connected"]:
                samples.append(status)
            left = seconds - (time.monotonic() - start)
            if left <= 0:
                break
            time.sleep(min(0.2, left))
        # Polls sample only the most recent frame. Never call these all-frame percentiles.
        unique = {(int(s["epoch"]), int(s["seq"])): s for s in samples}
        board = {}
        if require_board:
            data = read("status")
            require(data.get("route") in ("usb", "ble", "none"), "Invalid board route")
            board = dict(board_route=data["route"], calibrated=data.get("calibrated") is True)
        return dict(**board, version=info["version"], tools=len(tools), portrait=[width, height],
                    paused=paused, connected=status["connected"], polls=len(rtt),
                    connected_polls=len(samples), distinct_frames=len(unique),
                    sessions=len({e for e, _ in unique}),
                    stream_epoch=int(status["epoch"]) if status["connected"] else None,
                    latest_seq=int(status["seq"]) if status["connected"] else None,
                    status_rpc_ms=percentiles(rtt),
                    sampled_age_ms=percentiles([int(s["age_ms"]) for s in samples]),
                    sampled_decode_ms=percentiles([float(s["decode_ms"]) for s in unique.values()]),
                    sampled_fps=percentiles([float(s["fps"]) for s in samples]),
                    max_reported_gap_ms=max((float(s["max_frame_gap_ms"]) for s in samples),
                                            default=None))
    finally:
        connection.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path,
                        default=Path.home() / ".config" / "lumaport" / "settings.json")
    parser.add_argument("--seconds", type=int, default=0, help="sample at ~5 Hz for 0-3600 seconds")
    parser.add_argument("--require-stream", action="store_true",
                        help="fail if a confirmed stream isn't present for the full check")
    parser.add_argument("--require-board", action="store_true",
                        help="require a response from the ESP32 and report its HID route")
    parser.add_argument("--require-hid", action="store_true",
                        help="also require an active BLE or USB HID route to the phone")
    args = parser.parse_args()
    if not 0 <= args.seconds <= 3600:
        parser.error("expected 0-3600 seconds")
    try:
        report = check(json.loads(args.config.read_text(encoding="utf-8")), args.seconds,
                       require_board=args.require_board or args.require_hid)
        print(json.dumps(report, indent=2, allow_nan=False))
        if args.require_hid:
            require(report["board_route"] != "none", "Board has no active HID route")
        if args.require_stream:
            require(report["sessions"] == 1 and report["polls"] == report["connected_polls"],
                    "No continuous confirmed stream during this check")
    except RuntimeError as err:
        print(f"Check failed: {err}", file=sys.stderr)
        return 1
    except (OSError, http.client.HTTPException, ValueError, TypeError, LookupError, AttributeError):
        print("Check failed. Open LumaPort and verify settings and local MCP status.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
