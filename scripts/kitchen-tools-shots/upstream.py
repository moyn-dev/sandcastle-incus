"""A fake of the upstreams `kitchen upstream:refresh` asks (kitchen/src/actions/box_changes/upstream.rs),
on loopback, for the Tools page screenshots (#576).

  python3 -I upstream.py <dir> <port>

Serves, from catalog.py:
  /github/repos/<o>/<r>/releases/latest            the newest stable release
  /github/repos/<o>/<r>/releases?per_page=&page=   one page of releases, a prerelease first where one is listed
  /github/repos/<o>/<r>/commits/<branch>           {"sha": <head>}
  /github/repos/<o>/<r>/compare/<a>...<b>          the commits between
  /npm/-/package/<pkg>/dist-tags                   {"latest": ...}
  /node/index.json                                 Node releases with dates
  /1password                                       {"version": ...}
A repository named in <dir>/upstream-fail (one owner/repo a line) answers 504 to every request,
as GitHub did for openai/codex at 14:30 UTC. Every request is a line of <dir>/upstream.log.
"""

import hashlib
import json
import os
import sys
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import catalog  # noqa: E402

DIR = sys.argv[1]
PORT = int(sys.argv[2])
STARTED = time.time()


def iso(epoch):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(epoch))


def failing():
    try:
        with open(os.path.join(DIR, "upstream-fail")) as f:
            return {line.strip() for line in f if line.strip()}
    except FileNotFoundError:
        return set()


def release(repo, prefix, version, days, prerelease=False, tag=None):
    tag = tag or f"{prefix}{version}"
    assets = [{"name": a.format(v=version)} for a in catalog.ASSETS.get(repo, [f"{repo.split('/')[1]}-{version}-linux-amd64.tar.gz"])]
    notes = "" if prerelease else (
        f"## What's changed\n\n- Faster start on large repositories\n- Fixes a crash when the config file is empty\n\n"
        f"**Full changelog**: https://github.com/{repo}/compare/{prefix}{version}")
    return {
        "tag_name": tag, "name": f"{repo.split('/')[1]} {version}" if not prerelease else tag,
        "html_url": f"https://github.com/{repo}/releases/tag/{tag}",
        "published_at": iso(STARTED - days * catalog.DAY), "body": notes,
        "draft": False, "prerelease": prerelease, "assets": assets,
    }


def releases(repo):
    prefix, listed = catalog.RELEASES.get(repo, catalog.GENERIC)
    out = [release(repo, prefix, v, d) for v, d in listed]
    if repo in catalog.PRERELEASES:
        out.insert(0, release(repo, prefix, "0.0.0", 0.1, prerelease=True, tag=catalog.PRERELEASES[repo]))
    return out


def compare(repo, base, head):
    commits = []
    for k, (title, days) in enumerate(catalog.SET_COMMITS):
        last = k == len(catalog.SET_COMMITS) - 1
        sha = head if last else hashlib.sha1(f"{repo} {base} {k}".encode()).hexdigest()
        commits.append({"sha": sha, "html_url": f"https://github.com/{repo}/commit/{sha}",
                        "commit": {"message": f"{title}\n\nbody", "author": {"name": "ada", "date": iso(STARTED - days * catalog.DAY)}}})
    return {"total_commits": len(commits), "html_url": f"https://github.com/{repo}/compare/{base}...{head}", "commits": commits}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, body=None):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
        return status

    def route(self):
        url = urllib.parse.urlsplit(self.path)
        parts = [urllib.parse.unquote(p) for p in url.path.split("/") if p]
        query = urllib.parse.parse_qs(url.query)
        if parts[:2] == ["github", "repos"] and len(parts) >= 5:
            repo = f"{parts[2]}/{parts[3]}"
            if repo in failing():
                return self.answer(504, {"message": "We couldn't respond to your request in time."})
            rest = parts[4:]
            if rest == ["releases", "latest"]:
                stable = [r for r in releases(repo) if not r["prerelease"]]
                return self.answer(200, stable[0]) if stable else self.answer(404, {"message": "Not Found"})
            if rest == ["releases"]:
                per = int(query.get("per_page", ["30"])[0])
                page = int(query.get("page", ["1"])[0])
                return self.answer(200, releases(repo)[(page - 1) * per:page * per])
            if rest[:1] == ["commits"] and len(rest) == 2:
                return self.answer(200, {"sha": catalog.SET_HEAD})
            if rest[:1] == ["compare"] and len(rest) == 2 and "..." in rest[1]:
                base, head = rest[1].split("...", 1)
                return self.answer(200, compare(repo, base, head))
        if parts[:3] == ["npm", "-", "package"] and parts[-1:] == ["dist-tags"]:
            package = "/".join(parts[3:-1])
            if package in catalog.NPM:
                return self.answer(200, {"latest": catalog.NPM[package]})
        if parts == ["node", "index.json"]:
            return self.answer(200, [{"version": f"v{v}", "date": d, "lts": v.startswith(("24.", "22."))} for v, d in catalog.NODE])
        if parts[:1] == ["1password"]:
            return self.answer(200, {"version": catalog.ONE_PASSWORD, "available": "1"})
        return self.answer(404, {"message": "Not Found"})

    def do_GET(self):
        status = self.route()
        with open(os.path.join(DIR, "upstream.log"), "a") as log:
            log.write(f"{int(time.time() * 1000)}\t{status}\t{self.path}\n")


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
