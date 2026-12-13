from __future__ import annotations

import json
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import handler


class _Upstream(BaseHTTPRequestHandler):
    received_auth = None

    def do_POST(self) -> None:
        _Upstream.received_auth = self.headers.get("authorization")
        body = self.rfile.read(int(self.headers.get("content-length", "0")))

        response = json.dumps({"model": json.loads(body)["model"], "choices": []}).encode()

        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)

    def log_message(self, *_args) -> None:
        return


class ProxyTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), _Upstream)
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

        cls.url = f"http://127.0.0.1:{cls.server.server_address[1]}"

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=5)

    def test_forwards_non_streaming_request(self) -> None:
        event = {"body": json.dumps({"model": "alpha", "prompt": "hello", "max_tokens": 1})}

        with mock.patch.dict(
            "os.environ",
            {"BATCHWRIGHT_UPSTREAM_URL": self.url, "BATCHWRIGHT_UPSTREAM_TOKEN": "secret"},
        ):
            response = handler.lambda_handler(event, None)

        self.assertEqual(response["statusCode"], 200)
        self.assertEqual(json.loads(response["body"])["model"], "alpha")
        self.assertEqual(_Upstream.received_auth, "Bearer secret")

    def test_rejects_streaming(self) -> None:
        event = {"body": json.dumps({"model": "alpha", "prompt": "hello", "stream": True})}

        with mock.patch.dict("os.environ", {"BATCHWRIGHT_UPSTREAM_URL": self.url}):
            response = handler.lambda_handler(event, None)

        self.assertEqual(response["statusCode"], 422)
        self.assertEqual(json.loads(response["body"])["error"]["code"], "unsupported_capability")


if __name__ == "__main__":
    unittest.main()
