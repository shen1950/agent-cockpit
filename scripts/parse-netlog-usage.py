#!/usr/bin/env python3
"""从 Chrome 的 net-export 日志里找出某个站点的接口地址与 Cookie。

为什么用 net-export 而不是 DevTools：她（用户）找不到 DevTools 里的那条请求，
net-export 是一个点几下就能导出全量网络日志的页面（chrome://net-export/），
选 "Include cookies and credentials" 后连 Cookie 头都一起记下来——驾驶舱要长期
轮询额度，缺的正是这两样东西：接口 URL + 登录凭据。

用法：
    py -3 scripts/parse-netlog-usage.py <chrome-net-export-log.json> [host]

    host 默认 longcat.chat。输出：
      ① 该站点下所有"像额度接口"的 URL（含响应体大小的候选）
      ② 该站点的 Cookie 头（打码显示，完整值写进 --out）
      ③ 建议的 JSON 取值路径（人工看一眼响应再定）

注意：netlog 里没有响应体，只有 URL / 头 / 大小。拿到 URL 与 Cookie 后，
再用 tools/probe-longcat-usage.py 真发一次请求看返回结构。
"""
import json
import re
import sys

# 像额度接口的路径关键词：命中一个就算候选
HINTS = re.compile(
    r"quota|usage|resource|pack|balance|credit|token|plan|bill|subscri|account|remain",
    re.I,
)


def walk_events(doc):
    """netlog 兼容两种外壳：{'events':[...]} 与逐行常量头 + 事件数组。"""
    if isinstance(doc, dict) and isinstance(doc.get("events"), list):
        return doc["events"]
    if isinstance(doc, list):
        return doc
    return []


def host_of(url):
    m = re.match(r"https?://([^/]+)", url or "")
    return m.group(1).lower() if m else ""


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    path = argv[1]
    host = (argv[2] if len(argv) > 2 else "longcat.chat").lower()
    out_path = None
    if "--out" in argv:
        i = argv.index("--out")
        if i + 1 < len(argv):
            out_path = argv[i + 1]

    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        try:
            doc = json.load(fh)
        except json.JSONDecodeError:
            # 超大日志偶尔尾部截断：逐行捞事件对象再兜一层
            fh.seek(0)
            events = []
            for line in fh:
                line = line.strip().rstrip(",")
                if line.startswith("{") and '"type"' in line:
                    try:
                        events.append(json.loads(line))
                    except json.JSONDecodeError:
                        pass
            doc = {"events": events}

    events = walk_events(doc)
    urls, cookies, apis = {}, {}, []
    for ev in events:
        if not isinstance(ev, dict):
            continue
        p = ev.get("params") or {}
        u = p.get("url") or ""
        if isinstance(u, str) and host_of(u) == host or (isinstance(u, str) and host in u):
            urls[u] = urls.get(u, 0) + 1
            if HINTS.search(u.split("?")[0]):
                apis.append(u)
        headers = p.get("headers")
        if isinstance(headers, list):
            h = {}
            # 头数组有两种形态：[[name, value], ...] 或 ["name: value", ...]
            for item in headers:
                if isinstance(item, list) and len(item) >= 2:
                    h[str(item[0]).lower()] = str(item[1])
                elif isinstance(item, str) and ":" in item:
                    k, v = item.split(":", 1)
                    h[k.strip().lower()] = v.strip()
            cookie = h.get("cookie") or ""
            if cookie:
                # Cookie 头里只有 name=value，不含主机名；靠同一条事件里的
                # :authority / host 判断这条 Cookie 是发给谁的
                authority = (h.get(":authority") or h.get("host") or "").lower()
                if authority and host in authority:
                    cookies[cookie] = cookies.get(cookie, 0) + 2
                elif not authority:
                    # 有些事件不带 authority，先当弱候选留着，报告里标出来
                    cookies[cookie] = cookies.get(cookie, 0) + 1

    def uniq(seq):
        seen, out = set(), []
        for x in seq:
            if x not in seen:
                seen.add(x)
                out.append(x)
        return out

    apis = uniq(apis)
    print(f"日志事件 {len(events)} 条；命中站点 {host}")
    print(f"\n① 像额度接口的 URL（{len(apis)} 条）：")
    for u in apis:
        print("   " + u)
    if not apis:
        print("   （没有）——确认抓包时刷新过用量页，且 Capture Mode 选了 Default 以上级别")

    print(f"\n② Cookie 头：{len(cookies)} 条")
    full = ""
    for c in cookies:
        shown = c if len(c) <= 24 else c[:12] + "…" + c[-8:]
        print(f"   {shown}  （{len(c)} 字符）")
        if len(c) > len(full):
            full = c

    print(f"\n③ 该站点其它 URL（前 15 条，帮你看清页面调了哪些域）：")
    for u in list(urls)[:15]:
        print("   " + u)

    if out_path and full:
        with open(out_path, "w", encoding="utf-8") as fh:
            json.dump({"host": host, "cookie": full, "apis": apis}, fh,
                      ensure_ascii=False, indent=1)
        print(f"\n完整 Cookie 与候选接口写进：{out_path}")
    elif full:
        print("\n（要落盘就加 --out <文件>；Cookie 不打印全文，避免进聊天记录）")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
