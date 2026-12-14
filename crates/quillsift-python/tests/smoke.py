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
            body = {"message": {"role": "assistant", "content": '{"title":"Extracted"}'}}
            self._send(json.dumps(body).encode(), "application/json")
        else:
            self.send_error(404)

    def log_message(self, *args):
        pass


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

        print("python smoke tests passed (version %s)" % quillsift.__version__)
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
