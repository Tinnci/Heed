"""Disposable PEM fixtures and verified loopback preflight; no Windows key import."""

import hashlib
import socket
import ssl
import subprocess
import threading


class FixtureError(RuntimeError):
    def __init__(self, code, case, checks, verify_code=None):
        super().__init__(code)
        self.diagnostic = {
            "code": code,
            "case": case,
            "completed_checks": checks,
            "verify_code": verify_code,
        }


def prepare(root, openssl):
    root.mkdir(parents=True, exist_ok=False)

    def run(*args):
        subprocess.run([openssl, *args], cwd=root, check=True, capture_output=True, timeout=30)

    run(
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=Heed disposable transport CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
    )
    for name, san in [("valid", "IP:127.0.0.1,DNS:localhost"), ("mismatch", "DNS:wrong.invalid")]:
        run(
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=Heed disposable endpoint",
            "-keyout",
            name + ".key",
            "-out",
            name + ".csr",
        )
        (root / (name + ".ext")).write_text(
            "subjectAltName=" + san + "\nbasicConstraints=critical,CA:FALSE\n"
            "keyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n"
        )
        run(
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


def validate(certificates):
    """Require healthy chains/purpose/validity and exact SANs, including supplied fixtures.

    The mismatched leaf must validate with its correct DNS name before its IP-name
    rejection is accepted. Uses Python/OpenSSL only, with a private CA context.
    """
    client = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    client.load_verify_locations(cafile=str(certificates / "ca.pem"))
    checks = []
    for name, host, rejects in [
        ("valid", "127.0.0.1", False),
        ("valid", "localhost", False),
        ("mismatch", "wrong.invalid", False),
        ("mismatch", "127.0.0.1", True),
    ]:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificates / (name + ".pem"), certificates / (name + ".key"))
        errors = []
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            listener.settimeout(3)

            def serve():
                try:
                    stream, _ = listener.accept()
                    with stream:
                        stream.settimeout(3)
                        with context.wrap_socket(stream, server_side=True) as tls:
                            tls.sendall(b"V")
                            assert tls.recv(1) == b"A", "fixture_peer_ack_missing"
                except ssl.SSLError, ConnectionAbortedError, ConnectionResetError:
                    if not rejects:
                        errors.append("server_tls_error")
                except Exception as error:
                    errors.append(type(error).__name__)

            thread = threading.Thread(target=serve)
            thread.start()
            try:
                with socket.create_connection(listener.getsockname(), timeout=3) as stream:
                    try:
                        with client.wrap_socket(stream, server_hostname=host) as tls:
                            if rejects:
                                raise FixtureError(
                                    "mismatch_certificate_was_accepted", f"{name}/{host}", checks
                                )
                            certificate = tls.getpeercert()
                            expected = (
                                {("IP Address", "127.0.0.1"), ("DNS", "localhost")}
                                if name == "valid"
                                else {("DNS", "wrong.invalid")}
                            )
                            if set(certificate["subjectAltName"]) != expected:
                                raise FixtureError(
                                    "unexpected_fixture_SAN", f"{name}/{host}", checks
                                )
                            # Complete both sides of TLS 1.3 before either closes;
                            # otherwise Windows can abort the still-finishing peer.
                            assert tls.recv(1) == b"V", "fixture_peer_marker_missing"
                            tls.sendall(b"A")
                            checks.append(
                                {
                                    "leaf": name,
                                    "host": host,
                                    "result": "verified",
                                    "sans": sorted(expected),
                                    "not_before": certificate["notBefore"],
                                    "not_after": certificate["notAfter"],
                                    "leaf_der_sha256": hashlib.sha256(
                                        tls.getpeercert(binary_form=True)
                                    ).hexdigest(),
                                }
                            )
                    except ssl.SSLCertVerificationError as error:
                        # OpenSSL X509_V_ERR_IP_ADDRESS_MISMATCH, not another chain error.
                        if not rejects or error.verify_code != 64:
                            raise FixtureError(
                                "unexpected_fixture_verification_failure",
                                f"{name}/{host}",
                                checks,
                                error.verify_code,
                            ) from None
                        checks.append(
                            {
                                "leaf": name,
                                "host": host,
                                "result": "ip_name_rejected",
                                "verify_code": error.verify_code,
                            }
                        )
            finally:
                thread.join(timeout=4)
                assert not thread.is_alive(), "fixture_peer_not_stopped"
        if errors:
            raise FixtureError("fixture_peer_failed", f"{name}/{host}", checks)
    return {
        "passed": True,
        "method": "OpenSSL verified TLS handshakes with private CA; serverAuth purpose, chain, time and hostname checks",
        "checks": checks,
        "ca_sha256": hashlib.sha256((certificates / "ca.pem").read_bytes()).hexdigest(),
    }
