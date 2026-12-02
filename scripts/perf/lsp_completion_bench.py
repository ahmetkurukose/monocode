#!/usr/bin/env python3
"""Times basedpyright's completion on a real checkout, the way the editor asks.

    lsp_completion_bench.py <checkout> <file inside it> [analysis settings as JSON]

Opens the file with a function appended to it, types the start of that
function's name one letter at a time (a change, then a completion request per
letter) and prints how long each list took, how large it was and whether the
function was in it. Then asks again without a change in between, and after a
dot. The server is the checkout's own (`.venv/bin/basedpyright-langserver`)
and gets the settings the app sends; the optional JSON overrides them, e.g.
'{"autoImportCompletions": true}' to see what that costs.
"""
import json
import os
import pathlib
import queue
import subprocess
import sys
import threading
import time

if len(sys.argv) < 3:
    sys.exit(__doc__)
ROOT, FILE = sys.argv[1], sys.argv[2]
ANALYSIS = {
    "diagnosticMode": "openFilesOnly",
    "autoSearchPaths": True,
    "useLibraryCodeForTypes": True,
    "autoImportCompletions": False,
    "typeCheckingMode": "basic",
}
ANALYSIS.update(json.loads(sys.argv[3]) if len(sys.argv) > 3 else {})
SETTINGS = {
    "python": {"analysis": ANALYSIS, "pythonPath": f"{ROOT}/.venv/bin/python"},
    "basedpyright": {"analysis": ANALYSIS},
    "pyright": {},
}

server = subprocess.Popen(
    [f"{ROOT}/.venv/bin/basedpyright-langserver", "--stdio"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
)
pending = {}
ids = iter(range(1, 10**9))
write_lock = threading.Lock()


def send(message):
    body = json.dumps(message).encode()
    with write_lock:
        server.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        server.stdin.flush()


def section(name):
    node = SETTINGS
    for part in (name or "").split("."):
        if part:
            node = node.get(part, {}) if isinstance(node, dict) else {}
    return node


def read():
    out = server.stdout
    while True:
        length = None
        while True:
            line = out.readline()
            if not line:
                return
            line = line.strip()
            if not line:
                break
            if line.lower().startswith(b"content-length:"):
                length = int(line.split(b":")[1])
        message = json.loads(out.read(length))
        if "id" in message and "method" in message:
            result = None
            if message["method"] == "workspace/configuration":
                result = [section(item.get("section")) for item in message["params"]["items"]]
            send({"jsonrpc": "2.0", "id": message["id"], "result": result})
        elif message.get("method") == "window/logMessage":
            text = message["params"]["message"]
            if "Long operation" in text or "Found" in text:
                print("      [server] " + text[:160].replace("\n", " "), flush=True)
        elif "id" in message:
            box = pending.pop(message["id"], None)
            if box:
                box.put(message)


def watch():
    while server.poll() is None:
        time.sleep(1)
    print(f"      [server exited with {server.poll()}]", flush=True)
    print(server.stderr.read().decode(errors="replace")[-600:], flush=True)
    os._exit(3)


threading.Thread(target=read, daemon=True).start()
threading.Thread(target=watch, daemon=True).start()


def request(method, params):
    number = next(ids)
    box = queue.Queue()
    pending[number] = box
    send({"jsonrpc": "2.0", "id": number, "method": method, "params": params})
    return box.get(timeout=120)


def notify(method, params):
    send({"jsonrpc": "2.0", "method": method, "params": params})


root_uri = pathlib.Path(ROOT).as_uri()
uri = pathlib.Path(ROOT, FILE).as_uri()
started = time.time()
request(
    "initialize",
    {
        "processId": os.getpid(),
        "rootUri": root_uri,
        "workspaceFolders": [{"uri": root_uri, "name": "root"}],
        "capabilities": {
            "workspace": {"configuration": True, "workspaceFolders": True},
            "textDocument": {
                "completion": {
                    "contextSupport": True,
                    "completionItem": {
                        "snippetSupport": False,
                        "labelDetailsSupport": True,
                        "resolveSupport": {
                            "properties": ["documentation", "detail", "additionalTextEdits"]
                        },
                    },
                }
            },
        },
    },
)
notify("initialized", {})
notify("workspace/didChangeConfiguration", {"settings": SETTINGS})
print("initialize %.2f s" % (time.time() - started))

base = open(os.path.join(ROOT, FILE)).read()
if not base.endswith("\n"):
    base += "\n"
base += "\n\ndef compute_local_total(values):\n    return sum(values)\n\n"
version = 1
notify(
    "textDocument/didOpen",
    {"textDocument": {"uri": uri, "languageId": "python", "version": version, "text": base}},
)
line = base.count("\n")


def change(text):
    global version
    version += 1
    notify(
        "textDocument/didChange",
        {"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}]},
    )


def complete(column):
    at = time.time()
    answer = request(
        "textDocument/completion",
        {
            "textDocument": {"uri": uri},
            "position": {"line": line, "character": column},
            "context": {"triggerKind": 1},
        },
    )
    result = answer.get("result") or {}
    items = result.get("items", []) if isinstance(result, dict) else result
    found = any(item["label"] == "compute_local_total" for item in items)
    incomplete = isinstance(result, dict) and result.get("isIncomplete")
    took = (time.time() - at) * 1000
    return f"{took:7.0f} ms  items={len(items):5d}  bytes={len(json.dumps(answer)):8d}  function offered={found}  incomplete={incomplete}"


print("--- a name, one change per letter")
word = "compu"
for typed in range(1, len(word) + 1):
    change(base + word[:typed])
    print(f"  {word[:typed]:6} {complete(typed)}")
print("--- asked again with no change in between")
for _ in range(3):
    print(f"  {word:6} {complete(len(word))}")
print("--- after a dot")
for member in ["os.", "os.pa"]:
    typed = "import os; " + member
    change(base + typed)
    print(f"  {member:6} {complete(len(typed))}")
server.kill()
