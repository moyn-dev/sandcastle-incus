#!/usr/bin/env python3
"""A browser's worth of HTTP for the Kitchen e2e, with the standard library only.

It runs on the Kitchen's Machine against the address the Kitchen listens on, sends the Kitchen's public hostname
as Host and https as the forwarded scheme (what the Machine Tunnel's connector does), keeps cookies in a JSON
file whatever their Secure flag, and sends the XSRF cookie back as a header the way the pages do.

  khttp.py [--jar FILE] [--page] [--no-redirect] [-H 'Name: value']... [-d key=value]... [--json BODY] METHOD PATH

Output: the status on the first line, then `location: <url>` if there is one, then the body. With --page the body
is the Inertia page object as JSON, read from the HTML or asked for with X-Inertia.
"""
import argparse
import html
import http.client
import json
import os
import re
import sys
import urllib.parse

BASE_HOST = os.environ.get("KITCHEN_LISTEN_HOST", "127.0.0.1")
BASE_PORT = int(os.environ.get("KITCHEN_LISTEN_PORT", "8080"))
PUBLIC_HOST = os.environ["KITCHEN_HOST"]


def load(jar):
    if jar and os.path.exists(jar):
        with open(jar) as handle:
            return json.load(handle)
    return {}


def save(jar, cookies):
    if jar:
        with open(jar, "w") as handle:
            json.dump(cookies, handle)


def request(method, path, headers, body, cookies):
    connection = http.client.HTTPConnection(BASE_HOST, BASE_PORT, timeout=60)
    send = {"Host": PUBLIC_HOST, "X-Forwarded-Proto": "https", "X-Forwarded-Host": PUBLIC_HOST, "Accept": "text/html, application/json"}
    if cookies:
        send["Cookie"] = "; ".join(f"{name}={value}" for name, value in cookies.items())
    if method not in ("GET", "HEAD") and "XSRF-TOKEN" in cookies:
        send["X-XSRF-TOKEN"] = urllib.parse.unquote(cookies["XSRF-TOKEN"])
    send.update(headers)
    connection.request(method, path, body=body, headers=send)
    response = connection.getresponse()
    data = response.read()
    for name, value in response.getheaders():
        if name.lower() == "set-cookie":
            pair = value.split(";", 1)[0]
            key, _, cookie = pair.partition("=")
            if cookie in ("", "deleted"):
                cookies.pop(key.strip(), None)
            else:
                cookies[key.strip()] = cookie
    return response, data


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--jar")
    parser.add_argument("--page", action="store_true")
    parser.add_argument("--no-redirect", action="store_true")
    parser.add_argument("-H", dest="headers", action="append", default=[])
    parser.add_argument("-d", dest="fields", action="append", default=[])
    parser.add_argument("--json", dest="json_body")
    parser.add_argument("method")
    parser.add_argument("path")
    args = parser.parse_args()

    cookies = load(args.jar)
    headers = dict(header.split(": ", 1) for header in args.headers)
    body = None
    if args.json_body is not None:
        body = args.json_body.encode()
        headers["Content-Type"] = "application/json"
    elif args.fields:
        body = urllib.parse.urlencode([field.split("=", 1) for field in args.fields]).encode()
        headers["Content-Type"] = "application/x-www-form-urlencoded"
    if args.page and args.method != "GET":
        headers.setdefault("X-Inertia", "true")

    method, path = args.method, args.path
    for _ in range(8):
        response, data = request(method, path, headers, body, cookies)
        location = response.getheader("Location")
        if args.no_redirect or response.status not in (301, 302, 303, 307, 308) or not location:
            break
        target = urllib.parse.urlsplit(location)
        if target.netloc and target.netloc != PUBLIC_HOST:
            break
        path = target.path + ("?" + target.query if target.query else "")
        if response.status in (301, 302, 303):
            method, body = "GET", None
            headers.pop("Content-Type", None)
    save(args.jar, cookies)

    print(response.status)
    if response.getheader("Location"):
        print("location: " + response.getheader("Location"))
    text = data.decode("utf-8", "replace")
    if args.page:
        found = re.search(r'data-page="([^"]*)"', text)
        if found:
            text = html.unescape(found.group(1))
        else:
            script = re.search(r'<script[^>]*data-page[^>]*>(.*?)</script>', text, re.S)
            if script:
                text = script.group(1)
    sys.stdout.write(text)
    if not text.endswith("\n"):
        sys.stdout.write("\n")


if __name__ == "__main__":
    main()
