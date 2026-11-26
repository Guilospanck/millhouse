#!/usr/bin/env python3
"""Millhouse sandbox helper: reporter MCP server, Claude hooks, /next body, slice, files.

Stdlib only. Talks to millhouse through files in $MILLHOUSE_TICKET_DIR:
control files under session/ and the append-only events.jsonl.
"""
import fcntl
import json
import os
import sys
import tempfile
import unicodedata
from datetime import datetime, timezone

ANSWER_MAX_CHARS = 4000
ERROR_MAX_BYTES = 4096
EVENT_MAX_BYTES = 16 * 1024
TEXT_MAX_CHARS = 2000
LINE_MAX_BYTES = 4 * 1024 * 1024
NEXT_COMMANDS = ("/next", "/millhouse:next")
PROTOCOL = "2025-06-18"

RECORDED = "Recorded. Stop now; millhouse gives the next step."
ASKED = "Asked. Stop now and wait for the owner's answer, which comes as the next prompt."
NOTHING_WAITING = "No step is waiting. Millhouse gives the next one when it is ready; stop now."


def ticket_dir():
    return os.environ["MILLHOUSE_TICKET_DIR"]


def session_path(name):
    return os.path.join(ticket_dir(), "session", name)


def read_ctl(name):
    try:
        with open(session_path(name), encoding="utf-8") as f:
            return f.read().strip()
    except OSError:
        return None


def exists(name):
    return os.path.exists(session_path(name))


def write_ctl(name, body=""):
    d = os.path.join(ticket_dir(), "session")
    os.makedirs(d, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=d, prefix=".tmp-")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write(body)
        os.replace(tmp, os.path.join(d, name))
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise


def remove_ctl(name):
    try:
        os.unlink(session_path(name))
    except FileNotFoundError:
        pass


def now():
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def encode(obj):
    return (json.dumps(obj, ensure_ascii=False, separators=(",", ":")) + "\n").encode("utf-8")


def emit(kind, **fields):
    """Append one event line (at most 16 KB) under an exclusive lock, in one write."""
    obj = {"v": 1, "at": now(), "kind": kind}
    obj.update(fields)
    line = encode(obj)
    # Shrink the one free-text field if escapes pushed the line over the cap.
    for key in ("text", "error"):
        while len(line) > EVENT_MAX_BYTES and isinstance(obj.get(key), str) and obj[key]:
            over = len(line) - EVENT_MAX_BYTES
            obj[key] = obj[key][: max(0, len(obj[key]) - max(over // 4, 1))]
            line = encode(obj)
    os.makedirs(ticket_dir(), exist_ok=True)
    fd = os.open(os.path.join(ticket_dir(), "events.jsonl"), os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o644)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        os.write(fd, line)
    finally:
        os.close(fd)


def clean_text(s):
    """Same as Rust's clean_text: newline and tab to a space, drop Cc, trim."""
    s = s.replace("\n", " ").replace("\t", " ")
    return "".join(c for c in s if unicodedata.category(c) != "Cc").strip()


# ---------------------------------------------------------------- MCP server

TOOLS = [
    {
        "name": "step_done",
        "description": "Report that the current step is finished. result is pass or fail. "
        "A pass on an agent or follow_up step needs pr_url.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "step": {"type": "string", "description": "The step ID named in your prompt"},
                "result": {"type": "string", "enum": ["pass", "fail"]},
                "summary": {"type": "string", "description": "1-2000 characters"},
                "pr_url": {"type": "string", "description": "https:// URL of the pull request"},
            },
            "required": ["step", "result", "summary"],
        },
    },
    {
        "name": "ask_owner",
        "description": "Ask the owner a question and stop; the answer comes as your next prompt.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "step": {"type": "string", "description": "The step ID named in your prompt"},
                "question": {"type": "string", "description": "1-2000 characters"},
            },
            "required": ["step", "question"],
        },
    },
    {
        "name": "step_stuck",
        "description": "Report that you cannot finish the current step.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "step": {"type": "string", "description": "The step ID named in your prompt"},
                "reason": {"type": "string", "description": "1-2000 characters"},
            },
            "required": ["step", "reason"],
        },
    },
]


class ToolError(Exception):
    pass


def text_arg(args, field):
    v = args.get(field)
    if not isinstance(v, str):
        raise ToolError(f"`{field}` must be a string")
    v = clean_text(v)
    if not v:
        raise ToolError(f"`{field}` must not be empty")
    if len(v) > TEXT_MAX_CHARS:
        raise ToolError(f"`{field}` is {len(v)} characters; the limit is {TEXT_MAX_CHARS}")
    return v


def check_step(args):
    cur = read_ctl("step")
    if not cur:
        raise ToolError("no step is current")
    given = args.get("step")
    if isinstance(given, int) and not isinstance(given, bool):
        given = str(given)
    if given != cur:
        raise ToolError(f"current step is {cur}, not {given}")
    return cur


def valid_url(u):
    return (
        u.startswith("https://")
        and len(u) > len("https://")
        and not any(c.isspace() or unicodedata.category(c) == "Cc" for c in u)
    )


def tool_step_done(args):
    step = check_step(args)
    result = args.get("result")
    if result not in ("pass", "fail"):
        raise ToolError("`result` must be pass or fail")
    summary = text_arg(args, "summary")
    pr_url = args.get("pr_url")
    if pr_url is not None:
        if not isinstance(pr_url, str) or not valid_url(pr_url):
            raise ToolError("`pr_url` must be a one-line https:// URL")
    kind = read_ctl("kind")
    if result == "pass" and kind in ("agent", "follow_up") and not pr_url:
        raise ToolError(f"`pass` on the {kind} step needs `pr_url`")
    fields = {"step": step, "result": result, "summary": summary}
    if pr_url:
        fields["pr_url"] = pr_url
    emit("step_done", **fields)
    write_ctl("reported", step)
    return RECORDED


def tool_ask_owner(args):
    step = check_step(args)
    question = text_arg(args, "question")
    emit("ask_owner", step=step, question=question)
    write_ctl("asked", step)
    return ASKED


def tool_step_stuck(args):
    step = check_step(args)
    reason = text_arg(args, "reason")
    emit("step_stuck", step=step, reason=reason)
    write_ctl("reported", step)
    return RECORDED


HANDLERS = {"step_done": tool_step_done, "ask_owner": tool_ask_owner, "step_stuck": tool_step_stuck}


def reply(id_, result=None, error=None):
    msg = {"jsonrpc": "2.0", "id": id_}
    if error is not None:
        msg["error"] = error
    else:
        msg["result"] = result
    sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def handle_rpc(msg):
    if not isinstance(msg, dict):
        return
    method = msg.get("method")
    id_ = msg.get("id")
    if id_ is None:
        return  # notification: no reply
    params = msg.get("params") or {}
    if method == "initialize":
        reply(id_, {
            "protocolVersion": PROTOCOL,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "reporter", "version": "1"},
        })
    elif method == "ping":
        reply(id_, {})
    elif method == "tools/list":
        reply(id_, {"tools": TOOLS})
    elif method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {}
        try:
            if name not in HANDLERS or not isinstance(args, dict):
                raise ToolError(f"unknown tool {name}")
            out = HANDLERS[name](args)
            reply(id_, {"content": [{"type": "text", "text": out}]})
        except ToolError as e:
            reply(id_, {"content": [{"type": "text", "text": str(e)}], "isError": True})
    else:
        reply(id_, error={"code": -32601, "message": f"method not found: {method}"})


def cmd_mcp():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except ValueError:
            reply(None, error={"code": -32700, "message": "parse error"})
            continue
        handle_rpc(msg)


# --------------------------------------------------------------------- hooks

def read_input():
    try:
        v = json.loads(sys.stdin.read() or "{}")
    except ValueError:
        return {}
    return v if isinstance(v, dict) else {}


def hook_session_start(inp):
    emit(
        "session_start",
        session_id=inp.get("session_id", ""),
        transcript=inp.get("transcript_path", ""),
        source=inp.get("source", ""),
    )


def hook_prompt(inp):
    prompt = inp.get("prompt")
    prompt = prompt if isinstance(prompt, str) else ""
    stripped = prompt.strip()
    if stripped in NEXT_COMMANDS or prompt.startswith("<task-notification>"):
        emit("prompt", steering=False, answer=False)
    elif exists("asked"):
        remove_ctl("asked")
        emit("prompt", steering=False, answer=True, text=prompt[:ANSWER_MAX_CHARS])
    else:
        write_ctl("steering", "")
        emit("prompt", steering=True, answer=False)


def take_next():
    """Move next.json into session/step and kind; return its prompt, or None."""
    raw = read_ctl("next.json")
    if raw is None:
        return None
    try:
        nxt = json.loads(raw)
        step, kind, prompt = str(nxt["step"]), str(nxt["kind"]), str(nxt["prompt"])
    except (ValueError, KeyError, TypeError):
        remove_ctl("next.json")
        return None
    write_ctl("step", step)
    write_ctl("kind", kind)
    remove_ctl("reported")
    remove_ctl("next.json")
    emit("given", step=step)
    return prompt


def hook_stop(_inp):
    # stop_hook_active is ignored on purpose: it is true at the stop of a block-handed
    # turn, so the `nudged` file is the only loop guard.
    step = read_ctl("step")
    if not step:
        return
    reported = read_ctl("reported") == step
    if exists("steering") or read_ctl("asked") == step:
        emit("stop", reported=reported, nudged=False)
        return
    if reported:
        emit("stop", reported=True, nudged=False)
        if exists("hold"):
            return
        prompt = take_next()
        if prompt is not None:
            sys.stdout.write(json.dumps({"decision": "block", "reason": prompt}, ensure_ascii=False))
        return
    if read_ctl("nudged") == step:
        emit("stop", reported=False, nudged=True)
        return
    write_ctl("nudged", step)
    emit("stop", reported=False, nudged=False)
    reason = f"Report step {step} with step_done, ask_owner or step_stuck before you stop."
    sys.stdout.write(json.dumps({"decision": "block", "reason": reason}))


def hook_stop_failure(inp):
    rest = {k: v for k, v in inp.items() if k != "transcript_path"}
    raw = json.dumps(rest, ensure_ascii=False).encode("utf-8")[:ERROR_MAX_BYTES]
    emit("api_error", error=raw.decode("utf-8", errors="ignore"))


def cmd_hook(which):
    inp = read_input()
    {
        "session-start": hook_session_start,
        "prompt": hook_prompt,
        "stop": hook_stop,
        "stop-failure": hook_stop_failure,
    }[which](inp)


def cmd_next():
    remove_ctl("steering")
    prompt = take_next()
    if prompt is None:
        print(NOTHING_WAITING)
        return
    emit("handed_back")
    sys.stdout.write(prompt)


# ------------------------------------------------------------- slice / files

def cmd_slice(path, offset, max_bytes):
    out = sys.stdout.buffer
    nxt = offset
    try:
        f = open(path, "rb")
        size = os.fstat(f.fileno()).st_size
    except OSError:
        f, size = None, 0
    printed = 0
    if f is not None:
        with f:
            f.seek(offset)
            while True:
                line = f.readline(LINE_MAX_BYTES + 1)
                if not line:
                    break
                n = len(line)
                if len(line) > LINE_MAX_BYTES and not line.endswith(b"\n"):
                    complete = False
                    while True:
                        chunk = f.readline(1 << 20)
                        n += len(chunk)
                        if chunk.endswith(b"\n"):
                            complete = True
                            break
                        if not chunk:
                            break
                    if not complete:
                        break
                    body = encode({"type": "millhouse_note", "text": f"line of {n} bytes skipped"})
                elif not line.endswith(b"\n"):
                    break  # incomplete last line
                elif n > LINE_MAX_BYTES:
                    body = encode({"type": "millhouse_note", "text": f"line of {n} bytes skipped"})
                else:
                    body = line
                if printed and printed + len(body) > max_bytes:
                    break
                out.write(body)
                printed += len(body)
                nxt += n
    out.write(encode({"type": "millhouse_slice", "next": nxt, "size": size}))
    out.flush()


def cmd_files(d):
    try:
        names = sorted(os.listdir(d))
    except OSError:
        return
    for name in names:
        if name.endswith(".meta.json"):
            continue
        p = os.path.join(d, name)
        if os.path.isfile(p):
            print(f"{name} {os.path.getsize(p)}")


def main(argv):
    if not argv:
        sys.exit("usage: mh.py mcp | hook <event> | next | slice <path> <offset> <max_bytes> | files <dir>")
    cmd = argv[0]
    if cmd == "mcp":
        cmd_mcp()
    elif cmd == "hook" and len(argv) == 2:
        cmd_hook(argv[1])
    elif cmd == "next":
        cmd_next()
    elif cmd == "slice" and len(argv) == 4:
        cmd_slice(argv[1], int(argv[2]), int(argv[3]))
    elif cmd == "files" and len(argv) == 2:
        cmd_files(argv[1])
    else:
        sys.exit(f"unknown command: {' '.join(argv)}")


if __name__ == "__main__":
    main(sys.argv[1:])
