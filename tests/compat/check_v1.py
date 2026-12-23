"""TS Store의 SQLite v1 데이터를 실제 ai-server로 두 번 연다."""

import json
import sqlite3
import subprocess
import time
from contextlib import closing, contextmanager
from http.client import HTTPConnection
from pathlib import Path
from select import select
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
SERVER = HERE.parents[1] / "target/debug/ai-server"


def seed(home):
    repo = home / "repo"
    repo.mkdir()
    (repo / "package.json").write_text("{}")
    path = home / "tasks.sqlite"
    path.touch(mode=0o600)
    with closing(sqlite3.connect(path)) as db:
        db.executescript((HERE / "ts-v1.sql").read_text(encoding="utf8"))
        for table, column in [("projects", "data"), ("tasks", "snapshot")]:
            db.execute(f"UPDATE {table} SET {column}=json_set({column}, '$.root', ?)", (str(repo),))
        db.commit()
        assert db.execute("PRAGMA user_version").fetchone() == (1,)
        project = json.loads(db.execute("SELECT data FROM projects").fetchone()[0])
        done, queued = [json.loads(row[0]) for row in db.execute("SELECT data FROM tasks ORDER BY rowid")]
        assert (done["status"], queued["status"]) == ("resolved", "queued")
        return project, done, queued


@contextmanager
def server(home):
    env = dict(HOME=str(home), AINTERACTIVE_HOME=str(home), TMPDIR=str(home),
               PATH=str(home / "bin"), AINTERACTIVE_PORT="4811", AINTERACTIVE_WEB_PORT="4810")
    with subprocess.Popen([SERVER], cwd=home, env=env, stdout=subprocess.PIPE) as proc:
        try:
            # 두 포트 바인딩이 끝난 자식의 시작 메시지까지 기다린다.
            if not select([proc.stdout], [], [], 5)[0] or b"4811" not in proc.stdout.readline():
                raise RuntimeError("테스트 서버 시작 실패. 4810과 4811 포트를 확인하세요.")
            yield
        finally:
            proc.terminate()
            proc.wait(timeout=5)


def request(path, body=None, expected=200, **headers):
    internal = path.startswith("/internal/")
    if not internal:
        headers.update(Host="localhost:4810", Origin="http://localhost:4810")
    with closing(HTTPConnection("127.0.0.1", 4811 if internal else 4810, timeout=3)) as conn:
        if body is None:
            conn.request("GET", path, headers=headers)
        else:
            headers["Content-Type"] = "application/json"
            conn.request("POST", path, json.dumps(body).encode(), headers)
        response = conn.getresponse()
        data = json.loads(response.read())
        assert response.status == expected, (path, response.status, data)
        return data


def check(home):
    project, done, queued = seed(home)
    tools = home / "bin"
    tools.mkdir()
    codex = tools / "codex"
    codex.write_text("""#!/bin/sh
[ "$1 $2" = "queue --help" ] && exit 0
[ "$#" = 6 ] && [ "$1 $2" = "queue --thread" ] && [ "$4" = "--message" ] && [ -n "$5" ] && [ "$6" = "--resume" ] || exit 1
printf '%s\\n' "$3" >> "$HOME/deliveries"
""")
    codex.chmod(0o700)
    hc = tools / "hc"
    hc.write_text('#!/bin/sh\n[ "$1 $2" = "ls --json" ]\n')
    hc.chmod(0o700)
    log = home / "deliveries"
    annotations = f"/api/projects/{project['id']}/annotations"
    internal = f"/internal/tasks/{done['id']}"
    payload = {key: done[key] for key in ("id", "body", "target")}

    for status in ("dispatched", "uncertain"):
        with server(home):
            assert request("/api/projects") == [project]
            agents = request("/api/agents")
            assert isinstance(agents.get("agents"), list)
            assert all(not entry.get("available") for entry in agents["agents"])
            request(internal, expected=401)
            request(internal, expected=401, Authorization="Bearer " + "B" * 43)
            # TS에서 0으로 채운 32바이트를 base64url로 변환한 합성 인증값.
            assert request(internal, Authorization="Bearer " + "A" * 43) == {
                "project": project, "annotation": done, "attempt": 1,
            }
            request(annotations, payload, 403)
            csrf = {"X-CSRF-Token": request("/api/health")["csrf"]}
            assert request(annotations, payload, **csrf) == done
            request(annotations, dict(payload, body="다른 내용"), 409, **csrf)
            deadline = time.monotonic() + 3
            while not log.exists() and time.monotonic() < deadline:
                time.sleep(0.02)
            resolved, pending = request(annotations)
            assert resolved == done
            assert "workflowVersion" not in queued
            assert pending["id"] == queued["id"] and pending["status"] == status, pending
            assert "workflowVersion" not in pending
            assert pending.get("workflowVersion") == queued.get("workflowVersion")
            assert pending["events"][:1] == queued["events"]
            duplicate = {key: queued[key] for key in ("id", "body", "target")}
            assert request(annotations, duplicate, **csrf) == pending
            assert [e["status"] for e in pending["events"]] == (
                ["queued", "dispatched"] + (["uncertain"] if status == "uncertain" else [])
            )
        assert log.read_text().splitlines() == [project["threadId"]]
        with closing(sqlite3.connect(home / "tasks.sqlite")) as db:
            assert db.execute("SELECT status,attempt FROM tasks ORDER BY rowid").fetchall() == [
                ("resolved", 1), (status, 1),
            ]


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("검증을 위해 Python 최적화 옵션을 해제하세요.")
    if not SERVER.is_file():
        raise SystemExit(f"서버 바이너리가 필요합니다. {SERVER}")
    scratch = HERE / ".ainteractive"
    scratch.mkdir(mode=0o700, exist_ok=True)
    if scratch.is_symlink():
        raise SystemExit("임시 디렉터리에 심볼릭 링크를 사용할 수 없습니다.")
    with TemporaryDirectory(dir=scratch) as tmp:
        check(Path(tmp))
    print("통과 — TS v1 프로젝트·해결 핀·인증·중복 등록·재시작 후 재전달 방지")
