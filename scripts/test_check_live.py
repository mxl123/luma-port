"""Exercise the packaged read-only diagnostic with a synthetic local server."""
import json
import secrets
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from unittest.mock import patch

import check_live


class LiveCheck(unittest.TestCase):
    def setUp(self):
        self.key = secrets.token_hex(16)
        self.calls = []
        self.mode = "active"
        test = self

        class Loopback(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_POST(self):
                test.assertEqual(self.path, "/mcp/" + test.key)
                packet = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                method = packet["method"]
                if method == "initialize":
                    result = dict(serverInfo=dict(name="lumaport", version="0.2.0"))
                elif method == "tools/list":
                    names = check_live.TOOLS - ({"key"} if test.mode == "missing" else set())
                    result = dict(tools=[dict(name=name) for name in names])
                else:
                    test.assertEqual(method, "tools/call")
                    test.assertEqual(packet["params"]["arguments"], {})
                    name = packet["params"]["name"]
                    test.calls.append(name)
                    if name == "safety_status":
                        output = dict(paused=True)
                    elif name == "screen_info":
                        output = dict(width=414, height=736)
                    elif name == "status":
                        output = dict(route={"unpaired": "none", "invalid": "bad"}.get(test.mode, "ble"),
                                      calibrated=True, endpoint="private-endpoint")
                    else:
                        test.assertEqual(name, "stream_status")
                        output = dict(connected=test.mode != "offline", epoch=3, seq=57,
                                      age_ms=40, decode_ms=1.3, fps=60, max_frame_gap_ms=24)
                    output["unknown_field"] = test.key
                    result = dict(content=[dict(text=json.dumps(output))])
                response = dict(jsonrpc="2.0", id=packet["id"], result=result)
                if test.mode == "error":
                    response = dict(id=packet["id"], error=dict(code=-1, message=test.key))
                body = json.dumps(response).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = HTTPServer(("127.0.0.1", 0), Loopback)
        self.settings = dict(port=self.server.server_port, mcp_key=self.key)
        self.thread = threading.Thread(target=self.server.serve_forever, args=(0.02,), daemon=True)
        self.thread.start()

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()

    def test_connected_no_input_no_unknown_fields(self):
        result = check_live.check(self.settings, 0)
        self.assertEqual(self.calls, ["screen_info", "safety_status", "stream_status"])
        self.assertEqual((result["tools"], result["distinct_frames"]), (19, 1))
        self.assertIn("verify_pointer", check_live.TOOLS)
        self.assertEqual((result["stream_epoch"], result["latest_seq"]), (3, 57))
        self.assertTrue(result["paused"])
        self.assertEqual(result["sampled_decode_ms"]["p95"], 1.3)
        self.assertNotIn(self.key, json.dumps(result))

    def test_offline_has_no_fake_zero_latency(self):
        self.mode = "offline"
        result = check_live.check(self.settings, 0)
        self.assertEqual(result["sessions"], 0)
        self.assertIsNone(result["stream_epoch"])
        self.assertIsNone(result["latest_seq"])
        self.assertIsNone(result["sampled_decode_ms"])

    def test_board_check_is_opt_in_and_distinguishes_an_unpaired_phone(self):
        result = check_live.check(self.settings, 0, require_board=True)
        self.assertEqual(self.calls, ["screen_info", "safety_status", "stream_status", "status"])
        self.assertEqual(result["board_route"], "ble")
        self.assertTrue(result["calibrated"])
        self.assertNotIn("private-endpoint", json.dumps(result))
        self.assertNotIn(self.key, json.dumps(result))
        self.mode = "unpaired"
        self.assertEqual(check_live.check(self.settings, 0, require_board=True)["board_route"], "none")
        self.mode = "invalid"
        with self.assertRaisesRegex(RuntimeError, "Invalid board route"):
            check_live.check(self.settings, 0, require_board=True)

    def test_unexpected_tools_and_error_do_not_echo_response(self):
        for self.mode in ("missing", "error"):
            with self.assertRaises(RuntimeError) as caught:
                check_live.check(self.settings, 0)
            self.assertNotIn(self.key, str(caught.exception))
        self.assertFalse(self.calls)

    def test_invalid_settings_do_not_open_any_connection(self):
        with patch("http.client.HTTPConnection") as connection:
            for invalid in (dict(port=1), dict(mcp_key=self.key + "/x")):
                with self.assertRaises(RuntimeError):
                    check_live.check({**self.settings, **invalid}, 0)
            connection.assert_not_called()


if __name__ == "__main__":
    unittest.main()
