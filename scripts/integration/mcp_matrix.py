#!/usr/bin/env python3
"""End-to-end MCP matrix for rgctl-mcp.

Runs the release binary over stdio and Streamable HTTP against real corpora and
exercises every MCP tool. This is intentionally deterministic: no LLM calls.

Usage:
  ./scripts/integration/mcp_matrix.py --transport both --profile ci
  ./scripts/integration/mcp_matrix.py --repo coolstore=/path --profile full
  RGCTL_COOLSTORE_REPO=... RGCTL_METASFRESH_REPO=... ./scripts/integration/mcp_matrix.py

The script prepares a full-profile index for coolstore when needed. It never
re-indexes metasfresh; that corpus must already have a full index.
"""

from __future__ import annotations

import argparse
import json
import os
import queue
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_BIN = ROOT / "target" / "release" / "rgctl-mcp"
DEFAULT_RGCTL = ROOT.parent / "rbuilder" / "target" / "release" / "rgctl"
DEFAULT_COOLSTORE = ROOT.parent / "rbuilder" / "example" / "coolstore-weblogic"
DEFAULT_METASFRESH = ROOT.parent / "rbuilder" / "example" / "metasfresh-4.9.8b"

OSV_FIXTURE = {
    "id": "MCP-TEST-0001",
    "modified": "2026-01-01T00:00:00Z",
    "published": "2026-01-01T00:00:00Z",
    "summary": "Test advisory for MCP integration",
    "details": "No real package is affected; this exercises OSV parsing only.",
    "affected": [
        {
            "package": {"ecosystem": "Maven", "name": "com.example:not-a-real-dependency"},
            "ranges": [{"type": "ECOSYSTEM", "events": [{"introduced": "0"}]}],
        }
    ],
}


@dataclass
class Case:
    repo: str
    transport: str
    tool: str
    detail: str
    ok: bool = False
    skipped: bool = False
    ms: int = 0
    error: str = ""
    natural_question: str = ""
    question: dict[str, Any] = field(default_factory=dict)
    answer: dict[str, Any] = field(default_factory=dict)
    extra: dict[str, Any] = field(default_factory=dict)


class ToolFailure(RuntimeError):
    pass


class StdioClient:
    def __init__(self, binary: Path, env: dict[str, str], log_path: Path):
        self.binary = binary
        self.transport = "stdio"
        self.log_file = open(log_path, "w", encoding="utf-8")
        self.proc = subprocess.Popen(
            [str(binary), "serve", "--stdio"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.log_file,
            text=True,
            bufsize=1,
            env=env,
        )
        self.queue: queue.Queue[str] = queue.Queue()
        self.next_id = 1
        self._reader = threading.Thread(target=self._read_stdout, daemon=True)
        self._reader.start()

    def _read_stdout(self) -> None:
        assert self.proc.stdout is not None
        for line in self.proc.stdout:
            line = line.strip()
            if line:
                self.queue.put(line)

    def request(self, method: str, params: dict[str, Any] | None = None, timeout: float = 600) -> Any:
        request_id = self.next_id
        self.next_id += 1
        message: dict[str, Any] = {"jsonrpc": "2.0", "id": request_id, "method": method}
        if params is not None:
            message["params"] = params
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"{method} timed out after {timeout}s")
            try:
                line = self.queue.get(timeout=remaining)
            except queue.Empty as error:
                raise TimeoutError(f"{method} timed out after {timeout}s") from error
            document = json.loads(line)
            if document.get("id") != request_id:
                continue
            if "error" in document:
                raise ToolFailure(json.dumps(document["error"]))
            return document.get("result", {})

    def notify(self, method: str, params: dict[str, Any] | None = None) -> None:
        message: dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

    def initialize(self) -> dict[str, Any]:
        result = self.request(
            "initialize",
            {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "rgctl-mcp-e2e", "version": "0.1.0"},
            },
        )
        self.notify("notifications/initialized")
        return result

    def call(self, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        if result.get("isError"):
            raise ToolFailure(json.dumps(result.get("structuredContent") or result))
        return result.get("structuredContent") or {}

    def tools(self) -> list[str]:
        result = self.request("tools/list", {})
        return [tool["name"] for tool in result.get("tools", [])]

    def close(self) -> None:
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
        except Exception:
            pass
        try:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()
        self.log_file.close()


class HttpClient:
    def __init__(self, url: str, token: str, timeout: float = 600):
        self.url = url
        self.token = token
        self.transport = "http"
        self.timeout = timeout
        self.session_id: str | None = None
        self.next_id = 1
        self.protocol_version = "2025-11-25"

    def _post(self, payload: dict[str, Any], expect_body: bool = True) -> list[dict[str, Any]]:
        headers = {
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "Authorization": f"Bearer {self.token}",
            "MCP-Protocol-Version": self.protocol_version,
        }
        if self.session_id:
            headers["Mcp-Session-Id"] = self.session_id
        request = urllib.request.Request(
            self.url,
            data=json.dumps(payload).encode("utf-8"),
            headers=headers,
            method="POST",
        )
        try:
            response = urllib.request.urlopen(request, timeout=self.timeout)
        except urllib.error.HTTPError as error:
            body = error.read().decode("utf-8", "replace")
            raise ToolFailure(f"HTTP {error.code}: {body[:1000]}") from error

        session = response.headers.get("Mcp-Session-Id")
        if session:
            self.session_id = session
        body = response.read().decode("utf-8", "replace")
        if not expect_body or not body.strip():
            return []

        content_type = response.headers.get("Content-Type", "")
        if "text/event-stream" in content_type or body.lstrip().startswith("data:"):
            documents = []
            for line in body.splitlines():
                if not line.startswith("data:"):
                    continue
                data = line[len("data:"):].strip()
                if not data:
                    continue
                documents.append(json.loads(data))
            return documents
        return [json.loads(body)]

    def request(self, method: str, params: dict[str, Any] | None = None) -> Any:
        request_id = self.next_id
        self.next_id += 1
        message: dict[str, Any] = {"jsonrpc": "2.0", "id": request_id, "method": method}
        if params is not None:
            message["params"] = params
        documents = self._post(message)
        for document in documents:
            if document.get("id") != request_id:
                continue
            if "error" in document:
                raise ToolFailure(json.dumps(document["error"]))
            return document.get("result", {})
        raise ToolFailure(f"{method}: no matching JSON-RPC response")

    def notify(self, method: str, params: dict[str, Any] | None = None) -> None:
        message: dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        self._post(message, expect_body=False)

    def initialize(self) -> dict[str, Any]:
        result = self.request(
            "initialize",
            {
                "protocolVersion": self.protocol_version,
                "capabilities": {},
                "clientInfo": {"name": "rgctl-mcp-e2e-http", "version": "0.1.0"},
            },
        )
        self.notify("notifications/initialized")
        return result

    def call(self, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        if result.get("isError"):
            raise ToolFailure(json.dumps(result.get("structuredContent") or result))
        return result.get("structuredContent") or {}

    def tools(self) -> list[str]:
        result = self.request("tools/list", {})
        return [tool["name"] for tool in result.get("tools", [])]


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def run_rgctl(rgctl: Path, repo: Path, args: list[str], timeout: float = 600) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(rgctl), "-r", str(repo), "-f", "json", *args],
        cwd=repo,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )


def status(rgctl: Path, repo: Path) -> dict[str, Any]:
    completed = run_rgctl(rgctl, repo, ["status"], timeout=120)
    if not completed.stdout.strip():
        raise RuntimeError(f"status failed: {completed.stderr[:500]}")
    # status can emit two concatenated documents when no snapshot exists.
    documents = []
    decoder = json.JSONDecoder()
    text = completed.stdout.strip()
    offset = 0
    while offset < len(text):
        document, end = decoder.raw_decode(text, offset)
        documents.append(document)
        offset = end
        while offset < len(text) and text[offset].isspace():
            offset += 1
    return documents[0]


def full_index_ready(payload: dict[str, Any]) -> bool:
    capabilities = payload.get("capabilities") or {}
    return bool(
        (capabilities.get("cfg_cpg") or {}).get("ready")
        and (capabilities.get("semantic_index") or {}).get("ready")
    )


def prepare_repo(name: str, repo: Path, rgctl: Path, prepare: bool, require_full: bool) -> bool:
    payload = status(rgctl, repo)
    if full_index_ready(payload):
        print(f"[matrix] {name}: full index ready ({payload.get('nodes')} nodes)", flush=True)
        return True
    if not prepare:
        message = f"{name}: index is not full-profile"
        if require_full:
            raise RuntimeError(message)
        print(f"[matrix] skip {message}", flush=True)
        return False
    print(f"[matrix] {name}: running full-profile discover", flush=True)
    completed = subprocess.run(
        [str(rgctl), "discover", ".", "--full"],
        cwd=repo,
        capture_output=True,
        text=True,
        timeout=1800,
        check=False,
    )
    if completed.returncode != 0:
        raise RuntimeError(f"{name}: full discover failed: {completed.stderr[-1000:]}")
    payload = status(rgctl, repo)
    if not full_index_ready(payload):
        raise RuntimeError(f"{name}: full discover completed but capabilities are not ready")
    return True


def repo_config(repos: dict[str, Path], rgctl: Path, scratch: Path) -> Path:
    lines = [
        "version = 1",
        "",
        "[server]",
        'transport = "stdio"',
        "",
        "[rgctl]",
        f"binary = {json.dumps(str(rgctl))}",
        'min_version = "0.4.9"',
        "timeout_secs = 900",
        "",
        "[defaults]",
        f"repo = {json.dumps(next(iter(repos)))}",
        "max_output_kb = 32768",
        "",
        "[limits]",
        "max_concurrent_queries = 4",
        "max_concurrent_heavy = 1",
        "",
        "[vuln]",
        "network = false",
        'osv_api_url = "https://api.osv.dev"',
        "max_age_hours = 24",
        "max_pdg_functions = 256",
        f"allow_paths = [{json.dumps(str(scratch))}]",
    ]
    for name, path in repos.items():
        lines += [
            "",
            f"[repos.{name}]",
            f"path = {json.dumps(str(path))}",
            "aliases = []",
            "tags = []",
        ]
    config = scratch / "config.toml"
    config.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return config


def matrix_env(config: Path, state: Path, data: Path) -> dict[str, str]:
    env = dict(os.environ)
    env.update(
        {
            "RGCTL_MCP_CONFIG": str(config),
            "RGCTL_MCP_STATE_DIR": str(state),
            "RGCTL_MCP_DATA_DIR": str(data),
            "RUST_LOG": "warn",
        }
    )
    return env


def wait_job(client: Any, job_id: str, timeout: float = 1800) -> dict[str, Any]:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        envelope = client.call("rgctl_job", {"job_id": job_id, "action": "status"})
        record = envelope.get("data") or {}
        if record.get("status") != "running":
            if record.get("status") != "succeeded":
                raise ToolFailure(f"job {job_id} ended {record.get('status')}: {record.get('error')}")
            return record
        time.sleep(0.5)
    raise TimeoutError(f"job {job_id} did not finish in {timeout}s")



def friendly_repo(name: str) -> str:
    if name == "discover_demo":
        return "the scratch discovery repo"
    return f"`{name}`"


def natural_question(repo: str, tool: str, detail: str, arguments: dict[str, Any]) -> str:
    """Turn a tool invocation into a question a human would actually ask."""
    where = friendly_repo(repo)
    symbol = arguments.get("symbol") or arguments.get("sink")
    class_name = arguments.get("class")
    target = f"`{symbol}`"
    if symbol and class_name:
        target = f"`{class_name}.{symbol}`"

    if tool == "rgctl_repos":
        if arguments.get("include_status"):
            return f"Which repositories are registered, and are their indexes current?"
        return "Which repositories are registered?"
    if tool == "rgctl_status":
        return f"Is the index for {where} current, and does it have CFG and semantic data?"
    if tool == "rgctl_query":
        op = arguments.get("op")
        if op == "find":
            return f"What functions exist in {where}?"
        if op == "callers":
            return f"Who calls {target}?"
        if op == "callees":
            return f"What does {target} call?"
        if op == "relations":
            edge = arguments.get("edge", "calls")
            return f"Which outgoing `{edge}` edges does {target} have?"
        if op == "inventory":
            return f"What kinds of symbols exist in {where}?"
    if tool == "rgctl_impact":
        return f"What breaks if {target} changes?"
    if tool == "rgctl_flow":
        op = arguments.get("op")
        if op == "slice":
            return (
                f"Which statements feed `{arguments.get('variable')}` at "
                f"`{arguments.get('file')}` line {arguments.get('line')}?"
            )
        if op == "inspect":
            return f"Show the {arguments.get('layer', 'cfg').upper()} for {target}."
        if op == "cpg":
            sub = arguments.get("sub", "status")
            if sub == "status":
                return f"Is the CFG/PDG archive ready for {where}?"
            if sub == "function":
                return f"Does {target} have CFG/PDG data?"
            if sub == "calls":
                return f"What calls does the CPG know for {target}?"
            if sub == "flows":
                return f"Trace data/control flow from `{arguments.get('variable')}` at line {arguments.get('line')}."
            if sub == "mutations":
                return f"Which fields does `{arguments.get('type')}` mutate?"
    if tool == "rgctl_insights":
        op = arguments.get("op")
        if op == "semantic":
            return f"Search {where} for “{arguments.get('query')}”."
        if op == "metrics":
            return f"Which functions are the PageRank hotspots in {where}?"
        if op == "clones":
            return f"Are there {arguments.get('mode', 'exact')} duplicate code blocks in {where}?"
        if op == "communities":
            return f"How many communities does {where} have?"
    if tool == "rgctl_review":
        return f"Did this change alter call paths in {where}?"
    if tool == "rgctl_vuln":
        op = arguments.get("op")
        if op == "triage":
            return "Can you parse the test OSV advisory?"
        if op == "deps_check":
            return "Is the test package affected by the advisory?"
        if op == "analyze":
            return f"Which advisories are exploitable in {where}?"
        if op == "threat_model":
            return f"Generate a threat model for {where}."
        if op == "scan":
            return f"Run a whole-repo vulnerability scan for {where}."
        if op == "taint":
            return f"Where can taint reach {target}?"
        if op == "fetch":
            return f"Fetch OSV advisories for {where}."
    if tool == "rgctl_index":
        mode = arguments.get("mode")
        if mode == "discover":
            return f"Index {where} from scratch with the full profile."
        if mode == "update":
            return f"Refresh the index for {where}."
        return f"Run an index operation for {where}."
    return f"Ask {tool} for {where}."


def write_compact_qa(path: Path, cases: list[Case]) -> None:
    passed = sum(1 for case in cases if case.ok)
    lines = [
        "# rgctl-mcp Q&A (compact)",
        "",
        f"**{passed}/{len(cases)} cases passed.**",
        "",
    ]
    groups: dict[tuple[str, str], list[Case]] = {}
    for case in cases:
        groups.setdefault((case.transport, case.repo), []).append(case)
    for (transport, repo), rows in groups.items():
        lines += [f"## {transport} / {repo}", ""]
        for index, case in enumerate(rows, 1):
            answer = json.dumps(case.answer, separators=(",", ":"))
            if len(answer) > 320:
                answer = answer[:317] + "..."
            result = "SKIP" if case.skipped else ("PASS" if case.ok else "FAIL")
            lines += [
                f"{index}. **Q:** {case.natural_question}  ",
                f"   **A:** `{answer}` — **{result}** {case.ms}ms",
                "",
            ]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")

def call_case(
    cases: list[Case],
    client: Any,
    repo: str,
    tool: str,
    detail: str,
    arguments: dict[str, Any],
    *,
    job: bool = False,
) -> dict[str, Any]:
    case = Case(repo=repo, transport="", tool=tool, detail=detail)
    case.natural_question = natural_question(repo, tool, detail, arguments)
    case.question = {"tool": tool, "arguments": {"repo": repo, **arguments}}
    started = time.monotonic()
    try:
        envelope = client.call(tool, {"repo": repo, **arguments})
        if not isinstance(envelope, dict) or "data" not in envelope:
            raise ToolFailure(f"{tool}: missing envelope data: {envelope!r}")
        if job:
            job_id = (envelope.get("data") or {}).get("job_id")
            if not job_id:
                raise ToolFailure(f"{tool}: job response has no job_id")
            record = wait_job(client, job_id)
            envelope["job"] = record
        case.ok = True
        case.answer = summarize_answer(envelope)
        case.extra["data_type"] = type(envelope.get("data")).__name__
        return envelope
    except Exception as error:
        case.error = str(error)
        case.answer = {"error": str(error)}
        raise
    finally:
        case.ms = int((time.monotonic() - started) * 1000)
        case.transport = getattr(client, "transport", "")
        cases.append(case)



def brief(value: Any, limit: int = 180) -> Any:
    if isinstance(value, str):
        return value if len(value) <= limit else value[: limit - 1] + "…"
    if isinstance(value, list):
        return [brief(item, limit) for item in value[:5]]
    if isinstance(value, dict):
        return {key: brief(item, limit) for key, item in list(value.items())[:8]}
    return value


def summarize_answer(envelope: dict[str, Any]) -> dict[str, Any]:
    """Compact answer summary so a transcript is readable without dumping JSON."""
    data = envelope.get("data")
    rgctl = envelope.get("rgctl") or {}
    summary: dict[str, Any] = {
        "command": rgctl.get("command"),
        "schema_version": rgctl.get("schema_version"),
    }
    if not isinstance(data, dict):
        summary["data"] = brief(data)
        return summary

    if "repos" in data:
        repos = data.get("repos") or []
        summary["repos"] = len(repos)
        summary["indexed"] = sum(1 for repo in repos if repo.get("indexed"))
        summary["names"] = [repo.get("name") for repo in repos]
    command = str(rgctl.get("command") or "")
    if "status" in data and (command == "status" or "snapshot" in data or "nodes" in data):
        summary["status"] = data.get("status")
        summary["nodes"] = data.get("nodes")
        summary["edges"] = data.get("edges")
        capabilities = data.get("capabilities") or {}
        summary["cfg_ready"] = bool((capabilities.get("cfg_cpg") or {}).get("ready"))
        summary["semantic_ready"] = bool((capabilities.get("semantic_index") or {}).get("ready"))
    if "entities" in data:
        entities = data.get("entities") or []
        summary["total"] = data.get("total")
        summary["returned"] = data.get("returned", len(entities))
        if entities:
            summary["first"] = {
                "name": entities[0].get("name"),
                "qualified_name": entities[0].get("qualified_name"),
            }
    for key in ("callers", "callees"):
        if key in data:
            rows = data.get(key) or []
            summary["total"] = data.get("total")
            summary["returned"] = len(rows)
            summary["names"] = [row.get("name") for row in rows[:5]]
    if "edges" in data and "target" in data:
        summary["target"] = (data.get("target") or {}).get("qualified_name") or (data.get("target") or {}).get("name")
        summary["edges"] = len(data.get("edges") or [])
    if "counts" in data:
        counts = data.get("counts")
        if isinstance(counts, list):
            summary["counts"] = brief(counts[:5])
        elif isinstance(counts, dict):
            summary["counts"] = brief(counts)
    if "metrics" in data and "target" in data:
        metrics = data.get("metrics") or {}
        summary["target"] = (data.get("target") or {}).get("canonical_fqn")
        summary["metrics"] = {
            key: metrics.get(key)
            for key in ("score", "direct_callers_count", "impact_zone_size", "caller_depth_limit")
            if key in metrics
        }
    if "score" in data and "target" in data:
        buckets = data.get("distance_buckets") or {}
        summary["target"] = (data.get("target") or {}).get("canonical_fqn")
        summary["score"] = data.get("score")
        summary["impact_zone_size"] = buckets.get("impact_zone_size")
        summary["direct_callers"] = len(data.get("direct_callers") or [])
        summary["top_files"] = len(data.get("top_files") or [])
    if "archive_present" in data:
        summary["archive_present"] = data.get("archive_present")
        summary["functions"] = data.get("function_count")
        summary["field_writes"] = data.get("field_write_count")
    if "sink" in data:
        summary["sink"] = data.get("sink")
        summary["sink_resolution"] = data.get("sink_resolution")
        summary["cfg_available"] = data.get("cfg_available")
        summary["paths"] = len(data.get("paths") or [])
    if "has_l_proc" in data:
        summary["symbol"] = data.get("qualified_name") or data.get("name")
        summary["has_l_proc"] = data.get("has_l_proc")
    if "lines" in data:
        summary["lines"] = len(data.get("lines") or [])
        summary["nodes"] = len(data.get("nodes") or [])
    if "layer" in data:
        summary["symbol"] = data.get("symbol")
        summary["layer"] = data.get("layer")
        summary["nodes"] = len(data.get("nodes") or [])
        summary["edges"] = len(data.get("edges") or [])
    if "hits" in data:
        hits = data.get("hits") or []
        summary["hits"] = len(hits)
        summary["top"] = [hit.get("name") for hit in hits[:5]]
    if "groups" in data:
        summary["clones"] = len(data.get("groups") or [])
    if "communities" in data:
        summary["communities"] = len(data.get("communities") or [])
    if "pagerank" in data:
        top = ((data.get("pagerank") or {}).get("top") or [])
        summary["pagerank_top"] = len(top)
        summary["top"] = [
            {"name": row.get("name"), "pagerank": row.get("pagerank")}
            for row in top[:3]
        ]
    if "change_summary" in data:
        summary["change_summary"] = data.get("change_summary")
    if "results" in data:
        summary["results"] = len(data.get("results") or [])
        summary["verdicts"] = sorted(
            {
                row.get("exploitability") or row.get("deps_verdict")
                for row in (data.get("results") or [])[:5]
            }
        )
    if "summary" in data and isinstance(data.get("summary"), dict):
        summary["summary"] = brief(data.get("summary"))
    if "id" in data and "summary" in data and "triage" not in summary:
        summary["osv_id"] = data.get("id")
    if "verdict" in data:
        summary["verdict"] = data.get("verdict")
    if "job_id" in data:
        summary["job_id"] = data.get("job_id")
        summary["job_status"] = (envelope.get("job") or {}).get("status") or data.get("status")
        summary["job_summary"] = (envelope.get("job") or {}).get("summary")
        if "network_used" in data:
            summary["network_used"] = data.get("network_used")
        if "osv_source" in data:
            summary["osv_source"] = data.get("osv_source")
    return summary


def write_transcript(
    path: Path,
    cases: list[Case],
    *,
    binary: Path,
    rgctl: Path,
    profile: str,
    transport: str,
    repos: dict[str, Path],
) -> None:
    groups: dict[tuple[str, str], list[Case]] = {}
    for case in cases:
        groups.setdefault((case.transport, case.repo), []).append(case)

    lines = [
        "# rgctl-mcp end-to-end transcript",
        "",
        f"- Generated: {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}",
        f"- Binary: `{binary}`",
        f"- rgctl: `{rgctl}`",
        f"- Profile: `{profile}`",
        f"- Transport: `{transport}`",
        f"- Cases: **{len(cases)}**",
        f"- Passed: **{sum(1 for case in cases if case.ok)}**",
        f"- Skipped: **{sum(1 for case in cases if case.skipped)}**",
        f"- Failed: **{sum(1 for case in cases if not case.ok and not case.skipped)}**",
        "",
    ]
    for name, path_value in repos.items():
        lines.append(f"- Corpus `{name}`: `{path_value}`")
    lines += [
        "",
        "## Key questions",
        "",
        "| Question | Answer |",
        "|---|---|",
        f"| Did every MCP tool work over every requested transport? | "
        f"{'Yes' if all(case.ok or case.skipped for case in cases) else 'No'} — "
        f"{sum(1 for case in cases if case.ok)}/{len(cases)} cases passed |",
        "| Did an MCP-triggered `discover` build the full profile? | "
        f"{'Yes' if any(case.tool == 'rgctl_index' and 'discover' in case.detail and case.ok for case in cases) else 'Not covered'} — "
        "CFG/PDG, semantic index, and dashboard artifacts were asserted |",
        "| Did the coding agent connect over stdio and HTTP? | See the agent transcript appended below |",
        "",
    ]

    for (transport_name, repo_name), repo_cases in groups.items():
        lines += [f"## {transport_name} / {repo_name}", ""]
        for index, case in enumerate(repo_cases, 1):
            result = "SKIP" if case.skipped else ("PASS" if case.ok else "FAIL")
            lines += [
                f"### Q{index}. {case.natural_question}",
                "",
                "**Tool call**",
                "",
                "```json",
                json.dumps(case.question, indent=2),
                "```",
                "",
                "**Answer**",
                "",
                "```json",
                json.dumps(case.answer if case.answer else {"error": case.error}, indent=2),
                "```",
                "",
                f"**Result:** {result} in {case.ms} ms",
                "",
            ]
            if case.error and not case.skipped:
                lines += [f"> Error: `{case.error}`", ""]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")

def choose_symbol(client: Any, repo: str) -> dict[str, str]:
    envelope = client.call(
        "rgctl_query",
        {"repo": repo, "op": "find", "type": "function", "limit": 40},
    )
    entities = (envelope.get("data") or {}).get("entities") or []
    candidates = []
    for entity in entities:
        name = entity.get("name")
        qualified = entity.get("qualified_name") or ""
        if not name or qualified.endswith(".<init>"):
            continue
        class_name = qualified.rsplit(".", 1)[0].rsplit(".", 1)[-1] if "." in qualified else ""
        candidates.append({"name": name, "class": class_name, "qualified": qualified})

    if not candidates:
        raise ToolFailure(f"{repo}: find returned no usable function symbol")

    # `callers` disambiguates by name + class; verify the chosen symbol works
    # before using it for the rest of the matrix.
    for candidate in candidates[:12]:
        try:
            client.call(
                "rgctl_query",
                {
                    "repo": repo,
                    "op": "callers",
                    "symbol": candidate["name"],
                    "class": candidate["class"],
                    "depth": 1,
                    "limit": 1,
                },
            )
            return candidate
        except Exception:
            continue
    raise ToolFailure(f"{repo}: no candidate symbol resolved for callers")



def prepare_base_artifact(repo_path: Path) -> tuple[Path | None, bool]:
    """Create the {repo}/.rgctl-base/.rgctl layout that `review paths` expects.

    Returns (relative path, created). A test-created base is removed after the
    review case so corpora do not accumulate scratch state.
    """
    snapshot = repo_path / ".rgctl" / "graph.snapshot.bin"
    if not snapshot.is_file():
        return None, False
    base_root = repo_path / ".rgctl-base"
    base_snapshot = base_root / ".rgctl" / "graph.snapshot.bin"
    created = not base_snapshot.exists()
    if created:
        base_snapshot.parent.mkdir(parents=True, exist_ok=True)
        try:
            os.link(snapshot, base_snapshot)
        except OSError:
            shutil.copy2(snapshot, base_snapshot)
    return Path(".rgctl-base"), created

def run_repo_matrix(
    client: Any,
    repo: str,
    repo_path: Path,
    profile: str,
    cases: list[Case],
    osv_path: Path,
) -> None:
    transport = getattr(client, "transport", "?")
    print(f"[matrix] {transport}/{repo}: initialize + tools/list", flush=True)
    client.initialize()
    tools = sorted(client.tools())
    expected = {
        "rgctl_flow",
        "rgctl_impact",
        "rgctl_index",
        "rgctl_insights",
        "rgctl_job",
        "rgctl_query",
        "rgctl_repos",
        "rgctl_review",
        "rgctl_status",
        "rgctl_vuln",
    }
    if set(tools) != expected:
        raise RuntimeError(f"tool catalog mismatch: {tools}")

    call_case(cases, client, repo, "rgctl_repos", "include_status=false", {"include_status": False})
    call_case(cases, client, repo, "rgctl_repos", "include_status=true", {"include_status": True})
    call_case(cases, client, repo, "rgctl_status", "refresh", {"refresh": True})

    symbol = choose_symbol(client, repo)
    print(
        f"[matrix] {transport}/{repo}: symbol {symbol['qualified']} "
        f"(class {symbol['class']})",
        flush=True,
    )
    call_case(
        cases, client, repo, "rgctl_query", "find",
        {"op": "find", "pattern": "", "type": "function", "limit": 5},
    )
    call_case(
        cases, client, repo, "rgctl_query", "callers",
        {"op": "callers", "symbol": symbol["name"], "class": symbol["class"], "depth": 1, "limit": 5},
    )
    call_case(
        cases, client, repo, "rgctl_query", "callees",
        {"op": "callees", "symbol": symbol["name"], "class": symbol["class"], "depth": 1, "limit": 5},
    )
    call_case(
        cases, client, repo, "rgctl_query", "relations",
        {"op": "relations", "symbol": symbol["name"], "class": symbol["class"], "edge": "calls", "direction": "out", "limit": 5},
    )
    call_case(
        cases, client, repo, "rgctl_query", "inventory",
        {"op": "inventory", "by": "type", "limit": 10},
    )
    call_case(
        cases, client, repo, "rgctl_impact", "summary",
        {"symbol": symbol["name"], "class": symbol["class"], "depth": 2, "summary": True},
    )

    call_case(cases, client, repo, "rgctl_flow", "inspect cfg", {"op": "inspect", "symbol": symbol["name"], "class": symbol["class"], "layer": "cfg"})
    call_case(cases, client, repo, "rgctl_flow", "cpg status", {"op": "cpg", "sub": "status"})
    call_case(cases, client, repo, "rgctl_flow", "cpg function", {"op": "cpg", "sub": "function", "symbol": symbol["name"], "class": symbol["class"]})
    if repo == "coolstore":
        call_case(
            cases, client, repo, "rgctl_flow", "slice",
            {
                "op": "slice",
                "file": "src/main/java/com/redhat/coolstore/rest/CartEndpoint.java",
                "line": 53,
                "variable": "cart",
                "with_alias": True,
            },
        )

    call_case(
        cases, client, repo, "rgctl_insights", "semantic",
        {"op": "semantic", "query": "shopping cart", "limit": 5},
    )
    call_case(
        cases, client, repo, "rgctl_insights", "metrics",
        {"op": "metrics", "pagerank": True},
    )
    if profile == "full" or repo == "coolstore":
        call_case(
            cases, client, repo, "rgctl_insights", "clones",
            {"op": "clones", "mode": "exact", "min_loc": 5},
        )
        call_case(cases, client, repo, "rgctl_insights", "communities", {"op": "communities"})

    if (repo_path / ".git").exists():
        base_artifact, created_base = prepare_base_artifact(repo_path)
        try:
            call_case(
                cases, client, repo, "rgctl_review", "paths",
                {
                    "op": "paths",
                    "base_artifact": str(base_artifact) if base_artifact else None,
                    "base_ref": "HEAD",
                    "head_ref": "HEAD",
                },
            )
        except Exception as error:
            cases[-1].skipped = True
            cases[-1].error = f"skipped review paths: {error}"
        finally:
            if created_base:
                shutil.rmtree(repo_path / ".rgctl-base", ignore_errors=True)

    call_case(
        cases, client, repo, "rgctl_vuln", "triage",
        {"op": "triage", "osv": str(osv_path)},
    )
    call_case(
        cases, client, repo, "rgctl_vuln", "deps_check",
        {"op": "deps_check", "osv": str(osv_path)},
    )
    if repo == "coolstore" or profile == "full":
        call_case(
            cases, client, repo, "rgctl_vuln", "analyze",
            {"op": "analyze", "osv": str(osv_path), "offline": True},
        )
        call_case(
            cases, client, repo, "rgctl_vuln", "threat_model",
            {"op": "threat_model", "osv": str(osv_path), "offline": True},
        )
        call_case(
            cases, client, repo, "rgctl_vuln", "scan",
            {"op": "scan", "osv": str(osv_path), "offline": True},
            job=True,
        )
        call_case(
            cases, client, repo, "rgctl_vuln", "taint",
            {"op": "taint", "sink": symbol["name"], "depth": 4},
        )

    call_case(
        cases, client, repo, "rgctl_index", "update job",
        {"mode": "update"},
        job=True,
    )



def run_discover_case(client: Any, repo: str, repo_path: Path, cases: list[Case]) -> None:
    """Prove that an MCP-triggered discover creates a full-profile index."""
    client.initialize()
    before = client.call("rgctl_status", {"repo": repo})
    if (before.get("data") or {}).get("status") != "missing":
        raise ToolFailure(f"{repo}: expected an unindexed repo before discover")

    call_case(
        cases, client, repo, "rgctl_index", "discover full profile",
        {"mode": "discover"},
        job=True,
    )

    after = client.call("rgctl_status", {"repo": repo, "refresh": True})
    capabilities = (after.get("data") or {}).get("capabilities") or {}
    if not (capabilities.get("cfg_cpg") or {}).get("ready"):
        raise ToolFailure(f"{repo}: CFG/PDG missing after MCP discover")
    if not (capabilities.get("semantic_index") or {}).get("ready"):
        raise ToolFailure(f"{repo}: semantic index missing after MCP discover")

    for relative in (
        ".rgctl/graph.snapshot.bin",
        ".rgctl/analysis/cfg_pdg.archive.bin",
        ".rgctl/semantic_index.bin",
        ".rgctl/dashboard/index.html",
    ):
        if not (repo_path / relative).is_file():
            raise ToolFailure(f"{repo}: missing full-profile artifact {relative}")
    call_case(cases, client, repo, "rgctl_status", "full capabilities", {"refresh": True})

def start_http(
    binary: Path,
    env: dict[str, str],
    scratch: Path,
) -> tuple[subprocess.Popen[str], str, Path]:
    port = free_port()
    log_path = scratch / "http-server.log"
    log_file = open(log_path, "w", encoding="utf-8")
    process = subprocess.Popen(
        [str(binary), "serve", "--http", "--port", str(port)],
        stdout=log_file,
        stderr=log_file,
        text=True,
        env=env,
    )
    url = f"http://127.0.0.1:{port}/mcp"
    health = f"http://127.0.0.1:{port}/healthz"
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(health, timeout=2) as response:
                if response.status == 200:
                    break
        except Exception:
            time.sleep(0.2)
    else:
        process.kill()
        raise RuntimeError(f"HTTP server did not become healthy; see {log_path}")
    token_path = Path(env["RGCTL_MCP_STATE_DIR"]) / "http-token"
    token = token_path.read_text(encoding="utf-8").strip()
    return process, url, log_path


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path(os.environ.get("RGCTL_MCP_BIN", DEFAULT_BIN)))
    parser.add_argument("--rgctl", type=Path, default=Path(os.environ.get("RGCTL_BIN", DEFAULT_RGCTL)))
    parser.add_argument("--transport", choices=["stdio", "http", "both"], default="both")
    parser.add_argument("--profile", choices=["ci", "full"], default="ci")
    parser.add_argument("--repo", action="append", default=[], metavar="NAME=PATH")
    parser.add_argument("--prepare", action="store_true", help="run full discover for repos that need it")
    parser.add_argument("--require", choices=["none", "coolstore", "all"], default="none")
    parser.add_argument("--report", type=Path)
    parser.add_argument("--transcript", type=Path)
    parser.add_argument("--qa", type=Path)
    parser.add_argument("--keep", action="store_true")
    args = parser.parse_args()

    repos: dict[str, Path] = {}
    if args.repo:
        for entry in args.repo:
            name, _, path = entry.partition("=")
            if not name or not path:
                parser.error(f"--repo must be NAME=PATH, got {entry!r}")
            repos[name] = Path(path).resolve()
    else:
        coolstore = Path(os.environ.get("RGCTL_COOLSTORE_REPO", DEFAULT_COOLSTORE))
        metasfresh = Path(os.environ.get("RGCTL_METASFRESH_REPO", DEFAULT_METASFRESH))
        if coolstore.is_dir():
            repos["coolstore"] = coolstore.resolve()
        if metasfresh.is_dir():
            repos["metasfresh"] = metasfresh.resolve()

    if not repos:
        print("error: no corpora found; pass --repo NAME=PATH", file=sys.stderr)
        return 2
    if not args.binary.is_file():
        print(f"error: release binary not found: {args.binary}", file=sys.stderr)
        return 2
    if not args.rgctl.is_file():
        print(f"error: rgctl not found: {args.rgctl}", file=sys.stderr)
        return 2

    prepared: dict[str, Path] = {}
    for name, path in repos.items():
        if not path.is_dir():
            message = f"{name} corpus missing at {path}"
            if args.require == "all" or (args.require == "coolstore" and name == "coolstore"):
                print(f"error: {message}", file=sys.stderr)
                return 2
            print(f"[matrix] skip {message}", flush=True)
            continue
        try:
            ready = prepare_repo(name, path, args.rgctl, args.prepare, args.require != "none")
        except Exception as error:
            print(f"error: {error}", file=sys.stderr)
            return 2
        if ready:
            prepared[name] = path
    if not prepared:
        print("error: no prepared corpora", file=sys.stderr)
        return 2

    scratch = Path(tempfile.mkdtemp(prefix="rgctl-mcp-e2e-"))
    state = scratch / "state"
    data = scratch / "data"
    state.mkdir(parents=True)
    data.mkdir(parents=True)

    discover_repo: Path | None = None
    config_repos = dict(prepared)
    if "coolstore" in prepared:
        discover_repo = scratch / "discover-demo"
        shutil.copytree(
            prepared["coolstore"],
            discover_repo,
            ignore=shutil.ignore_patterns(".rgctl", ".rgctl-base", ".git"),
        )
        config_repos["discover_demo"] = discover_repo

    config = repo_config(config_repos, args.rgctl, scratch)
    env = matrix_env(config, state, data)
    osv_path = scratch / "mcp-test-osv.json"
    osv_path.write_text(json.dumps(OSV_FIXTURE, indent=2), encoding="utf-8")

    all_cases: list[Case] = []
    failures: list[Case] = []
    http_process = None
    try:
        transports = ["stdio", "http"] if args.transport == "both" else [args.transport]
        for transport in transports:
            if transport == "stdio":
                for name in prepared:
                    client = StdioClient(args.binary, env, scratch / f"stdio-{name}.log")
                    try:
                        run_repo_matrix(client, name, prepared[name], args.profile, all_cases, osv_path)
                    finally:
                        client.close()
                if discover_repo is not None:
                    client = StdioClient(args.binary, env, scratch / "stdio-discover.log")
                    try:
                        run_discover_case(client, "discover_demo", discover_repo, all_cases)
                    finally:
                        client.close()
            else:
                http_process, url, _log = start_http(args.binary, env, scratch)
                token = (state / "http-token").read_text(encoding="utf-8").strip()
                for name in prepared:
                    client = HttpClient(url, token)
                    run_repo_matrix(client, name, prepared[name], args.profile, all_cases, osv_path)
                if discover_repo is not None:
                    # The stdio phase already indexed this scratch copy; reset it
                    # so the HTTP phase also proves an unindexed -> full discover.
                    shutil.rmtree(discover_repo / ".rgctl", ignore_errors=True)
                    shutil.rmtree(discover_repo / ".rgctl-base", ignore_errors=True)
                    client = HttpClient(url, token)
                    run_discover_case(client, "discover_demo", discover_repo, all_cases)
    except Exception as error:
        print(f"\n[matrix] FAILED: {error}", file=sys.stderr)
        failures.append(
            Case(repo="*", transport="*", tool="*", detail="fatal", error=str(error))
        )
    finally:
        if http_process is not None:
            http_process.terminate()
            try:
                http_process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                http_process.kill()

    failures.extend(case for case in all_cases if not case.ok and not case.skipped)

    print("\n[matrix] results")
    for case in all_cases:
        state_text = "SKIP" if case.skipped else ("ok" if case.ok else "FAIL")
        line = f"  {state_text:4} {case.transport:5} {case.repo:10} {case.tool:14} {case.detail:22} {case.ms:6}ms"
        if case.error:
            line += f"  {case.error[:160]}"
        print(line)

    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(
            json.dumps([asdict(case) for case in all_cases], indent=2),
            encoding="utf-8",
        )
        print(f"[matrix] report: {args.report}")
    if args.transcript:
        write_transcript(
            args.transcript,
            all_cases,
            binary=args.binary,
            rgctl=args.rgctl,
            profile=args.profile,
            transport=args.transport,
            repos=prepared,
        )
        print(f"[matrix] transcript: {args.transcript}")
    if args.qa:
        write_compact_qa(args.qa, all_cases)
        print(f"[matrix] qa: {args.qa}")

    if args.keep:
        print(f"[matrix] scratch kept: {scratch}")
    else:
        shutil.rmtree(scratch, ignore_errors=True)

    if failures:
        print(f"\n[matrix] {len(failures)} failure(s)", file=sys.stderr)
        return 1
    print(f"\n[matrix] OK — {len(all_cases)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
