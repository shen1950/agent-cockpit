"""LongCat 会话寿命 / 互踢实测探针（真机用例，手动跑，需要一份活 Cookie）。

不启任何浏览器：只带 Cookie 发 HTTPS 请求，观察会话何时死、是否滑动续期、
以及别处再登一次后旧会话是否被踢。Cookie 只从本地文件读，绝不打印、绝不入库。

用法：
  py -3 tests/longcat-session-probe.py --cookie-file <路径> --once
  py -3 tests/longcat-session-probe.py --cookie-file <路径> --interval 300 --hours 6
  # 互踢：别处（另一浏览器/手机）再登一次后，用旧 cookie 文件跑 --once，
  # 若从 200 变 401 即「单点互踢」；若仍 200 则旧会话未被踢。

输出：每行一条 JSON 追加到 --log（默认 _scratch/longcat-session-probe.jsonl），
字段只含时间/状态/业务码/是否轮换 cookie/剩余笔数，不含 Cookie 本身。
"""
import argparse
import json
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

URL = "https://longcat.chat/api/pay/quota/metering/token-packs/summary"
HEADERS = {
    "Origin": "https://longcat.chat",
    "Referer": "https://longcat.chat/platform/usage",
    "m-appkey": "fe_com.sankuai.friday.longcat.platform",
    "x-requested-with": "XMLHttpRequest",
    "x-client-language": "zh",
    "Content-Type": "application/json",
    "User-Agent": "agent-cockpit-session-probe/1.0",
}


def probe(cookie: str) -> dict:
    req = urllib.request.Request(URL, data=b"{}", headers=dict(HEADERS, Cookie=cookie), method="POST")
    rec = {"at": datetime.now(timezone.utc).astimezone().isoformat(timespec="seconds")}
    try:
        with urllib.request.urlopen(req, timeout=25) as resp:
            rec["http"] = resp.status
            rec["set_cookie_rotates_passport"] = any(
                "passport_token_key=" in v for v in resp.headers.get_all("Set-Cookie") or []
            )
            body = json.loads(resp.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as e:
        rec["http"] = e.code
        rec["set_cookie_rotates_passport"] = False
        try:
            body = json.loads(e.read().decode("utf-8", "replace"))
        except Exception:
            body = {}
    except Exception as e:
        rec["http"] = None
        rec["error"] = type(e).__name__
        body = {}
    rec["code"] = body.get("code")
    rec["msg"] = (body.get("msg") or "")[:80]
    data = body.get("data") or {}
    lots = []
    if isinstance(data.get("currentLot"), dict):
        lots.append(data["currentLot"])
    lots += data.get("otherLots") or []
    rec["lots"] = len(lots)
    rec["alive"] = rec.get("http") == 200 and rec.get("code") == 0
    return rec


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cookie-file", required=True)
    ap.add_argument("--log", default="_scratch/longcat-session-probe.jsonl")
    ap.add_argument("--once", action="store_true")
    ap.add_argument("--interval", type=int, default=300, help="重复探针间隔秒")
    ap.add_argument("--hours", type=float, default=6.0, help="重复探针总时长")
    args = ap.parse_args()
    cookie = Path(args.cookie_file).read_text(encoding="utf-8").strip()
    if not cookie:
        raise SystemExit("cookie 文件为空")
    log = Path(args.log)
    log.parent.mkdir(parents=True, exist_ok=True)
    deadline = time.time() + args.hours * 3600
    while True:
        rec = probe(cookie)
        with log.open("a", encoding="utf-8") as f:
            f.write(json.dumps(rec, ensure_ascii=False) + "\n")
        print(json.dumps(rec, ensure_ascii=False))
        if args.once or time.time() >= deadline:
            break
        time.sleep(args.interval)


if __name__ == "__main__":
    main()