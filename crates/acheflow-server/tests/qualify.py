"""Loopback-only qualification of a built standalone server and SDK example."""
import json
import os
from pathlib import Path
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[3]
EXT = ROOT / "extensions"
PROFILES = {
    "Full Studio": ["live", "relay", "media", "moderation"],
    "Relay Server": ["relay", "media"],
    "Moderation Server": ["moderation"],
    "Custom": [],
}


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def exercise(api, work):
    package = work / "counter"
    package.mkdir()
    shutil.copy(EXT / "examples/counter/manifest.json", package)
    shutil.copy(EXT / "examples/counter/counter.wasm", package)
    archive = work / "counter.zip"
    subprocess.run([sys.executable, EXT / "package.py", package, "--output", archive],
                   check=True, stdout=subprocess.DEVNULL)
    prefix = "extensions/packages/"
    review = api(prefix + "stage", archive.read_bytes())
    assert review["id"] == "counter"
    for action in ("install", "allow"):
        api(prefix + action, {"digest": review["digest"], "expected_current": None})
    def create(kind):
        result = api("projects", {"action": "create", "type_id": kind, "name": "Example"})
        project = result["projects"][0]["project_id"]
        return api("projects", {"action": "open", "project_id": project})["workspace"]

    def activate(workspace):
        current = api("workspace")
        summary = current.get("summary")
        target = None if not summary else {"workspace_id": summary["id"], "project_id": summary["project_id"]}
        api("workspace/import", {"expected_project": target, "expected_revision": current["revision"],
                                 "workspace": workspace})

    def toggle(package, enabled):
        state = api("control/state")
        api("control/commands", {"request_id": f"{time.time_ns() // 1000000}:{time.monotonic_ns()}",
            "workspace_id": state["workspace_id"], "project_id": state["project_id"],
            "expected_revision": state["revision"],
            "action": {"type": "set_extension", "id": package, "enabled": enabled}})

    activate(create("acheflow:live"))
    toggle("sample", True)
    toggle("counter", True)
    board = create("counter:board")
    assert board["project"]["settings"] == {"title": "Project actions"}
    toggle("counter", False)
    toggle("sample", False)
    activate(board)
    toggle("sample", True)
    toggle("counter", True)

    def view():
        rows = api("access/contributions")["contributions"]
        return next(row for row in rows if row["definition"]["id"] == "counter:view")

    active = view()
    assert active["active"] and active["generation"] is not None
    panel = next(p for p in api("control/state")["panels"] if p["extension_id"] == "counter")
    assert panel["title"] == "Project actions" and panel["widgets"][0]["value"] == "7"
    try:
        toggle("sample", False)
    except RuntimeError as error:
        assert error.args[1] == 400 and b"stop dependent counter" in error.args[2]
    else:
        raise AssertionError("Running dependent lost its required package")
    assert view() == active
    toggle("counter", False)
    toggle("sample", False)
    assert not view()["active"]
    toggle("sample", True)
    toggle("counter", True)
    recovered = view()
    assert recovered["active"] and recovered["generation"] != active["generation"]

    empty = {"roles": [], "grants": [], "denials": []}
    membership = {**empty, "grants": ["counter:read"]}
    reader = {"name": "Reader", "server": empty, "projects": {board["project_id"]: membership}}
    try:
        api("access/users", reader)
    except RuntimeError as error:
        assert error.args[1] == 403
    else:
        raise AssertionError("Owner delegated an ungranted custom permission")
    api("access/roles", {"action": "owner_permission", "permission": "counter:read", "grant": True})
    user = api("access/users", reader)
    invitation = api(f"access/users/{user}/invitations", {})
    pair = api("access/pair", {"code": invitation["code"], "name": "Tablet"}, token="")
    assert pair["session"]["user"]["id"] == user and pair["token"]
    token = pair["token"]
    catalog = api("access/contributions", token=token)
    assert "counter:read" in catalog["effective_permissions"]
    try:
        api("access/users", token=token)
    except RuntimeError as error:
        assert error.args[1] == 403
    else:
        raise AssertionError("Reader could list users")
    device = pair["session"]["device"]["id"]
    api(f"access/devices/{device}", {"ceiling": {"only": []}, "exclusions": []}, method="PUT")
    assert "counter:read" not in api("access/contributions", token=token)["effective_permissions"]
    print("PASS package, project, dependency restart, membership and device limits")


def measure(name, selection, work):
    http, rtmp = port(), port()
    while http == rtmp:
        rtmp = port()
    expected = {"acheflow:" + item for item in selection}
    env = {k: v for k, v in os.environ.items()
           if not k.startswith("ACHEFLOW_") or k == "ACHEFLOW_FFMPEG"}
    env.update(ACHEFLOW_SERVICES=json.dumps(sorted(expected)), HOME=str(work))
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    headers = {"x-acheflow-request": "1", "x-acheflow-client": "native"}

    def api(path, data=None, *, method=None, token=None):
        mime = "application/zip" if isinstance(data, bytes) else "application/json"
        if data is not None and mime == "application/json":
            data = json.dumps(data).encode()
        auth = headers.copy()
        if token is not None:
            auth.pop("Authorization", None)
            if token:
                auth["Authorization"] = "Bearer " + token
        req = urllib.request.Request(f"http://127.0.0.1:{http}/api/{path}", data,
                                     {**auth, "Content-Type": mime}, method=method)
        try:
            with opener.open(req, timeout=30) as reply:
                return json.loads(reply.read() or b"null")
        except urllib.error.HTTPError as error:
            raise RuntimeError(path, error.code, error.read()[:250]) from None

    base = work / "extensions/sample"
    base.mkdir(parents=True)
    for filename in ("manifest.json", "sample.wasm"):
        shutil.copy(EXT / "sample" / filename, base)
    start = time.monotonic()
    process = subprocess.Popen([ROOT / "target/debug/acheflow-server",
        "--listen", "127.0.0.1", "--port", str(http), "--rtmp-listen", "127.0.0.1",
        "--rtmp-port", str(rtmp), "--config", work / "server.json"],
        env=env, cwd=work, stdout=subprocess.DEVNULL)
    try:
        while True:
            try:
                info = api("server/info")
                break
            except urllib.error.URLError:
                if process.poll() is not None or time.monotonic() - start > 20:
                    raise
                time.sleep(.02)
        elapsed = time.monotonic() - start
        assert info["process_id"] == process.pid
        assert {s["id"] for s in info["services"] if s["state"] == "ready"} == expected
        samples = []
        for _ in range(50):
            before = time.monotonic()
            api("server/info")
            samples.append(1000 * (time.monotonic() - before))
        rss = int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(process.pid)]))
        print(f"{name}: start {elapsed*1000:.0f} ms, median {statistics.median(samples):.2f} ms, "
              f"p95 {sorted(samples)[47]:.2f} ms, RSS {rss/1024:.1f} MiB", flush=True)
        if name == "Full Studio":
            key = json.loads((work / "server.access.json").read_text())["owner_key"]
            headers["Authorization"] = "Bearer " + key
            exercise(api, work)
    finally:
        process.terminate()
        process.wait(timeout=10)


if __name__ == "__main__":
    for profile, services in PROFILES.items():
        with tempfile.TemporaryDirectory() as directory:
            measure(profile, services, Path(directory))
