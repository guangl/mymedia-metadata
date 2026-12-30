"""Exercise a real debug binary against loopback-only upstreams."""

import argparse
import base64
import concurrent.futures
import gzip
import json
import os
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import ProxyHandler, Request, build_opener


def claim(*values):
    return [{"mainsnak": {"datavalue": {"value": v}}} for v in values]


def entity():
    claims = {
        "P31": claim({"id": "Q5398426"}),
        "P8600": claim("5"),
        "P4983": claim("7"),
        "P5732": claim("42"),
        "P161": claim({"id": "Q100"}),
        "P1476": claim(
            {"text": "轨道", "language": "zh"},
            {"text": "軌道", "language": "ja"},
            {"text": "Orbit", "language": "en"},
        ),
        "P18": claim("Orbit.png"),
        "P577": claim({"time": "+2024-02-11T00:00:00Z", "precision": 11}),
        "P364": claim({"id": "Q1860"}, {"id": "Q990"}),
        "P2047": claim({"amount": "+1200", "unit": "Q11574"}),
    }
    return {
        "id": "Q8",
        "claims": claims,
        "labels": {"zh": {"value": "轨道"}},
        "aliases": {"en": [{"value": "Path"}]},
    }


def subject(uid):
    return {
        "id": uid,
        "type": 6 if uid == 43 else 2,
        "platform": "电影" if uid == 43 else "TV",
        "name": "Orbit",
        "name_cn": "轨道",
        "date": "2024-01-01",
        "eps": 2,
        "rating": {"score": 8, "total": 20},
        "tags": [{"name": "科幻"}],
        "images": {"large": "https://lain.bgm.tv/pic/cover.jpg"},
        "infobox": [
            {
                "key": "语言",
                "value": "日语、英语、中文、普通话、粤语、韩语、法语、德语、俄语、西班牙语、意大利语、泰语、未知",
            },
            {"key": "单集片长", "value": "20分钟"},
            {"key": "官方网站", "value": "https://example.org"},
            {"key": "别名", "value": [{"v": "Path"}]},
        ],
    }


PIXEL = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
)


class Source(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, data=b"", **headers):
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        self.end_headers()
        try:
            self.wfile.write(
                data if isinstance(data, bytes) else json.dumps(data).encode()
            )
        except (ConnectionResetError, BrokenPipeError):
            pass

    def do_GET(self):
        url = urlsplit(self.path)
        path = url.path
        params = {k: v[0] for k, v in parse_qs(url.query).items()}
        key = path.rsplit("/", 1)[-1]
        if path in ("/api.introdb.app/segments", "/api.theintrodb.org/v4/media"):
            assert "Authorization" not in self.headers
            assert params["season"] == "1"
            episode = int(params["episode"])
            if episode == 15:
                return self.answer(503)
            if episode in (12, 13, 14):
                # Wrong identity, wrong season and wrong episode must each be rejected.
                return self.answer(200, {
                    "imdb_id": "tt0000000" if episode == 12 else "tt1234567",
                    "type": "movie" if episode == 12 else "tv",
                    "season": 2 if episode == 13 else 1,
                    "episode": 1 if episode == 14 else episode,
                })
            assert episode == 11
            if path.endswith("/segments"):
                assert params["imdb_id"] == "tt1234567"
                return self.answer(200, {
                    "imdb_id": "tt1234567", "season": 1, "episode": 11, "is_movie": False,
                    "intro": {"start_ms": 15000, "end_ms": 105000},
                })
            assert params["duration_ms"] == "1420032"
            assert (params.get("tmdb_id") == "44" or params.get("imdb_id") == "tt1234567"
                    or params.get("tvdb_id") == "77")
            return self.answer(200, {
                "type": "tv", "season": 1, "episode": 11, "tvdb_id": 77,
                "intro": [{"start_ms": 16000, "end_ms": 106000}],
            })
        if path.startswith("/images/"):
            assert "Authorization" not in self.headers
            if key == "redirect.jpg":
                return self.answer(302, Location="/t/p/w500/cover.png")
            if key == "external.jpg":
                return self.answer(302, Location="https://other.test/cover.png")
            if key in ("429.jpg", "503.jpg"):
                return self.answer(int(key[:3]))
            if key == "broken.jpg":
                return self.answer(200, b"<html>not an image")
            if key == "loop.jpg":
                return self.answer(302, Location="/loop.jpg")
            if key == "large.jpg":
                return self.answer(200, PIXEL + bytes(12 * 1024 * 1024))
            if path in ("/images/t/p/w500/cover.png", "/images/w500/cover.png"):
                return self.answer(200, PIXEL, Content_Type="image/png")
            return self.answer(404)
        if path == "/tmdb/person/23":
            assert params["append_to_response"] == "combined_credits"
            return self.answer(200, {"id": 23, "name": "Lin", "combined_credits": {"cast": [], "crew": []}})
        if path == "/tmdb/tv/12":
            return self.answer(200, {"id": 12, "name": "Orbit", "seasons": [
                {"season_number": 2, "name": "Second", "poster_path": "/season.jpg"}
            ]})
        if path == "/tmdb/tv/12/season/2/episode/7":
            return self.answer(200, {"season_number": 2, "episode_number": 7, "name": "Journey"})
        if path == "/tmdb/tv/12/season/2/episode/8":
            return self.answer(200, {"season_number": 2, "episode_number": 7, "name": "Wrong"})
        if path == "/tvmaze/shows/99":
            return self.answer(301, Location="https://api.tvmaze.com/shows/5")
        if path == "/tvmaze/lookup/shows":
            return self.answer(
                301,
                Location="https://api.tvmaze.com/shows/5"
                if params["imdb"] == "tt1234567"
                else "https://other.invalid/shows/5",
            )
        if path == "/tvmaze/search/people":
            q = params["q"]
            if q == "block":
                occupied.wait(timeout=10)
                release.wait(timeout=10)
            if q == "disconnect":
                return
            if q == "truncated":
                return self.answer(200, b"{}", Content_Length="50")
            if q == "huge":
                return self.answer(200, b"x" * 8388609)
            if q in ("401", "403", "503"):
                return self.answer(int(q), b"secret")
            if q == "bad-json":
                return self.answer(200, b"secret")
            if q == "busy":
                return self.answer(429, b"secret", Retry_After="5")
            if q == "missing":
                return self.answer(404, b"secret")
            if q == "redirect":
                return self.answer(302, Location="/x")
        if path.startswith("/TMDB/3/search/"):
            term = params["query"]
            if term == "Malformed":
                return self.answer(200, {"results": {}})
            if term == "truncated":
                return self.answer(200, b"{}", Content_Length="50")
            if term.isdecimal():
                return self.answer(int(term), b"secret")
            if term == "loop":
                return self.answer(302, Location="/3/search/movie?query=loop")
            if term in ("insecure", "external"):
                return self.answer(
                    302,
                    Location="http://api.themoviedb.org/3"
                    if term == "insecure"
                    else "https://example.invalid/",
                )
            if term == "invalid":
                return self.answer(200, b"\xff")
            if term == "huge":
                return self.answer(200, b"x" * 4194305)
            return self.answer(
                200,
                {
                    "results": [
                        {
                            "id": i,
                            "title": "轨道",
                            "name": "轨道",
                            "original_name": "Orbit",
                            "original_title": "Orbit",
                            "first_air_date": "2024-01-01",
                        }
                        for i in ((7,) if term == "轨道" else (7, 8))
                    ]
                },
            )
        if path == "/TMDB/3/authentication":
            return self.answer(200, {"success": True})
        if key == "videos":
            return self.answer(200, {"results": []})
        if path.startswith(("/TMDB/3/tv/", "/TMDB/3/movie/")):
            return self.answer(
                200,
                {
                    "id": int(key),
                    "name": "Orbit",
                    "title": "Orbit",
                    "original_language": "en",
                    "genres": [{"name": "Drama"}],
                },
            )
        if path == "/TVmaze/search/shows":
            if params["q"] == "Malformed":
                return self.answer(200, {})
            return self.answer(
                200,
                [
                    {
                        "show": {
                            "id": i,
                            "name": "Orbit",
                            "language": "English",
                            "premiered": "2024-01-01",
                        }
                    }
                    for i in (5, 6)
                ]
                + [{}, {"show": {"id": 4}}],
            )
        if path == "/TVmaze/shows/5":
            return self.answer(
                200,
                {
                    "id": 5,
                    "name": "Orbit",
                    "summary": "<p>Story</p>",
                    "language": "English",
                    "_embedded": {"seasons": [{"number": 1}]},
                },
            )
        if path == "/TVmaze/shows/5/episodes":
            return self.answer(200, [])
        if path == "/Bangumi/v0/me":
            return self.answer(200, {"id": 1})
        if path == "/Bangumi/v0/search/subjects":
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if body["keyword"] == "Malformed":
                return self.answer(200, {"data": {}})
            hits = [subject(i) for i in (42, 41, 43, 0, 2**32)]
            hits.extend(
                [{"type": 2, "platform": "TV"}, {"type": 2, "platform": "TV", "id": 5}]
            )
            return self.answer(200, {"data": hits})
        if path == "/Bangumi/v0/episodes":
            uid = int(params["subject_id"])
            data = [
                {
                    "id": 1,
                    "type": 0,
                    "ep": 1,
                    "duration_seconds": 1200,
                    "name": "Pilot",
                },
                {"id": 2, "type": 1, "sort": 1.5},
                {"id": 3, "type": 2},
            ]
            return self.answer(
                200,
                {"offset": 0, "total": len(data), "data": data}
                if uid != 44
                else {"total": 1, "offset": 0, "data": []},
            )
        if path.startswith("/Bangumi/v0/subjects/"):
            if "/44/" in path:
                return self.answer(404)
            if key == "persons":
                return self.answer(
                    200,
                    [
                        {"name": "Alex", "relation": "导演"},
                        {"name": "Sam", "relation": "主演"},
                    ],
                )
            if key == "characters":
                return self.answer(200, [{"actors": [{"name": "Alice"}]}])
            return self.answer(200, subject(int(key)))
        if path == "/Wikidata/w/api.php":
            if params.get("ids") in ("Q991", "Q17"):
                return self.answer(503)
            if params.get("ids") == "Q101":
                return self.answer(200, {})
            if params.get("ids") == "Q12":
                return self.answer(
                    200,
                    {
                        "entities": {
                            "Q12": {
                                "id": "Q12",
                                "claims": {"P31": claim({"id": "Q5398426"})},
                                "labels": {"ja": {"value": "月"}},
                            }
                        }
                    },
                )
            if params["action"] == "wbgetentities":
                return self.answer(
                    200,
                    {
                        "entities": {
                            i: {
                                "id": i,
                                "labels": {"en": {"value": "Alice"}},
                                "claims": {"P218": claim("xx")},
                            }
                            for i in params["ids"].split("|")
                        }
                    },
                )
            term = params["srsearch"]
            if term.startswith('"Malformed"') or term == "haswbstatement:P5732=46":
                return self.answer(200, {})
            if term == "haswbstatement:P5732=47":
                return self.answer(200, {"query": {"search": [{"title": "Q13"}]}})
            if term.startswith('"Partial"'):
                return self.answer(
                    200,
                    {
                        "query": {
                            "search": [
                                {"title": i}
                                for i in ["Q10", "Q11", "Q12", "Q13", "Q14"]
                            ]
                        }
                    },
                )
            if term.startswith('"Empty"'):
                return self.answer(200, {"query": {"search": []}})
            if term == "haswbstatement:P5732=45":
                return self.answer(200, {"query": {"search": [{"title": "x"}]}})
            if term.startswith('"Merge"'):
                return self.answer(200, {"query": {"search": [{"title": "Q15"}]}})
            hits = (
                [{"title": "Q8"}]
                if params["srsearch"]
                not in ("haswbstatement:P5732=43", "haswbstatement:P5732=44")
                else []
            )
            return self.answer(200, {"query": {"search": hits}})
        if key in (
            "Q10.json",
            "Q11.json",
            "Q13.json",
            "Q14.json",
            "Q15.json",
            "Q16.json",
        ):
            uid = key.split(".")[0]
            data = {
                "id": uid,
                "labels": {"en": {"value": "Orbit"}},
                "claims": {"P31": claim({"id": "Q5398426"})},
            }
            if uid == "Q10":
                data["claims"].update(
                    P364=claim({"id": "Q991"}),
                    P1476=claim({"language": "ja", "text": "月"}),
                )
            elif uid == "Q11":
                data["claims"].update(
                    P364=claim({"id": "Q7850"}),
                    P1476=claim({"language": "zh-hans", "text": "月"}),
                    P57=claim({"id": "Q101"}),
                )
            elif uid == "Q16":
                del data["labels"]
            elif uid == "Q13":
                return self.answer(404)
            elif uid == "Q14":
                data["claims"] = {}
            elif uid == "Q15":
                data["claims"].update(P5732=claim("42"), P4983=claim("7"))
            return self.answer(200, {"entities": {uid: data}})
        if key in ("Q12.json", "Q17.json"):
            return self.answer(503)
        if path.endswith("/Q8.json"):
            return self.answer(200, {"entities": {"Q8": entity()}})
        return self.answer(200, {"path": path, "query": params})

    do_POST = do_GET


def call(action, body, status=200, *, token="internal"):
    method = action.capitalize()
    payload = body
    if action == "subscriptions":
        method = "Subscription"
        payload = {"queryJson": json.dumps(body)}
    elif action.endswith("/document"):
        method = "Document"
        payload = dict(body)
        payload["operationJson"] = json.dumps(payload.pop("operation"))
    req = Request(
        address + "/mymedia.metadata.v1.MetadataService/" + method,
        json.dumps(payload).encode(),
        headers={
            "Content-Type": "application/json",
            "Connect-Protocol-Version": "1",
            "Authorization": "Bearer " + token,
        },
    )
    try:
        response = build_opener(ProxyHandler({})).open(req, timeout=15)
    except HTTPError as error:
        response = error
    with response:
        data = response.read()
        assert response.status == status, (action, body, response.status, data[:200])
        if status == 429 and body.get("query") == "busy":
            assert response.headers["Retry-After"] == "60"
        if status != 200:
            assert b"secret" not in data
            return
        assert response.headers["Cache-Control"] == "no-store"
        result = json.loads(data)
        if method == "Search" and body.get("selectMatch"):
            expected = 0 if body["query"] == "轨道" else None
            assert result.get("selected") == expected, result
        if method == "Segments":
            return result
        if method == "Transfer":
            return json.loads(gzip.decompress(base64.b64decode(result["data"])))
        if method == "Artwork":
            return base64.b64decode(result["image"])
        if method != "Validate":
            return json.loads(result["fieldsJson" if method == "Lookup" else "resultJson"])


def segments():
    query = dict(season=1, episode=11, duration=1420.032)
    result = call("segments", dict(query, imdb="tt1234567", tmdb="44", tvdb="77"))
    assert result == {"sources": 2, "segments": [
        {"kind": "op", "start": 16.0, "end": 105.0, "source": "community"}
    ]}, result
    assert call("segments", dict(query, tvdb="77"))["segments"][0]["source"] == "theintrodb"
    assert call("segments", dict(query, imdb="tt1234567", tvdb="99"))["sources"] == 1
    assert call("segments", dict(query, imdb="tt1234567"))["sources"] == 2
    for episode in (12, 13, 14, 15):
        rejected = call("segments", dict(query, episode=episode, imdb="tt1234567"))
        assert not rejected.get("segments") and not rejected.get("sources"), rejected
    call("segments", dict(query, imdb="private"), 400)
    call("segments", query, 400)
    print("SCENARIO segments.lookup")


def subscriptions():
    def sub(op, code=200, **args):
        return call("subscriptions", dict(op=op, **args), code)

    for op in (
        "tmdb_people",
        "maze_people",
        "maze_shows",
        "wiki_people",
        "wiki_series",
        "bangumi_search",
    ):
        sub(op, 400, query=" ")
        sub(op, 400, query="abc\0")
        sub(op, 400, query="a" * 1025)
        result = sub(op, query="A/B ?")
        assert result["path"].startswith("/")
    for flag in (True, False):
        assert sub("tmdb_credits", id=4, movie=flag)["query"]["append_to_response"] == (
            "movie_credits" if flag else "tv_credits"
        )
        assert sub("tmdb_season", id=4, season=2, detail=flag)["path"] == (
            "/tmdb/tv/4/season/2" if flag else "/tmdb/tv/4"
        )
        assert sub("maze_credits", id=5, guest=flag)["query"]["embed"] == (
            "episode" if flag else "show"
        )
        assert ("embed" in sub("maze_show", id=5, seasons=flag)["query"]) == flag
        assert ("P57" if flag else "P161") in sub(
            "wiki_credits", id="Q5", director=flag
        )["query"]["srsearch"]
        assert (
            "aliases"
            in sub("wiki_entities", ids=["Q1"], aliases=flag)["query"]["props"]
        ) == flag
    assert sub("tmdb_credit", id="a" * 24)["path"].endswith("a" * 24)
    assert sub("maze_episodes", id=5)["path"] == "/tvmaze/seasons/5/episodes"
    assert sub("bangumi_episodes", id=11)["query"] == {
        "subject_id": "11",
        "type": "0",
        "limit": "100",
    }
    assert sub("bangumi_related", id=11)["path"] == "/bangumi/v0/subjects/11/subjects"
    assert sub("bangumi_calendar")["path"] == "/bangumi/calendar"
    assert sub("maze_lookup", imdb="tt1234567") == {"id": 5}
    sub("maze_lookup", 400, imdb="tt1234568")
    for imdb in ("tt1", "tt123456a", "123"):
        sub("maze_lookup", 400, imdb=imdb)
    for ids in ([], ["Q1"] * 13, ["wrong"]):
        sub("wiki_entities", 400, ids=ids, aliases=False)
    for key in ("x", "z" * 24):
        sub("tmdb_credit", 400, id=key)
    sub("wiki_credits", 400, id="Q0", director=False)
    sub("bangumi_search", 400, query="..")
    sub("maze_people", 400, query="A", url="https://other")
    sub("unknown", 400)
    print("SCENARIO subscriptions.operations")
    for q, status in [
        ("disconnect", 503),
        ("truncated", 503),
        ("huge", 429),
        ("busy", 429),
        ("401", 401),
        ("403", 403),
        ("503", 503),
        ("bad-json", 500),
        ("missing", 404),
        ("redirect", 400),
    ]:
        sub("maze_people", status, query=q)
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        requests = [pool.submit(sub, "maze_people", query="block") for _ in range(8)]
        try:
            occupied.wait(timeout=10)
            sub("maze_people", 429, query="overload")
        finally:
            release.set()
        assert all(r.result() for r in requests)
    print("SCENARIO subscriptions.failure")


def catalogues():
    def query(provider, kind="series"):
        return {"kind": kind, "provider": provider, "language": "zh-CN"}

    call("search", {}, 401, token="wrong")
    lookup = dict(provider="tmdb", id="12", language="en", season=2, episode=7)
    fields = call("lookup", lookup)
    assert fields["title"] == "Orbit" and fields["seasonTitle"] == "Second"
    assert fields["episodeTitle"] == "Journey" and fields["poster"].endswith("/season.jpg")
    call("lookup", dict(lookup, episode=8), 400)
    call("lookup", dict(lookup, id="../12"), 400)
    call("lookup", dict(lookup, group="../invalid"), 400)
    profile = dict(provider="tmdb", kind="person", language="zh-CN")
    action = json.dumps({"Profiles": {"Person": "23"}})
    person = call("resolve", dict(profile, actionJson=action))
    assert person["name"] == "Lin" and person["id"] == "23" and person["works"] == []
    call("resolve", dict(profile, actionJson="not json"), 400)
    call("details", dict(query("unknown"), id="23"), 400)
    call("validate", {"provider": "unknown"}, 400)
    call("document", {"provider": "unknown", "operationJson": "{}"}, 400)
    call("document", {"provider": "tmdb", "operationJson": "bad"}, 400)
    call("work/document", dict(provider="tmdb", language="en", movie=True,
                               operation={"work": {"id": "../3", "basic": True}}), 400)
    print("SCENARIO catalogue.lookup")
    call("transfer", {"queryJson": "{}"}, 400)
    call("transfer", {"queryJson": json.dumps({"Jacket": "file:///etc/hosts"})}, 503)
    private = {"queryJson": json.dumps({"Asset": "https://pics.dmm.co.jp/w500/cover.png"})}
    call("transfer", private, 401, token="other")
    assert bytes(call("transfer", private)) == PIXEL
    call("transfer", {"queryJson": json.dumps({"Asset": "https://pics.dmm.co.jp/503.jpg"})}, 503)
    assert call("transfer", {"queryJson": json.dumps({"Asset": "https://other.test/a.jpg"})}) is None
    origin = "https://image.tmdb.org/t/p/w500/"
    assert call("artwork", dict(address=origin + "cover.png", cover=True)) == PIXEL
    assert call("artwork", dict(address=origin + "redirect.jpg")) == PIXEL
    call("artwork", dict(address=origin + "cover.png"), 401, token="other")
    for name in ("429.jpg", "503.jpg"):
        call("artwork", dict(address=origin + name), 503)
    for name in ("broken.jpg", "large.jpg", "external.jpg", "missing.png", "loop.jpg"):
        call("artwork", dict(address=origin + name), 404)
    for bad in [
        "https://other.test/t/p/w500/cover.png",
        "https://user@image.tmdb.org/t/p/w500/cover.png",
        "http://image.tmdb.org/t/p/w500/cover.png",
        "https://pics.dmm.co.jp/t/p/w500/cover.png",
        "https://image.tmdb.org/" + "x" * 3072,
    ]:
        call("artwork", dict(address=bad), 404)
    print("SCENARIO catalogue.artwork")
    for provider in ("tmdb", "bangumi"):
        assert call("validate", {"provider": provider}) is None
    call("validate", {"provider": "tvmaze"}, 400)
    for provider, uid in [
        ("tvmaze", "5"),
        ("wikidata", "Q8"),
        ("tmdb", "7"),
        ("bangumi", "42"),
    ]:
        options = query(provider)
        rows = call("search", dict(options, query="Orbit"))["candidates"]
        assert rows and rows[0]["id"] == uid, (provider, rows)
        if provider == "tvmaze":
            assert [row["id"] for row in rows] == ["5", "6"], rows
        if provider == "bangumi":
            assert [row["id"] for row in rows] == ["42", "41"]
        record = call("details", dict(options, id=uid))["record"]
        assert record["fields"]["title"], record
        if provider == "bangumi":
            assert len(record["fields"]["episodes"]) == 2
        for movie in (True, False):
            body = {"provider": provider, "language": "zh-CN", "movie": movie}
            for basic in (True, False):
                call(
                    "work/document",
                    dict(body, operation={"work": {"id": uid, "basic": basic}}),
                )
                call(
                    "search/document",
                    dict(
                        body,
                        operation={
                            "candidates": {
                                "title": "Orbit",
                                "year": "2024" if basic else "",
                                "anime": basic,
                            }
                        },
                    ),
                )
    assert len(call("search", dict(query(None), query="Orbit"))["candidates"]) == 4
    assert call("search", dict(query(None), query="Q8"))["candidates"][0]["id"] == "Q8"
    for provider, uid in [("tmdb", "7"), ("bangumi", "42")]:
        for value in (uid, "bad"):
            data = call("search", dict(query(None), query=provider + ":" + value))
            assert bool(data["candidates"]) == (uid == value)
    for provider, uid in [("tmdb", "7"), ("bangumi", "43")]:
        assert call("details", dict(query(provider, "movie"), id=uid))["record"][
            "fields"
        ]["title"]
    assert (
        call("details", dict(query("bangumi"), id="44"))["record"]["sources"][0][
            "status"
        ]
        == "partial"
    )
    call("details", dict(query("wikidata", "movie"), id="Q8"), 400)
    call("details", dict(query("tvmaze", "movie"), id="5"), 400)
    for title in ("", "!", "x" * 161):
        call("search", dict(query("tmdb"), query=title), 400)
    for title in ("401", "403", "404", "429", "500", "400", "loop", "huge", "invalid"):
        result = call("search", dict(query("tmdb"), query=title))
        assert result["notes"] and not result["candidates"]
    for provider in ("tmdb", "tvmaze", "bangumi", "wikidata"):
        result = call("search", dict(query(provider), query="Malformed"))
        assert result["notes"] and not result["candidates"], (provider, result)
    assert not call("search", dict(query("wikidata"), query="Q16"))["candidates"]
    assert call("search", dict(query("wikidata"), query="Q17"))["notes"]
    for uid in ("46", "47"):
        record = call("details", dict(query("bangumi"), id=uid))["record"]
        source = record["sources"][1]
        assert record["fields"]["title"] and source["provider"] == "Wikidata"
        assert source["status"] != "ok" and source["note"], source
    print("SCENARIO catalogue.malformed")
    for term in ("insecure", "external", "truncated"):
        assert call("search", dict(query("tmdb"), query=term))["notes"]
    call(
        "work/document",
        {
            "provider": "tvmaze",
            "language": "en",
            "movie": False,
            "operation": {"work": {"id": "99", "basic": True}},
        },
        400,
    )
    for provider, term in (
        ("tmdb", "tmdb:7"),
        ("bangumi", "bangumi:42"),
        ("wikidata", "tmdb:7"),
        ("wikidata", "bangumi:42"),
    ):
        result = call("search", dict(query(provider), query=term))
        assert result["candidates"][0]["provider"] == provider
    assert not call("search", dict(query("wikidata"), query="Empty"))["candidates"]
    assert call("search", dict(query("wikidata"), query="Q13"))["notes"]
    call("details", dict(query("wikidata"), id="Q13"), 400)
    partial = call("search", dict(query("wikidata"), query="Partial"))
    assert [c["id"] for c in partial["candidates"]] == ["Q10", "Q11", "Q12"], partial
    assert partial["notes"]
    for uid in ("Q10", "Q11"):
        assert (
            call("details", dict(query("wikidata"), id=uid))["record"]["sources"][0][
                "status"
            ]
            == "partial"
        )
    assert (
        call("details", dict(query("bangumi"), id="45"))["record"]["sources"][1][
            "provider"
        ]
        == "Wikidata"
    )
    assert call("details", dict(query("bangumi"), id="41"))["record"]["fields"]["title"]
    assert call("search", dict(query(None), query="Merge"))["candidates"][0][
        "original_languages"
    ]
    assert call("search", dict(query(None, "movie"), query="Film"))["candidates"]
    assert call("search", dict(query("tvmaze", "movie"), query="Film"))["notes"]
    mismatch = call("details", dict(query("bangumi"), id="43"))["record"]
    assert not mismatch["fields"] and "类型" in mismatch["sources"][0]["note"]
    print("SCENARIO catalogue.public")
    print("SCENARIO catalogue.errors")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--harness", action="store_true")
    parser.add_argument("executable")
    args = parser.parse_args()
    occupied = threading.Barrier(9)
    release = threading.Event()
    with ThreadingHTTPServer(("127.0.0.1", 0), Source) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        env = dict(
            os.environ,
            MYMEDIA_BIND="127.0.0.1:0",
            MYMEDIA_FIXTURE_PORT=str(server.server_port),
            MYMEDIA_METADATA_TOKEN="internal",
            MYMEDIA_TMDB_API_KEY="fixture",
            MYMEDIA_BANGUMI_TOKEN="fixture",
            NO_PROXY="127.0.0.1",
        )
        for key in ("MYMEDIA_DEEPSEEK_API_KEY", "MYMEDIA_METADATA_AI_URL"):
            env.pop(key, None)
        # Run the same provider library in both configurations. A fresh process
        # keeps fixture routing isolated from concurrent tests and the HTTP server.
        if args.harness:
            cases = [
                "tests::catalogue_routes_keep_credentials_local",
                "providers::tests::request_policy_handles_streams_statuses_and_redirects",
            ]
            result = subprocess.run(
                [args.executable, "--exact", *cases, "--format", "pretty"],
                check=False,
                env=env,
                text=True,
                capture_output=True,
                timeout=45,
            )
            assert result.returncode == 0 and all(
                f"test {case} ... ok" in result.stdout for case in cases
            ), (result.stdout, result.stderr)
            print("SCENARIO catalogue.embedded")
        command = [args.executable]
        if args.harness:
            command = [
                args.executable,
                "--exact",
                "service::tests::service_process",
                "--nocapture",
            ]
            env["MYMEDIA_TEST_SERVE"] = "1"
        with subprocess.Popen(
            command, env=env, stderr=subprocess.PIPE, text=True
        ) as process:
            try:
                address = "http://" + process.stderr.readline().strip().split()[-1]
                assert call("validate", {"checkMatching": True}) is None
                call("resolve", dict(candidatesJson="bad"), 400)
                candidates = dict(title="Orbit", year="2024", sources=[])
                call("resolve", dict(candidatesJson=json.dumps(candidates), kind="private"), 400)
                call("resolve", dict(candidatesJson=json.dumps(dict(candidates,title="dir/name")),kind="tv"), 400)
                assert call("resolve", dict(candidatesJson=json.dumps(candidates),kind="tv")) is None
                for evidence in ("bad", "[]", "{}"):
                    call("lookup", dict(evidenceJson=evidence), 400)
                assert call("lookup", dict(evidenceJson="{}", missing=["tags"],language="en")) is None
                options = dict(kind="series",provider="tmdb",query="Orbit",language="en",selectMatch=True)
                ranked = call("search", dict(options, year=2024))
                assert ranked["candidates"][0]["id"] == "7"
                call("search", dict(options, query="轨道", year=2024))
                call("search", dict(options, query="轨道", manual=True), 400)
                call("search", dict(options, kind="unknown"), 400)
                call("search", dict(options, year=100000), 400)
                print("SCENARIO catalogue.selection")
                segments()
                subscriptions()
                catalogues()
            finally:
                process.terminate()
                process.wait(timeout=10)
                server.shutdown()
        assert process.returncode == 0
