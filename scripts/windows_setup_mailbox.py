"""Only fixed synthetic messages in a uniquely named loopback GreenMail mailbox."""

import imaplib
import json
import re
import sys

from gui_online import Mailbox


def validate_request(request):
    if not isinstance(request, dict) or set(request) != {"port", "mailbox", "action"}:
        raise ValueError("exact synthetic mailbox request required")
    if type(request["port"]) is not int or not 1 <= request["port"] <= 65535:
        raise ValueError("invalid loopback port")
    if not isinstance(request["mailbox"], str) or not re.fullmatch(
        r"heed-gui-[0-9a-f]{32}", request["mailbox"]
    ):
        raise ValueError("only an owned synthetic mailbox is allowed")
    if request["action"] not in ("seen", "append"):
        raise ValueError("unsupported synthetic mailbox action")


def require_greenmail(port):
    with imaplib.IMAP4("127.0.0.1", port, timeout=5) as client:
        if b"Server GreenMail v2.1.14 ready" not in client.welcome:
            raise ValueError("expected pinned local GreenMail test server")


def perform(request):
    validate_request(request)
    require_greenmail(request["port"])
    mailbox = Mailbox(request["port"], request["mailbox"])
    if request["action"] == "append":
        mailbox.append("New arrival probe", "New arrival body")
        return {"appended": True}
    return {"seen": mailbox.seen()}


if __name__ == "__main__":
    print(json.dumps(perform(json.load(sys.stdin))))
