"""End-to-end smoke tests against a local HTTP server.

Run after installing the wheel into a virtualenv:
    python tests/smoke.py
"""

import hashlib
import json
import os
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import quillsift

HTML = (
    b"<html><head><title>Demo</title>"
    b"<meta name='description' content='demo page'></head>"
    b"<body><h1>Hello</h1><p>Body text.</p>"
    b"<a href='/next'>next</a></body></html>"
)
SCHEMA = {
    "type": "object",
    "required": ["title"],
    "properties": {"title": {"type": "string"}},
}


class Handler(BaseHTTPRequestHandler):
    calls = 0
    gets = 0
    last_request = None
    fail_first = False

    def _send(self, body, content_type):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        type(self).gets += 1
        self._send(HTML, "text/html; charset=utf-8")

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        type(self).last_request = json.loads(self.rfile.read(length) or b"{}")
        type(self).calls += 1
        if self.path.endswith("/chat/completions"):
            assert self.headers.get("Authorization") == "Bearer test-token"
            content = (
                "{}"
                if type(self).fail_first and type(self).calls == 1
                else '{"title":"Extracted"}'
            )
            body = {"choices": [{"message": {"role": "assistant", "content": content}}]}
            self._send(json.dumps(body).encode(), "application/json")
        elif self.path.endswith("/api/chat"):
            user = type(self).last_request["messages"][-1]["content"]
            # The answer depends on the page, so extraction diffs see changes.
            reply = '{"title":"Extracted","edition":2}' if "version two" in user else '{"title":"Extracted"}'
            body = {"message": {"role": "assistant", "content": reply}}
            self._send(json.dumps(body).encode(), "application/json")
        else:
            self.send_error(404)

    def log_message(self, *args):
        pass


def check_extraction_cache(base):
    """extract_html with cache= answers unchanged requests from the store."""
    import tempfile

    opts = dict(provider="ollama", base_url=base, model="test-model", allow_private=True)
    with tempfile.TemporaryDirectory() as tmp:
        cache = os.path.join(tmp, "ex")
        page = (
            "<html><body><div class='sidebar'><p>Related: gadgets and gizmos.</p></div>"
            "<main><article><h1>Widget</h1><p>Price 10 for the widget, in stock and "
            "shipping today from our warehouse.</p>"
            + "<p>The widget is built from recycled aluminium, weighs 300 grams and "
            "comes with a two-year warranty covering parts and labour.</p>" * 6
            + "</article></main></body></html>"
        )
        main_text = quillsift.parse_html(page, base_url="https://e.com/w", format="text")
        full_text = quillsift.parse_html(page, base_url="https://e.com/w", format="text", content="full")
        assert main_text != full_text, "the scopes must differ for this check"
        Handler.calls = 0
        first = quillsift.extract_html(
            page, SCHEMA, page_url="https://e.com/w", cache=cache, provenance=True, **opts
        )
        second = quillsift.extract_html(
            page, SCHEMA, page_url="https://e.com/w", cache=cache, provenance=True, **opts
        )
        assert Handler.calls == 1, "unchanged request must not reach the model"
        assert first["data"] == second["data"] == {"title": "Extracted"}
        llm1, llm2 = first["provenance"]["llm"], second["provenance"]["llm"]
        assert "reused" not in llm1 and llm2["reused"] is True
        assert llm1["extraction_id"] == llm2["extraction_id"]
        assert llm1["extraction_id"].startswith("ex_")
        assert llm1["extracted_at_ms"] == llm2["extracted_at_ms"]

        # Without provenance the result is the bare data, still from the store.
        assert quillsift.extract_html(page, SCHEMA, page_url="https://e.com/w", cache=cache, **opts) == {
            "title": "Extracted"
        }
        assert Handler.calls == 1

        # Changed text, a different content scope and refresh each reach the model
        # (a scope that yields the same text would rightly be reused).
        changed = page.replace("10", "12")
        quillsift.extract_html(changed, SCHEMA, page_url="https://e.com/w", cache=cache, **opts)
        assert Handler.calls == 2
        quillsift.extract_html(
            page, SCHEMA, page_url="https://e.com/w", cache=cache, content="full", **opts
        )
        assert Handler.calls == 3
        refreshed = quillsift.extract_html(
            page, SCHEMA, page_url="https://e.com/w", cache=cache, refresh=True,
            provenance=True, **opts
        )
        assert Handler.calls == 4
        assert refreshed["provenance"]["llm"]["extraction_id"] != llm1["extraction_id"]

        # Without cache= nothing is stored and provenance has no store fields.
        plain = quillsift.extract_html(page, SCHEMA, page_url="https://e.com/w", provenance=True, **opts)
        assert "extraction_id" not in plain["provenance"]["llm"]


def write_snapshot_store(root, runs, purged=()):
    """A MudFish snapshot store written from SNAPSHOT_FORMAT.md, not MudFish.

    Paths in `purged` are purged pages: marked in `pages`, their own body
    not stored (a body shared with another page stays)."""
    import sqlite3

    os.makedirs(os.path.join(root, "blobs"), exist_ok=True)
    db = sqlite3.connect(os.path.join(root, "snapshots.sqlite"))
    db.executescript(
        """
        CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        INSERT INTO meta VALUES ('format_version', '1');
        CREATE TABLE runs (run_id TEXT PRIMARY KEY, seed_url TEXT, started_at_ms INTEGER,
            finished_at_ms INTEGER, status TEXT, truncated_by TEXT, crawler TEXT,
            config_json TEXT);
        CREATE TABLE pages (url TEXT PRIMARY KEY, first_seen_run TEXT NOT NULL,
            first_seen_ms INTEGER NOT NULL, purged_at_ms INTEGER);
        CREATE TABLE snapshots (run_id TEXT, url TEXT, observed_at_ms INTEGER, outcome TEXT,
            depth INTEGER, discovered_from TEXT, final_url TEXT, status_code INTEGER,
            content_type TEXT, fetched_via TEXT, body_sha256 TEXT, rendered_sha256 TEXT,
            text_sha256 TEXT, metadata_sha256 TEXT, etag TEXT, last_modified TEXT,
            revalidated_from_run TEXT, error TEXT, PRIMARY KEY (run_id, url));
        """
    )
    for index, (run_id, pages) in enumerate(runs):
        db.execute(
            "INSERT INTO runs VALUES (?, 'https://site.test/', ?, ?, 'complete', NULL, 'mudfish/x', '{}')",
            (run_id, 1000 * (index + 1), 1000 * (index + 1) + 1),
        )
        for path, outcome, status, ctype, body in pages:
            sha = None
            if body is not None:
                sha = hashlib.sha256(body.encode()).hexdigest()
                if path not in purged:
                    folder = os.path.join(root, "blobs", sha[:2])
                    os.makedirs(folder, exist_ok=True)
                    with open(os.path.join(folder, sha), "w") as f:
                        f.write(body)
            db.execute(
                "INSERT INTO snapshots (run_id, url, observed_at_ms, outcome, depth, final_url, "
                "status_code, content_type, body_sha256) VALUES (?, ?, ?, ?, 1, ?, ?, ?, ?)",
                (run_id, "https://site.test" + path, 5000 + index, outcome,
                 "https://site.test" + path, status, ctype, sha),
            )
            db.execute(
                "INSERT OR IGNORE INTO pages VALUES (?, ?, ?, ?)",
                ("https://site.test" + path, run_id, 5000 + index,
                 9000 if path in purged else None),
            )
    db.commit()
    db.close()


def check_extract_changed(base):
    """extract_changed calls the model only for pages whose input changed."""
    import tempfile

    html = "text/html; charset=utf-8"
    page = lambda text: "<html><body><main><p>%s</p></main></body></html>" % text
    run1 = [
        ("/a", "fetched", 200, html, page("Alpha stays the same")),
        ("/b", "fetched", 200, html, page("Beta version one")),
        ("/doc.pdf", "fetched", 200, "application/pdf", "%PDF"),
        ("/old", "fetched", 404, html, page("not here")),
        ("/private", "robots_disallowed", None, None, None),
    ]
    run2 = [
        ("/a", "not_modified", 304, html, page("Alpha stays the same")),
        ("/b", "fetched", 200, html, page("Beta version two")),
        ("/new", "fetched", 200, html, page("A new page")),
        ("/old", "fetched", 410, html, page("not here")),
        ("/down", "fetch_error", None, None, None),
        ("/purged", "fetched", 200, html, page("erased content")),
        # Purged, but its body is identical to /a's, so the file remains.
        ("/purged-copy", "fetched", 200, html, page("Alpha stays the same")),
        ("/later", "some_future_outcome", None, None, None),
    ]
    opts = dict(provider="ollama", base_url=base, model="test-model", allow_private=True)
    with tempfile.TemporaryDirectory() as tmp:
        snaps, cache = os.path.join(tmp, "snaps"), os.path.join(tmp, "ex")
        write_snapshot_store(
            snaps,
            [("run-one-1111", run1), ("run-two-2222", run2)],
            purged={"/purged", "/purged-copy"},
        )
        Handler.calls = 0
        Handler.gets = 0

        first = quillsift.extract_changed(snaps, SCHEMA, cache=cache, run="run-one", **opts)
        assert first["run"]["run_id"] == "run-one-1111"
        assert first["summary"] == {"extracted": 2, "reused": 0, "failed": 0, "skipped": 3}
        assert Handler.calls == 2

        second = quillsift.extract_changed(snaps, SCHEMA, cache=cache, **opts)
        assert second["run"]["run_id"] == "run-two-2222", "latest by default"
        by_url = {p["url"].replace("https://site.test", ""): p for p in second["pages"]}
        status = {path: (p["status"], p.get("reason")) for path, p in by_url.items()}
        assert status == {
            "/a": ("reused", None),
            "/b": ("extracted", None),
            "/new": ("extracted", None),
            "/old": ("skipped", "gone"),
            "/down": ("skipped", "unavailable"),
            "/purged": ("skipped", "purged"),
            "/purged-copy": ("skipped", "purged"),
            "/later": ("skipped", "not_observed"),
        }, status
        assert Handler.calls == 4, "only /b and /new reached the model"
        assert Handler.gets == 0, "pages come from the snapshot store, never fetched"
        prov = by_url["/a"]["provenance"]
        assert prov["source_url"] == "https://site.test/a"
        assert prov["http_status"] == 304 and prov["fetched_at_ms"] == 5001
        assert prov["content_sha256"] == hashlib.sha256(page("Alpha stays the same").encode()).hexdigest()
        assert prov["llm"]["reused"] is True
        assert prov["llm"]["extraction_id"] == next(
            p for p in first["pages"] if p["url"].endswith("/a")
        )["provenance"]["llm"]["extraction_id"]
        assert by_url["/b"]["data"] == {"title": "Extracted", "edition": 2}

        assert sorted(r["page_url"] for r in first["purged"]) == [
            "https://site.test/purged", "https://site.test/purged-copy",
        ], "purges in the snapshot store are carried over"
        assert second["purged"] == [], "already carried over"

        again = quillsift.extract_changed(snaps, SCHEMA, cache=cache, run="latest", **opts)
        assert again["summary"]["reused"] == 3 and Handler.calls == 4

        # Extraction diffs: previous against latest by default.
        d = quillsift.diff_extractions(snaps, cache=cache)
        assert (d["before"]["run_id"], d["after"]["run_id"]) == ("run-one-1111", "run-two-2222")
        assert d["summary"] == {
            "added": 1, "removed": 0, "changed": 1, "unchanged": 1, "changed_by": {"page": 1},
        }, d["summary"]
        pages = {p["url"].replace("https://site.test", ""): p for p in d["pages"]}
        assert sorted(pages) == ["/b", "/new"], "unchanged pages are left out"
        b = pages["/b"]
        assert (b["change"], b["causes"]) == ("changed", ["page"])
        assert b["fields"] == [{"path": "/edition", "change": "added", "after": 2}]
        assert b["before"] == {"title": "Extracted"} and b["after"]["edition"] == 2
        assert (pages["/new"]["change"], pages["/new"]["reason"]) == ("added", "not_in_run")

        back = quillsift.diff_extractions(
            snaps, cache=cache, before="run-two", after="run-one", include_unchanged=True
        )
        pages = {p["url"].replace("https://site.test", ""): p for p in back["pages"]}
        assert (pages["/new"]["change"], pages["/new"]["reason"]) == ("removed", "not_in_run")
        assert pages["/b"]["fields"] == [{"path": "/edition", "change": "removed", "before": 2}]
        assert pages["/a"]["change"] == "unchanged" and "causes" not in pages["/a"], "same result"
        assert quillsift.diff_extractions(snaps, cache=cache, schema=SCHEMA)["summary"] == d["summary"]

        history = quillsift.extraction_history(cache, "https://site.test/b")
        assert [h["reused"] for h in history] == [False, False, True]
        assert "causes" not in history[0]
        assert history[1]["causes"] == ["page"]
        assert history[1]["fields"] == [{"path": "/edition", "change": "added", "after": 2}]
        assert (history[2]["causes"], history[2]["fields"]) == ([], [])
        assert history[1]["setup"]["model"] == "test-model"
        assert history[1]["source_ref"] == "mudfish:run-two-2222"
        assert quillsift.extraction_history(cache, "https://site.test/b", schema={"type": "object"}) == []

        for bad in [
            lambda: quillsift.diff_extractions(snaps, cache=cache, schema={"type": "object"}),
            lambda: quillsift.diff_extractions(snaps, cache=cache, after="zzz"),
        ]:
            try:
                bad()
            except ValueError:
                pass
            else:
                raise AssertionError("expected ValueError")

        # MudFish purges /b (an erasure request). The next run deletes what
        # the extraction store holds about it and does not extract it.
        sqlite3_db = __import__("sqlite3").connect(os.path.join(snaps, "snapshots.sqlite"))
        sqlite3_db.execute(
            "UPDATE pages SET purged_at_ms = 9999 WHERE url = 'https://site.test/b'"
        )
        sqlite3_db.commit()
        sqlite3_db.close()
        ex_db = os.path.join(cache, "extractions.sqlite")

        def observations(url):
            db = __import__("sqlite3").connect(ex_db)
            try:
                return db.execute(
                    "SELECT COUNT(*) FROM observations WHERE page_url = ?", (url,)
                ).fetchone()[0]
            finally:
                db.close()

        assert observations("https://site.test/b") == 3
        erased = quillsift.extract_changed(snaps, SCHEMA, cache=cache, **opts)
        assert [
            (r["page_url"], r["observations_deleted"]) for r in erased["purged"]
        ] == [("https://site.test/b", 3)], erased["purged"]
        assert erased["purged"][0]["extractions_deleted"] == 2, "both of /b's results"
        assert observations("https://site.test/b") == 0
        b = next(p for p in erased["pages"] if p["url"].endswith("/b"))
        assert (b["status"], b.get("reason")) == ("skipped", "purged")
        assert Handler.calls == 4

        # Direct erasure; later extractions of that URL keep nothing.
        report = quillsift.purge_extractions(cache, "https://site.test/a")
        assert report["page_url"] == "https://site.test/a"
        assert report["observations_deleted"] == 4 and report["extractions_deleted"] == 1
        after = quillsift.extract_changed(snaps, SCHEMA, cache=cache, **opts)
        a = next(p for p in after["pages"] if p["url"].endswith("/a"))
        assert a["status"] == "extracted" and Handler.calls == 5
        assert "extraction_id" not in a["provenance"]["llm"]
        assert observations("https://site.test/a") == 0

        for bad in [
            lambda: quillsift.extract_changed(tmp, SCHEMA, cache=cache, **opts),
            lambda: quillsift.extract_changed(snaps, SCHEMA, cache=cache, run="run-", **opts),
            lambda: quillsift.extract_changed(snaps, SCHEMA, cache=cache, run="zzz", **opts),
        ]:
            try:
                bad()
            except ValueError:
                pass
            else:
                raise AssertionError("expected ValueError")


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    base = "http://127.0.0.1:%d" % server.server_address[1]

    try:
        markdown = quillsift.fetch(base, allow_private=True)
        assert isinstance(markdown, str) and "Hello" in markdown, markdown

        local_markdown = quillsift.parse_html(HTML.decode("utf-8"), base_url="https://example.com/")
        assert "# Hello" in local_markdown, local_markdown
        local_json = quillsift.parse_html(
            HTML.decode("utf-8"), base_url="https://example.com/", format="json"
        )
        assert local_json["metadata"]["title"] == "Demo", local_json
        assert local_json["links"] and local_json["links"][0] == "https://example.com/next", local_json["links"]

        from quillsift.mcp_server import parse_html_tool

        mcp_markdown = parse_html_tool(HTML.decode("utf-8"), base_url="https://example.com/")
        assert "# Hello" in mcp_markdown, mcp_markdown

        text = quillsift.fetch(base, format="text", allow_private=True)
        assert "Body text." in text, text

        data = quillsift.fetch(base, format="json", allow_private=True)
        assert set(data) >= {"url", "text", "markdown", "links", "images", "metadata"}
        assert data["metadata"]["title"] == "Demo"
        assert data["links"] and data["links"][0].startswith(base), data["links"]
        prov = data["provenance"]
        assert prov["source_url"] == base + "/", prov
        assert prov["http_status"] == 200, prov
        assert prov["content_sha256"] == hashlib.sha256(HTML).hexdigest(), prov
        assert prov["extractor"] == "quillsift/" + quillsift.__version__, prov
        assert prov["fetched_at_ms"] > 0 and "llm" not in prov, prov
        assert "provenance" not in quillsift.parse_html("<p>x</p>", format="json")

        try:
            quillsift.fetch(base)
        except PermissionError:
            pass
        else:
            raise AssertionError("loopback fetch should have been blocked")

        report = quillsift.crawl(
            base, max_depth=1, max_pages=3, allow_private=True
        )
        assert set(report) == {"seeds", "pages", "failures", "truncated"}, report
        assert len(report["pages"]) == 2, report
        assert report["pages"][0]["url"] == base + "/", report["pages"][0]
        assert report["pages"][1]["url"] == base + "/next", report["pages"][1]
        assert report["pages"][0]["content"]["metadata"]["title"] == "Demo"
        assert not report["truncated"], report
        assert not report["failures"], report["failures"]

        try:
            quillsift.crawl(base, max_pages=0, allow_private=True)
        except ValueError:
            pass
        else:
            raise AssertionError("zero max_pages should raise ValueError")

        os.environ["TEST_API_KEY"] = "test-token"
        Handler.calls = 0
        Handler.fail_first = True
        result = quillsift.extract(
            base,
            SCHEMA,
            base_url=base + "/v1",
            model="test-model",
            api_key_env="TEST_API_KEY",
            allow_private=True,
            max_attempts=2,
        )
        assert result == {"title": "Extracted"}, result
        assert Handler.calls == 2, Handler.calls

        result = quillsift.extract(
            base, json.dumps(SCHEMA), provider="ollama",
            base_url=base, model="test-model", allow_private=True,
        )
        assert result == {"title": "Extracted"}, result

        result = quillsift.extract(
            base, SCHEMA, provider="ollama",
            base_url=base, model="test-model", allow_private=True,
            provenance=True,
        )
        assert result["data"] == {"title": "Extracted"}, result
        llm = result["provenance"]["llm"]
        assert llm["provider"] == "ollama" and llm["model"] == "test-model", llm
        assert llm["schema_sha256"] == hashlib.sha256(
            json.dumps(SCHEMA, separators=(",", ":"), sort_keys=True).encode()
        ).hexdigest(), llm

        # extract_html: HTML the caller already has (e.g. a MudFish page), no fetch.
        supplied = "<html><body><h1>Crawled</h1><p>Text the crawler saw.</p></body></html>"
        Handler.gets = 0
        result = quillsift.extract_html(
            supplied, SCHEMA, page_url="https://example.com/crawled",
            provider="ollama", base_url=base, model="test-model", allow_private=True,
            provenance=True, fetched_at_ms=1_700_000_000_000, http_status=200,
        )
        assert Handler.gets == 0, "extract_html must not fetch the page"
        assert result["data"] == {"title": "Extracted"}, result
        sent = json.dumps(Handler.last_request)
        assert "Text the crawler saw." in sent, sent
        prov = result["provenance"]
        assert prov["source_url"] == "https://example.com/crawled", prov
        assert prov["content_sha256"] == hashlib.sha256(supplied.encode()).hexdigest(), prov
        assert prov["fetched_at_ms"] == 1_700_000_000_000 and prov["http_status"] == 200, prov
        assert prov["llm"]["model"] == "test-model", prov

        result = quillsift.extract_html(
            supplied, SCHEMA, page_url="https://example.com/crawled",
            provider="ollama", base_url=base, model="test-model", allow_private=True,
            provenance=True,
        )
        assert "fetched_at_ms" not in result["provenance"], result
        assert "http_status" not in result["provenance"], result

        # Unparsable caller-supplied URLs are invalid input: ValueError everywhere.
        for name, call in [
            ("fetch", lambda: quillsift.fetch("not a url")),
            ("parse_html", lambda: quillsift.parse_html("<p>x</p>", base_url="not a url")),
            ("extract", lambda: quillsift.extract("not a url", SCHEMA, model="m")),
            ("extract base_url", lambda: quillsift.extract(
                base, SCHEMA, provider="ollama", base_url="::not a url", model="m",
                allow_private=True)),
            ("extract_html", lambda: quillsift.extract_html(
                supplied, SCHEMA, page_url="not a url", model="m")),
            ("crawl", lambda: quillsift.crawl("not a url")),
        ]:
            try:
                call()
            except ValueError as err:
                assert "invalid URL" in str(err), (name, err)
            else:
                raise AssertionError(f"{name}: invalid URL should raise ValueError")

        from quillsift.mcp_server import extract_html_tool

        assert extract_html_tool(
            supplied, SCHEMA, "https://example.com/crawled",
            provider="ollama", base_url=base, model="test-model", allow_private=True,
        ) == {"title": "Extracted"}

        try:
            quillsift.extract(base, SCHEMA, provider="unknown", model="m")
        except ValueError:
            pass
        else:
            raise AssertionError("unknown provider should raise ValueError")

        try:
            quillsift.extract(base, {"type": "not-a-type"}, model="m")
        except ValueError:
            pass
        else:
            raise AssertionError("invalid schema should raise ValueError")

        check_extraction_cache(base)
        check_extract_changed(base)

        print("python smoke tests passed (version %s)" % quillsift.__version__)
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
