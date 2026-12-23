"""Independent loopback-only TLS peers. Private keys stay in OpenSSL memory/files."""

import socket
import socketserver
import ssl
import threading
from contextlib import contextmanager

CASES = [
    ("Plain", "None"),
    ("Tls", "None"),
    ("StartTls", "None"),
    ("Plain", "Greeting"),
    ("StartTls", "Greeting"),
    ("StartTls", "Capability"),
    ("StartTls", "UpgradeReply"),
    ("StartTls", "Handshake"),
    ("Tls", "Handshake"),
    ("Tls", "EncryptedGreeting"),
    ("StartTls", "MissingStartTls"),
    ("StartTls", "RejectedStartTls"),
    ("StartTls", "Untrusted"),
    ("Tls", "Untrusted"),
    ("StartTls", "WrongHostname"),
    ("Tls", "WrongHostname"),
]
STALLS = {"Greeting", "Capability", "UpgradeReply", "Handshake", "EncryptedGreeting"}
EXPECTED_STAGE = {
    "None": "command_complete",
    "Greeting": "greeting_held",
    "Capability": "capability_held",
    "UpgradeReply": "upgrade_reply_held",
    "Handshake": "handshake_held",
    "EncryptedGreeting": "encrypted_greeting_held",
    "MissingStartTls": "starttls_missing",
    "RejectedStartTls": "starttls_rejected",
    "Untrusted": "tls_handshake",
    "WrongHostname": "tls_handshake",
}


def line(stream):
    data = b""
    while not data.endswith(b"\r\n"):
        byte = stream.recv(1)
        if not byte:
            break
        data += byte
        assert len(data) <= 65536
    return data


def capabilities(stream, starttls=False):
    command = line(stream).split()
    assert len(command) == 2 and command[1] == b"CAPABILITY"
    value = b"IMAP4rev1 STARTTLS" if starttls else b"IMAP4rev1"
    stream.sendall(b"* CAPABILITY " + value + b"\r\n" + command[0] + b" OK capabilities\r\n")


class Peer(socketserver.ThreadingTCPServer):
    block_on_close = False

    def __init__(self, transport, fault, context):
        self.transport, self.fault, self.context = transport, fault, context
        self.release = threading.Event()
        self.held = self.hold_expired = self.tls_accepted = False
        self.commands = self.connections = 0
        self.errors = []
        self.stages = []
        self.workers = []
        self.sockets = []
        self.cleaned = False
        super().__init__(("127.0.0.1", 0), Handler)

    def process_request(self, request, address):
        thread = threading.Thread(
            target=self.process_request_thread, args=(request, address), daemon=True
        )
        self.workers.append(thread)
        self.sockets.append(request)
        thread.start()

    def hold(self):
        self.held = True
        self.hold_expired = not self.release.wait(30)


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        peer, stream = self.server, self.request
        peer.connections += 1
        peer.stages.append("connected")
        stream.settimeout(10)
        try:
            if peer.fault == "Greeting":
                peer.stages.append("greeting_held")
                peer.hold()
                return
            if peer.transport == "StartTls":
                stream.sendall(b"* OK loopback STARTTLS\r\n")
                peer.stages.append("greeting_sent")
                if peer.fault == "Capability":
                    assert line(stream).endswith(b" CAPABILITY\r\n")
                    peer.stages.append("capability_held")
                    peer.hold()
                    return
                capabilities(stream, peer.fault != "MissingStartTls")
                if peer.fault == "MissingStartTls":
                    peer.stages.append("starttls_missing")
                    assert not line(stream), "unexpected_plaintext_fallback"
                    return
                assert line(stream) == b"heed_starttls STARTTLS\r\n"
                peer.stages.append("upgrade_requested")
                if peer.fault == "UpgradeReply":
                    peer.stages.append("upgrade_reply_held")
                    peer.hold()
                    return
                if peer.fault == "RejectedStartTls":
                    stream.sendall(b"heed_starttls NO rejected\r\n")
                    peer.stages.append("starttls_rejected")
                    assert not line(stream), "unexpected_plaintext_fallback"
                    return
                stream.sendall(b"heed_starttls OK upgrade\r\n")
            if peer.fault == "Handshake":
                peer.stages.append("handshake_held")
                peer.hold()
                return
            if peer.transport == "Plain":
                stream.sendall(b"* OK plaintext loopback\r\n")
            else:
                try:
                    peer.stages.append("tls_handshake")
                    stream = peer.context.wrap_socket(stream, server_side=True)
                    peer.sockets.append(stream)
                    peer.tls_accepted = True
                    peer.stages.append("tls_accepted")
                    if peer.fault in ("Untrusted", "WrongHostname"):
                        assert not line(stream), "command_after_certificate_rejection"
                        peer.stages.append("tls_peer_closed")
                        return
                except OSError, ssl.SSLError:
                    if peer.fault in ("Untrusted", "WrongHostname"):
                        peer.stages.append("tls_rejected")
                        return
                    raise
                if peer.fault == "EncryptedGreeting":
                    peer.stages.append("encrypted_greeting_held")
                    peer.hold()
                    return
                if peer.transport == "Tls":
                    stream.sendall(b"* OK encrypted loopback\r\n")
            # STARTTLS sends no second greeting.
            capabilities(stream)
            peer.commands += 1
            peer.stages.append("command_complete")
        except Exception as error:
            peer.errors.append(type(error).__name__)
        finally:
            stream.close()


@contextmanager
def peers(certificates):
    contexts = {}
    for name in ("valid", "mismatch"):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificates / (name + ".pem"), certificates / (name + ".key"))
        contexts[name] = context
    active = []
    try:
        for transport, fault in CASES:
            server = Peer(
                transport, fault, contexts["mismatch" if fault == "WrongHostname" else "valid"]
            )
            thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05})
            thread.start()
            active.append((server, thread))
        yield [server for server, _ in active]
    finally:
        # Only release held peers after the native child has exited.
        for server, _ in active:
            server.release.set()
        for server, thread in active:
            server.shutdown()
            server.server_close()
            # The owned child has exited. Wake any remaining socket handler,
            # then join with a bound rather than blocking in server_close().
            for stream in server.sockets:
                try:
                    stream.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
            for worker in server.workers:
                worker.join(timeout=5)
            thread.join(timeout=5)
            server.cleaned = not thread.is_alive() and all(
                not worker.is_alive() for worker in server.workers
            )
        assert all(server.cleaned for server, _ in active), "peer_cleanup_failed"


def check_peers(servers):
    for peer in servers:
        assert not peer.errors, peer.errors
        assert peer.connections == 1
        assert peer.commands == int(peer.fault == "None")
        assert EXPECTED_STAGE[peer.fault] in peer.stages
        if peer.fault in STALLS:
            assert peer.held and not peer.hold_expired
        if peer.fault == "EncryptedGreeting" or (
            peer.fault == "None" and peer.transport != "Plain"
        ):
            assert peer.tls_accepted


def observations(servers):
    return [
        {
            "case": f"{p.transport}/{p.fault}",
            "expected_stage": EXPECTED_STAGE[p.fault],
            "actual_stages": p.stages,
            "connections": p.connections,
            "commands": p.commands,
            "tls_accepted": p.tls_accepted,
            "held": p.held,
            "hold_expired": p.hold_expired,
            "errors": p.errors,
            "cleaned": p.cleaned,
        }
        for p in servers
    ]
