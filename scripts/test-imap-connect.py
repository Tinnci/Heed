#!/usr/bin/env python3
"""Linux/OpenSSL: real-core greeting/TLS stalls and verified loopback TLS recovery.

The TLS gateway fronts only a local synthetic IMAP server. Its temporary CA is
trusted via this test process's child environment, never the system trust store.
"""

import argparse
import imaplib
import json
import os
import socket
import socketserver
import ssl
import subprocess
import tempfile
import threading
import time
import uuid
from contextlib import contextmanager
from pathlib import Path

from script_modules import load_script

cli = load_script("cli", Path(__file__).with_name("heed-cli.py"))
PASSWORD = "heed-test-password"
STALLS = {
    "plain_greeting": "local_plaintext",
    "starttls_greeting": "start_tls",
    "starttls_capability": "start_tls",
    "starttls_reply": "start_tls",
    "starttls_handshake": "start_tls",
    "tls_handshake": "implicit_tls",
    "tls_greeting": "implicit_tls",
}


def wait_for(read, predicate, seconds=8):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = read()
        if predicate(value):
            return value
        time.sleep(0.05)
    raise AssertionError("expected IMAP state did not arrive before test deadline")


def read_line(stream):
    line = b""
    while not line.endswith(b"\r\n"):
        byte = stream.recv(1)
        if not byte:
            return line
        line += byte
        assert len(line) <= 65536
    return line


def certificates(root):
    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=root, capture_output=True, check=True, timeout=30)

    openssl(
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=Heed disposable CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
    )
    contexts = {}
    for name, san in [("valid", "DNS:localhost,IP:127.0.0.1"), ("mismatch", "DNS:wrong.invalid")]:
        openssl(
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=Heed test server",
            "-keyout",
            name + ".key",
            "-out",
            name + ".csr",
        )
        (root / (name + ".ext")).write_text(
            f"subjectAltName={san}\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n"
        )
        openssl(
            "x509",
            "-req",
            "-in",
            name + ".csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-days",
            "1",
            "-extfile",
            name + ".ext",
            "-out",
            name + ".pem",
        )
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(root / (name + ".pem"), root / (name + ".key"))
        contexts[name] = context
    (root / "empty-ca-dir").mkdir()
    (root / "empty-ca.pem").write_text("")
    os.environ["SSL_CERT_FILE"] = str(root / "ca.pem")
    os.environ["SSL_CERT_DIR"] = str(root / "empty-ca-dir")
    return contexts


class Gateway(socketserver.ThreadingTCPServer):
    # server_close joins every relay after the context releases held sockets.
    daemon_threads = False

    def __init__(self, port, transport, context):
        self.upstream_port, self.transport, self.context = port, transport, context
        self.fault = None
        self.hit, self.release = threading.Event(), threading.Event()
        self.authenticated = 0
        self.plaintext_login = False
        self.errors = []
        super().__init__(("127.0.0.1", 0), Relay)

    def hold(self, stage):
        if self.fault != stage:
            return False
        self.hit.set()
        self.release.wait(60)  # Core must fail well before this peer closes.
        return True


class Relay(socketserver.BaseRequestHandler):
    def handle(self):
        gateway, stream = self.server, self.request
        stream.settimeout(15)
        upstream = None
        copier = None
        try:
            if gateway.transport == "start_tls":
                if gateway.hold("starttls_greeting"):
                    return
                stream.sendall(b"* OK Heed loopback gateway\r\n")
                command = read_line(stream)
                assert command.split()[1].upper() == b"CAPABILITY"
                if gateway.hold("starttls_capability"):
                    return
                caps = b"IMAP4rev1" if gateway.fault == "no_starttls" else b"IMAP4rev1 STARTTLS"
                stream.sendall(
                    b"* CAPABILITY " + caps + b"\r\n" + command.split()[0] + b" OK done\r\n"
                )
                command = read_line(stream)
                if gateway.fault == "no_starttls":
                    gateway.plaintext_login |= b" LOGIN " in command.upper()
                    assert not command, "client must close when STARTTLS is unavailable"
                    return
                assert command.split()[1].upper() == b"STARTTLS"
                if gateway.hold("starttls_reply"):
                    return
                if gateway.fault == "reject_starttls":
                    stream.sendall(command.split()[0] + b" NO upgrade denied\r\n")
                    command = read_line(stream)
                    gateway.plaintext_login |= b" LOGIN " in command.upper()
                    assert not command, "client must close after rejected STARTTLS"
                    return
                stream.sendall(command.split()[0] + b" OK begin TLS\r\n")
                if gateway.hold("starttls_handshake"):
                    return
                stream = gateway.context.wrap_socket(stream, server_side=True)
            elif gateway.transport == "implicit_tls":
                if gateway.hold("tls_handshake"):
                    return
                stream = gateway.context.wrap_socket(stream, server_side=True)
                if gateway.hold("tls_greeting"):
                    return
            elif gateway.hold("plain_greeting"):
                return

            upstream = socket.create_connection(("127.0.0.1", gateway.upstream_port), timeout=10)
            greeting = read_line(upstream)
            assert greeting.startswith(b"* OK")
            if gateway.transport != "start_tls":
                stream.sendall(greeting)
            upstream.settimeout(15)

            def downstream():
                try:
                    while data := upstream.recv(65536):
                        stream.sendall(data)
                except OSError:
                    pass
                finally:
                    try:
                        stream.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass

            copier = threading.Thread(target=downstream)
            copier.start()
            pending = b""
            while data := stream.recv(65536):
                pending += data
                while b"\r\n" in pending:
                    line, pending = pending.split(b"\r\n", 1)
                    if b" LOGIN " in line.upper():
                        gateway.authenticated += 1
                upstream.sendall(data)
        except OSError, ssl.SSLError:
            pass  # Expected timeout/EOF/certificate alerts; success is asserted via core.
        except Exception as error:
            gateway.errors.append(type(error).__name__)
        finally:
            for sock in (upstream, stream):
                if sock is not None:
                    try:
                        sock.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass
                    sock.close()
            if copier:
                copier.join(timeout=2)


@contextmanager
def gateway(port, transport, context):
    server = Gateway(port, transport, context)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        yield server
    finally:
        server.release.set()
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
    assert not server.errors, server.errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=3143)
    parser.add_argument("--core", type=Path, default=cli.DEFAULT_CORE)
    parser.add_argument(
        "--stage", choices=STALLS, help="run only one stall (also useful against an old binary)"
    )
    args = parser.parse_args()
    os.environ.update(
        HEED_IMAP_PASSWORD=PASSWORD, HEED_POLL_SECONDS="30", HEED_IMAP_READ_TIMEOUT_SECONDS="2"
    )
    mailbox = "HeedConnect-" + uuid.uuid4().hex

    def remote():
        connection = imaplib.IMAP4("127.0.0.1", args.port, timeout=10)
        connection.login("heed", PASSWORD)
        return connection

    with remote() as connection:
        assert connection.create(mailbox)[0] == "OK"
        assert (
            connection.append(
                mailbox,
                None,
                None,
                b"From: heed@localhost\r\nSubject: Connection recovery\r\n\r\nCached connection body.\r\n",
            )[0]
            == "OK"
        )
    try:
        with tempfile.TemporaryDirectory(prefix="heed-connect-") as temporary:
            root = Path(temporary)
            contexts = certificates(root)

            def config_for(server, name):
                path = root / (name + ".json")
                path.write_text(
                    json.dumps(
                        {
                            "account_id": "connect-test",
                            "host": "localhost",
                            "port": server.server_address[1],
                            "username": "heed",
                            "mailbox": mailbox,
                            "transport": server.transport,
                        }
                    )
                )
                return path

            results = []
            for stage, transport in STALLS.items():
                if args.stage and stage != args.stage:
                    continue
                # Every recovered connection must apply a real flag change,
                # not merely reconfirm the Seen state from a previous stage.
                with remote() as connection:
                    connection.select(mailbox)
                    assert connection.uid("STORE", "1", "-FLAGS", "(\\Seen)")[0] == "OK"
                with gateway(args.port, transport, contexts["valid"]) as server:
                    core = cli.Core(args.core, root / (stage + ".db"), config_for(server, stage))
                    try:

                        def status():
                            return core.call(
                                "get_sync_status",
                                {"account_id": "connect-test", "mailbox": mailbox},
                            )

                        baseline = wait_for(status, lambda s: s and s["phase"] == "idle")
                        entry = core.call("list_messages")["items"][0]
                        assert "\\Seen" not in entry["flags"]
                        core.call("fetch_body", {"id": entry["id"]})
                        server.fault = stage
                        core.call("sync_now")
                        assert server.hit.wait(5), stage
                        start = time.monotonic()
                        # Local RPC/cached content remain usable during the stalled connection.
                        assert (
                            core.call("get_message", {"id": entry["id"]})["body"].strip()
                            == "Cached connection body."
                        )
                        failed = wait_for(status, lambda s: s["phase"] == "error")
                        elapsed = time.monotonic() - start
                        assert elapsed < 8 and not server.release.is_set()
                        assert failed["error_code"] == "imap_sync_failed"
                        assert failed["next_attempt_at"] > failed["last_error_at"]
                        server.fault = None
                        server.release.set()
                        core.call("sync_now")
                        wait_for(
                            status,
                            lambda s: (
                                s["phase"] == "idle"
                                and s["last_success_at"] > baseline["last_success_at"]
                            ),
                        )
                        assert core.call("list_messages")["items"][0]["id"] == entry["id"]
                        command_id = "connect-seen-" + stage
                        core.call(
                            "set_seen",
                            {"command_id": command_id, "entry_id": entry["id"], "seen": True},
                        )
                        wait_for(
                            lambda: core.call("get_operation", {"command_id": command_id}),
                            lambda op: op["status"] == "remote_confirmed",
                        )
                        with remote() as connection:
                            connection.select(mailbox)
                            assert b"\\Seen" in connection.uid("FETCH", "1", "(FLAGS)")[1][0]
                        assert server.authenticated > 0
                        results.append(
                            {"stage": stage, "error_seconds": round(elapsed, 2), "recovered": True}
                        )
                    finally:
                        server.release.set()
                        core.close()

            rejected = []
            if not args.stage:
                for transport, fault in [
                    ("start_tls", "no_starttls"),
                    ("start_tls", "reject_starttls"),
                    ("start_tls", "mismatch"),
                    ("implicit_tls", "mismatch"),
                    ("start_tls", "untrusted"),
                    ("implicit_tls", "untrusted"),
                ]:
                    with gateway(
                        args.port,
                        transport,
                        contexts["mismatch" if fault == "mismatch" else "valid"],
                    ) as server:
                        server.fault = fault
                        name = transport + "-" + fault
                        os.environ["SSL_CERT_FILE"] = str(
                            root / ("empty-ca.pem" if fault == "untrusted" else "ca.pem")
                        )
                        core = cli.Core(args.core, root / (name + ".db"), config_for(server, name))
                        try:
                            wait_for(
                                lambda: core.call(
                                    "get_sync_status",
                                    {"account_id": "connect-test", "mailbox": mailbox},
                                ),
                                lambda s: s and s["phase"] == "error",
                            )
                            assert not core.call("list_messages")["items"]
                            assert server.authenticated == 0 and not server.plaintext_login
                            rejected.append(name)
                        finally:
                            core.close()
            print(
                json.dumps(
                    {
                        "port": args.port,
                        "stalls": results,
                        "rejected_before_login": rejected,
                        "cached_read_and_seen_recovery": True,
                        "real_account": False,
                    }
                )
            )
    finally:
        with remote() as connection:
            assert connection.delete(mailbox)[0] == "OK"


if __name__ == "__main__":
    main()
