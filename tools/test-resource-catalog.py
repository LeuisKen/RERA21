"""Test compile-time catalog settings and signed ZIP imports over loopback HTTPS.

Run with Python 3, OpenSSL and Node.js. Pass -- <command> to run another
command with the same temporary certificate and build environment.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
import hashlib
import json
import os
import ssl
import struct
import subprocess
import sys
import threading
import time
import zipfile
import zlib

ROOT = Path(__file__).resolve().parents[1]


def tls_context(folder):
    def run(*args):
        subprocess.run(["openssl", *args], cwd=folder, check=True, capture_output=True)

    (folder / "ca.cnf").write_text(
        "[req]\ndistinguished_name=dn\nx509_extensions=ca\n[dn]\n[ca]\n"
        "basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n"
    )
    run("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key", "-out",
        "ca.crt", "-subj", "/CN=Local test CA", "-days", "1", "-config", "ca.cnf")
    run("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "site.key",
        "-out", "site.csr", "-subj", "/CN=localhost")
    (folder / "ext").write_text("subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n")
    run("x509", "-req", "-in", "site.csr", "-CA", "ca.crt", "-CAkey", "ca.key",
        "-CAcreateserial", "-out", "site.crt", "-days", "1", "-extfile", "ext")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / "site.crt", folder / "site.key")
    return context


def populate(files, origin):
    def package(profile, name, archives):
        payload = BytesIO()
        with zipfile.ZipFile(payload, "w", zipfile.ZIP_DEFLATED) as archive:
            for item in archives:
                # The same virtual file in the base, expansion and patch lets
                # the client verify archive priority after import and restart.
                value = {"expandmd01": b"patch", "ra2md": b"addon"}.get(item, b"hello")
                entry = zlib.crc32(b"TEST.INI")
                archive.writestr(item + ".mix", struct.pack("<HIIII", 1, 5, entry, 0, 5) + value)
        data = payload.getvalue()
        files[f"/{profile}.zip"] = data
        files[f"/{profile}-corrupt.zip"] = b"!" + data[1:]
        files[f"/{profile}-truncated.zip"] = data[:-1]
        files[f"/{profile}-extra.zip"] = data + b"!"
        return dict(name=name, bytes=len(data), sha256=hashlib.sha256(data).hexdigest(),
                    mirrors=[f"{origin}/{profile}-corrupt.zip", f"{origin}/{profile}.zip"])

    base = ["language", "ra2", "multi"]
    expansion = ["langmd", "ra2md", "multimd"]
    ra2 = package("ra2", "Red Alert 2", base)
    yuri = package("yuri", "Yuri's Revenge", expansion)
    # An unsigned, user-entered source with a distinct digest and a detectable extra MIX.
    package("custom", "Red Alert 2", base + ["maps01"])
    bundled = package("bundled", "Yuri's Revenge", base + expansion)
    bundled["mirrors"] = [origin + "/bundled.zip"]
    # A combined expansion listed alongside a separate base download.
    complete = package("complete", "Yuri's Revenge", base + expansion + ["expandmd01"])
    complete.update(mirrors=[origin + "/complete.zip"], includes_ra2=True)
    files["/separate-base.zip"] = files["/ra2.zip"]
    separate = dict(ra2, mirrors=[origin + "/separate-base.zip"])
    now = int(time.time())
    metadata = dict(version=1, channel="stable", expires=now + 86400)
    catalog = dict(metadata, ra2=ra2, yuri=yuri)
    docs = {
        "/catalog": catalog,
        "/catalog-both": dict(metadata, ra2=separate, yuri=complete),
        "/catalog-missing-base": dict(metadata, yuri=dict(yuri, includes_ra2=True)),
        "/catalog-bundled": dict(metadata, yuri=dict(bundled, includes_ra2=True)),
        "/catalog-mislabeled": dict(metadata, yuri=bundled),
        "/modified": dict(catalog, ra2=dict(ra2, name="Modified")),
        "/catalog-bad-channel": dict(catalog, channel="other"),
        "/catalog-bad-version": dict(catalog, version=2),
        "/catalog-expired": dict(catalog, expires=now - 1),
        "/catalog-http": dict(catalog, ra2=dict(ra2, mirrors=[origin.replace("https:", "http:")])),
        "/catalog-wrong-size": dict(catalog, ra2=dict(ra2, bytes=ra2["bytes"] + 1)),
        "/catalog-redirect-package": dict(catalog, ra2=dict(ra2, mirrors=[origin + "/redirect"])),
    }
    for mode in ("corrupt", "truncated", "extra", "missing"):
        bad = dict(ra2, mirrors=[f"{origin}/ra2-{mode}.zip"])
        docs["/catalog-" + mode] = dict(catalog, ra2=bad)

    # The disposable private key never leaves the signing process.
    signer = """
    const crypto = require("node:crypto");
    const {publicKey, privateKey} = crypto.generateKeyPairSync("ed25519");
    const key = Buffer.from(publicKey.export({format:"jwk"}).x, "base64url");
    const docs = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
    for (const [path, doc] of Object.entries(docs)) {
        const raw = Buffer.from(JSON.stringify(doc));
        const sig = crypto.sign(null, raw, privateKey);
        docs[path] = {payload:raw.toString("base64"), signature:sig.toString("base64")};
    }
    console.log(JSON.stringify([key.toString("base64"), docs]));
    """
    key, signed = json.loads(subprocess.check_output(
        ["node", "-e", signer], input=json.dumps(docs).encode()
    ))
    signed["/catalog-tampered"] = dict(signed["/catalog"], payload=signed.pop("/modified")["payload"])
    signed["/catalog-bad-signature"] = dict(signed["/catalog"], signature="A" * 86 + "==")
    for path, envelope in signed.items():
        files[path] = json.dumps(envelope).encode()
    files["/catalog-oversize"] = b" " * 65537
    files["/catalog-malformed"] = b"{"
    return key


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        with self.server.lock:
            self.server.requests.append(self.path)
        if self.path in ("/catalog-redirect", "/redirect"):
            self.send_response(302)
            self.send_header("Location", "/catalog" if self.path == "/catalog-redirect" else "/ra2.zip")
            self.end_headers()
            return
        if self.path not in self.server.files:
            self.send_error(404)
            return
        body = self.server.files[self.path]
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main(args):
    if args and args[0] != "--":
        sys.exit("Usage: python3 tools/test-resource-catalog.py [-- command ...]")
    cmd = args[1:] or ["cargo", "test", "--locked", "-p", "rera21-client-core",
                       "loopback_signed_catalog", "--", "--ignored"]
    with TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        folder = Path(tmp)
        origin = f"https://127.0.0.1:{server.server_port}"
        server.files = {}
        server.lock = threading.Lock()
        server.requests = []
        key = populate(server.files, origin)
        server.socket = tls_context(folder).wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            result = subprocess.call(cmd, cwd=ROOT, env=dict(
                os.environ, RERA21_TEST_HTTPS=origin, RERA21_TEST_CA=str(folder / "ca.crt"),
                RERA21_RESOURCE_CATALOG_URL=origin + "/catalog", RERA21_RESOURCE_PUBLIC_KEY=key,
                RERA21_RESOURCE_CHANNEL="stable", RERA21_CONFIG_DIR=str(folder / "config"),
            ))
        finally:
            server.shutdown()
        if not args and result == 0:
            required = {"/catalog", "/ra2.zip", "/yuri.zip", "/custom.zip", "/bundled.zip"}
            missing = required.difference(server.requests)
            if missing:
                sys.exit(f"Missing HTTPS test coverage: {sorted(missing)}")
            if "/separate-base.zip" in server.requests or server.requests.count("/complete.zip") != 1:
                sys.exit("Expected a single download of the combined expansion")
        return result


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
