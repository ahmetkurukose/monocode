"""Hello Native: a SOCode native plugin with no SDK, to show the protocol
(docs/native/plugins/protocol.md). Frames are Content-Length JSON on stdio;
stderr lines become the plugin's log."""

import itertools
import json
import sys

_ids = itertools.count(1)
_pending = {}


def _read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        name, value = line.split(b":", 1)
        if name.lower() == b"content-length":
            length = int(value)
    return json.loads(sys.stdin.buffer.read(length))


def _send(message):
    body = json.dumps({"v": 1, **message}).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def call(method, **params):
    """Calls a host method and waits for its answer, handling host requests
    that arrive meanwhile."""
    request_id = next(_ids)
    _send({"kind": "req", "id": request_id, "method": method, "params": params})
    while True:
        message = _read()
        if message["kind"] == "res" and message["id"] == request_id:
            if "error" in message:
                raise RuntimeError(message["error"]["message"])
            return message.get("result")
        _handle(message)


def log(message):
    _send({"kind": "evt", "event": "log", "payload": {"level": "info", "message": message}})


def say_hi(context):
    count = (call("storage.get", key="count") or {}).get("value") or 0
    count += 1
    call("storage.set", key="count", value=count)
    call("statusItem.update", id="count", text=f"Hello ×{count}")
    project = (context or {}).get("project") or "no project"
    call("notifications.show", title="Hi!", body=f"Said hi {count} times, in {project}.")
    log(f"said hi ({count})")
    return {"message": f"Hello from a native plugin ({count})"}


def _handle(message):
    if message["kind"] != "req":
        return
    method, params = message["method"], message.get("params") or {}
    if method == "init":
        result = {"protocol": 1, "encoding": "json", "handlers": {"commands": ["say-hi"]}}
    elif method == "command.invoke" and params.get("command") == "say-hi":
        result = say_hi(params.get("context"))
    elif method == "shutdown":
        _send({"kind": "res", "id": message["id"], "result": {}})
        sys.exit(0)
    else:
        _send({
            "kind": "res",
            "id": message["id"],
            "error": {"code": "unknown_method", "message": method, "retryable": False},
        })
        return
    _send({"kind": "res", "id": message["id"], "result": result})


print("Hello Native started", file=sys.stderr, flush=True)
while True:
    _handle(_read())
