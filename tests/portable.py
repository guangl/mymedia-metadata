"""Use the published Rust entry point against isolated loopback websites."""

import json
import os
import subprocess
import sys
import threading
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse


ROOT = Path(__file__).resolve().parents[1]
SUMMARY = "少女踏上了穿越星空尋找月亮的旅程。"


def entity():
    def claim(value):
        return [{"mainsnak": {"datavalue": {"value": value}}}]

    return {"id": "Q15", "labels": {"en": {"value": "Moon"}, "zh-hant": {"value": "月亮"}},
            "descriptions": {"zh-hant": {"value": "2010年動畫電影"}},
            "claims": {"P31": claim({"id": "Q11424"}), "P4947": claim("37"),
                       "P577": claim({"time": "+2010-01-01T00:00:00Z", "precision": 11})}}


class Website(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        req = urlparse(self.path)
        query = parse_qs(req.query)
        calls = self.server.calls
        calls[req.path] += 1
        if req.path == "/tmdb/search/movie":
            title = query["query"][0]
            if title in ("Denied", "Busy", "Later") or calls[req.path] == 1 or title == "Down":
                self.send_response({"Denied": 403, "Busy": 429}.get(title, 503))
                if title == "Later":
                    self.send_header("Retry-After", "60")
                self.end_headers()
                return
            data = {"results": []}
        elif req.path == "/wikidata/w/api.php":
            if query["action"] == ["query"]:
                data = {"query": {"search": [{"title": "Q15"}]}}
            else:
                data = {"entities": {"Q15": entity()}}
        elif req.path == "/wikidata/wiki/Special:EntityData/Q15.json":
            data = {"entities": {"Q15": entity()}}
        elif req.path == "/tmdb/movie/37":
            data = {"id": 37, "title": "月亮", "original_title": "Moon", "overview": SUMMARY,
                    "release_date": "2010-01-01", "external_ids": {"wikidata_id": "Q15"}}
        else:
            self.send_error(404)
            return
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def check(harness=None):
    with ThreadingHTTPServer(("127.0.0.1", 0), Website) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        env = {k: v for k, v in os.environ.items() if not k.startswith("MYMEDIA_")}
        env.update(MYMEDIA_FIXTURE_PORT=str(server.server_port), MYMEDIA_TMDB_API_KEY="fixture",
                   NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
        for title, retries, attempts in [
            ("Moon", None, 2), ("Denied", 2, 1), ("Busy", 2, 1), ("Later", 2, 1),
            ("Down", 0, 1), ("Down", 2, 3),
            ("MissingKey", 0, 0),
        ]:
            if title == "MissingKey":
                if not harness:
                    continue
                env.pop("MYMEDIA_TMDB_API_KEY")
            server.calls = Counter()
            env["MYMEDIA_LOOKUP_TEST"] = title
            cmd = ([harness, "--exact", "refresh::tests::standalone_fixture"] if harness else
                   ["cargo", "run", "--locked", "-q", "-p", "metadata-providers",
                    "--example", "lookup", "--", "movie", title, "2010", "zh-TW"])
            if retries is not None:
                if harness:
                    env["MYMEDIA_LOOKUP_RETRIES"] = str(retries)
                else:
                    cmd.extend(["", "", str(retries)])
            result = subprocess.run(cmd, cwd=ROOT, env=env, text=True, capture_output=True, timeout=480)
            if harness:
                assert result.returncode == 0, (result.stdout, result.stderr)
            assert server.calls["/tmdb/search/movie"] == attempts, (server.calls, result.stderr)
            if title in ("Moon", "MissingKey"):
                assert result.returncode == 0, (result.stderr, server.calls)
                if not harness:
                    answer = json.loads(result.stdout)
                    assert answer and answer["fields"]["summary"] == SUMMARY, (answer, server.calls)
                assert server.calls["/wikidata/w/api.php"]
                assert bool(server.calls["/tmdb/movie/37"]) == (title == "Moon")
            elif title != "Down":
                assert (harness or result.returncode) and len(server.calls) == 1, (server.calls, result.stdout)
        server.shutdown()


if __name__ == "__main__":
    check(sys.argv[2] if sys.argv[1:2] == ["--harness"] else None)
    print("SCENARIO portable.lookup")
    print("Independent metadata lookup, retry budget and multi-source enrichment passed")
