#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""A dev server for the picker's catalog: python's http.server, but HTTP/1.1, so a connection is kept for the next
request (the picker reuses it for the index, manifests, thumbnails and images: netstack.rs), threaded, and an idle
connection dropped after 30 s. (python -m http.server answers HTTP/1.0 and closes after each response.)

    sloppy_serve.py DIR [PORT]   (default 8099)"""
import functools
import http.server
import sys


class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    timeout = 30

    def log_message(self, fmt, *args):
        sys.stderr.write('%s %s\n' % (self.address_string(), fmt % args))


def main():
    directory = sys.argv[1] if len(sys.argv) > 1 else '.'
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 8099
    server = http.server.ThreadingHTTPServer(('0.0.0.0', port), functools.partial(Handler, directory=directory))
    server.serve_forever()


if __name__ == '__main__':
    main()
