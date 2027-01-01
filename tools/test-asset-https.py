"""Exercise the Rust download client against a disposable local HTTPS origin."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
import os
import shutil
import ssl
import struct
import subprocess
import threading
import zipfile

ROOT = Path(__file__).resolve().parents[1]
payload = BytesIO()
with zipfile.ZipFile(payload, "w", zipfile.ZIP_DEFLATED) as z:
    for name in ("language.mix", "ra2.mix", "multi.mix"):
        z.writestr(name, struct.pack("<HIIII", 1, 5, 123, 0, 5) + b"hello")


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/pack":
            self.send_response(200)
            self.send_header("Content-Length", str(len(payload.getvalue())))
            self.end_headers()
            self.wfile.write(payload.getvalue())
            return
        if self.path in ("/redirect", "/downgrade", "/loop"):
            self.send_response(302)
            location = {
                "/redirect": url + "/pack",
                "/downgrade": url.replace("https:", "http:") + "/pack",
                "/loop": url + "/loop",
            }[self.path]
            self.send_header("Location", location)
        elif self.path == "/oversize":
            self.send_response(200)
            self.send_header("Content-Length", str((1 << 30) + 1))
        elif self.path == "/partial":
            self.send_response(206)
        else:
            self.send_response(404)
        self.end_headers()


with TemporaryDirectory() as tmp:
    folder = Path(tmp)
    openssl = shutil.which("openssl") or "openssl"
    def run(*args):
        subprocess.run([openssl, *args], cwd=folder, check=True, capture_output=True)

    run("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key",
        "-out", "ca.crt", "-subj", "/CN=RERA21 local test", "-days", "1")
    run("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "site.key",
        "-out", "site.csr", "-subj", "/CN=localhost")
    (folder / "ext").write_text("subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n")
    run("x509", "-req", "-in", "site.csr", "-CA", "ca.crt", "-CAkey", "ca.key",
        "-CAcreateserial", "-out", "site.crt", "-days", "1", "-extfile", "ext")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / "site.crt", folder / "site.key")
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        url = f"https://127.0.0.1:{server.server_port}"
        server.socket = context.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "rera21-engine-core",
                            "loopback_https_import", "--", "--ignored"], check=True, cwd=ROOT,
                           env=dict(os.environ, RERA21_TEST_CA=str(folder/"ca.crt"), RERA21_TEST_HTTPS=url))
        finally:
            server.shutdown()
