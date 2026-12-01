"""Validate key tools on a clean rollback baseline without touching parallel edits.

Run through agsync build. The caller's shared build lock also protects the shared
Cargo target cache. This script never deploys, switches branches, or removes files.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import uuid
import zipfile

ROOT = Path(__file__).resolve().parents[1]
COPIED = (
    "ui/app.js", "ui/styles.css", "ui/key-tools.js",
    "src-tauri/src/keys.rs", "src-tauri/src/key_tools_tests.rs",
    "tests/key-groups.test.cjs", "tests/key-probe.test.cjs",
)
OLD_BODY = ") -> Result<Value, String> {\n    service_action(&handle, &payload)\n}\n\n/// action 的传输无关本体"
NEW_BODY = ") -> Result<Value, String> {\n    if matches!(payload[\"action\"].as_str().unwrap_or(\"\"),\n        \"key_group_update\" | \"key_probe_once\" | \"key_catalog_check\" | \"group_models\" | \"key_probe_cancel\") {\n        // 网络等待不占用异步执行线程；窗口可继续编辑、关闭检测或发出取消标记。\n        return tauri::async_runtime::spawn_blocking(move || service_action(&handle, &payload))\n            .await\n            .map_err(|_| \"密钥工具任务异常结束\".to_string())?;\n    }\n    service_action(&handle, &payload)\n}\n\n/// action 的传输无关本体"
ANCHOR = '    let act = payload["action"].as_str().unwrap_or("").to_string();\n'
ROUTE = '''    if matches!(act.as_str(), "key_group_update" | "key_probe_once" | "key_catalog_check" | "group_models" | "key_probe_cancel") {
        // 此工具内部只在快照和落账时拿锁；不能经过下面的全局 CMD_LOCK。
        return Ok(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            keys::key_tools_action(&act, payload).unwrap_or_else(|| err("未知密钥工具动作"))
        })).unwrap_or_else(|_| err("密钥工具内部错误，请稍后重试")));
    }
'''


def main() -> int:
    parent = ROOT.parent / "temp" / "AgentCockpit-key-groups-verify"
    parent.mkdir(parents=True, exist_ok=True)
    work = parent / uuid.uuid4().hex[:10]
    work.mkdir()
    archive = work / "baseline.zip"
    subprocess.run(["git", "-C", str(ROOT), "archive", "--format=zip", f"--output={archive}", "HEAD"], check=True)
    baseline = subprocess.check_output(["git", "-C", str(ROOT), "rev-parse", "HEAD"], text=True).strip()
    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(work)
    for relative in COPIED:
        target = work / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / relative, target)
    command_path = work / "src-tauri/src/commands.rs"
    source = command_path.read_text(encoding="utf-8")
    live = (ROOT / "src-tauri/src/commands.rs").read_text(encoding="utf-8")
    wrapper = live.split("pub async fn action(", 1)[1].split("\n}\n", 1)[0]
    required = ("key_group_update", "key_probe_once", "key_catalog_check", "group_models", "key_probe_cancel", "spawn_blocking(move || service_action(&handle, &payload))")
    if not all(part in wrapper for part in required) or ROUTE not in live:
        raise RuntimeError("Live key-tool dispatch changed; refusing to validate a different implementation")
    if source.count(OLD_BODY) != 1 or source.count(ANCHOR) != 1:
        raise RuntimeError("Rollback baseline command anchors are ambiguous")
    command_path.write_text(source.replace(OLD_BODY, NEW_BODY).replace(ANCHOR, ANCHOR + ROUTE), encoding="utf-8")
    env = os.environ.copy()
    env["CARGO_NET_OFFLINE"] = "true"
    env["CARGO_TARGET_DIR"] = str(ROOT / "src-tauri/target")
    home = work / "test-home"
    home.mkdir()
    env["AGENT_COCKPIT_HOME"] = str(home)
    commands = [
        ("frontend", ["node", "--test", "tests/key-groups.test.cjs", "tests/key-probe.test.cjs", "tests/key-batch-edit.test.cjs", "tests/expiry-line.test.cjs"], work),
        ("rust", ["cargo", "test", "--offline", "--", "--test-threads=1"], work / "src-tauri"),
    ]
    report = {"baseline": baseline, "snapshot": str(work), "copied": list(COPIED), "steps": {}}
    for name, command, cwd in commands:
        print(f"Isolated key-tools validation: {name}", flush=True)
        result = subprocess.run(command, cwd=cwd, env=env)
        report["steps"][name] = result.returncode
        (work / "validation-result.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        if result.returncode:
            print(json.dumps(report, ensure_ascii=False), flush=True)
            return result.returncode
    print(json.dumps(report, ensure_ascii=False), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
