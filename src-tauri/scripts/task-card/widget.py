#!/usr/bin/env python3
"""任务便签 · 桌面常驻卡片（tkinter，零第三方依赖）。

只显示「此刻正在进行」的任务：每个活跃会话一行，标出等你回复 / 进行中。
每行可以直接跳到对应的 Agent（复用 AgentFind 的 /api/open），也可以勾完成 / 忽略。
窗口置顶、可拖动、可收起；拖到屏幕边缘自动吸附，鼠标移开贴边隐藏成小标签，悬停展开。
数据抽取和用户状态都复用 app.py；位置 / 吸附 / 固定状态保存在 data/widget.json。
"""
from __future__ import annotations

import ctypes
import json
import queue
import socket
import subprocess
import sys
import threading
import time
import tkinter as tk
import tkinter.font as tkfont
import webbrowser
from ctypes import wintypes
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
import app  # noqa: E402

POS_FILE = HERE / "data" / "widget.json"
LOCK_PORT = 8794
BG_KEY = "#010203"
CARD_BG = "#fffdf8"
CARD_BORDER = "#e2d8c6"
INK = "#0f172a"
MID = "#334155"
MUTE = "#8a7c66"
LINE = "#efe7d8"
HOVER = "#f6f0e2"
CHIP = "#f1e9d8"
ACCENT = "#b91c1c"
OK = "#15803d"
FONT = "Microsoft YaHei UI"
REFRESH_SECONDS = 4
MAX_ROWS = 6

W_FULL = 396
HEADER_H = 44
ROW_H = 58
FOOTER_H = 30
EMPTY_H = 96
W_COLLAPSED = 208
H_COLLAPSED = 42

# 贴边隐藏
SNAP_DIST = 28          # 逻辑 px：拖到离屏幕边缘这么近就吸附
TAB_W = 26              # 竖边标签宽
TAB_H = 96              # 竖边标签高
TAB_HORIZ_W = 104       # 横边标签宽
TAB_HORIZ_H = 26        # 横边标签高
HIDE_DELAY = 0.14       # 鼠标离开后多久开始收回（秒）
SHOW_DELAY = 0.06       # 鼠标停在标签上多久展开（秒）
HIDE_ANIM = 0.18        # 收回动画时长（秒）
SHOW_ANIM = 0.18        # 展开动画时长（秒）
ANIM_FRAME_MS = 15      # 动画帧间隔
EDGE_POLL_MS = 50       # 指针轮询间隔


class _RECT(ctypes.Structure):
    _fields_ = [("left", ctypes.c_long), ("top", ctypes.c_long),
                ("right", ctypes.c_long), ("bottom", ctypes.c_long)]


class _MONITORINFO(ctypes.Structure):
    _fields_ = [("cbSize", ctypes.c_ulong), ("rcMonitor", _RECT),
                ("rcWork", _RECT), ("dwFlags", ctypes.c_ulong)]


_user32 = ctypes.windll.user32
_user32.MonitorFromPoint.argtypes = [wintypes.POINT, wintypes.DWORD]
_user32.MonitorFromPoint.restype = ctypes.c_void_p
_user32.GetMonitorInfoW.argtypes = [ctypes.c_void_p, ctypes.POINTER(_MONITORINFO)]
_user32.GetMonitorInfoW.restype = wintypes.BOOL


def work_area_at(x: int, y: int, fallback_w: int, fallback_h: int):
    """(x, y) 所在显示器的可用工作区（排除任务栏）。"""
    try:
        hmon = _user32.MonitorFromPoint(wintypes.POINT(int(x), int(y)), 2)
        mi = _MONITORINFO()
        mi.cbSize = ctypes.sizeof(_MONITORINFO)
        if hmon and _user32.GetMonitorInfoW(hmon, ctypes.byref(mi)):
            r = mi.rcWork
            if r.right > r.left and r.bottom > r.top:
                return r.left, r.top, r.right, r.bottom
    except Exception:
        pass
    return 0, 0, fallback_w, fallback_h


def ago(ts: float, now: float) -> str:
    d = max(0, int(now - ts))
    if d < 60:
        return "刚刚"
    if d < 3600:
        return f"{d // 60} 分钟前"
    if d < 86400:
        return f"{d // 3600} 小时前"
    return f"{d // 86400} 天前"


class TaskCard:
    def __init__(self):
        # 单实例：端口占用即表示已有一张卡片在跑
        self.lock_sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            self.lock_sock.bind(("127.0.0.1", LOCK_PORT))
            self.lock_sock.listen(1)
        except OSError:
            ctypes.windll.user32.MessageBoxW(0, "任务便签桌面卡片已经在运行了。", "任务便签", 0x40)
            raise SystemExit(0)
        try:
            ctypes.windll.shcore.SetProcessDpiAwareness(2)
        except Exception:
            pass

        self.root = tk.Tk()
        self.root.title("任务便签")
        self.root.overrideredirect(True)
        self.root.attributes("-topmost", True)
        self.root.configure(bg=BG_KEY)
        try:
            self.root.attributes("-transparentcolor", BG_KEY)
        except tk.TclError:
            pass
        self.scale = max(1.0, self.root.winfo_fpixels("1i") / 96.0)

        self.canvas = tk.Canvas(self.root, bg=BG_KEY, highlightthickness=0, bd=0)
        self.canvas.pack(fill="both", expand=True)

        self.f_title = tkfont.Font(family=FONT, size=10, weight="bold")
        self.f_row = tkfont.Font(family=FONT, size=10)
        self.f_meta = tkfont.Font(family=FONT, size=9)
        self.f_small = tkfont.Font(family=FONT, size=9)
        self.f_icon = tkfont.Font(family="Segoe UI Symbol", size=10)
        self.f_big = tkfont.Font(family=FONT, size=11, weight="bold")

        self.payload = None
        self.error = ""
        self.notice = ""
        self.notice_until = 0.0
        self.hover = ""
        self.offset = 0
        self.tag_actions = {}
        self.geom = None
        self.rect = None
        self.press = None
        self.moved = False
        self.collapsed = False
        self.pinned = False
        self.dock = ""          # "" | left | right | top | bottom
        self.hidden = False     # 贴边隐藏成小标签
        self.pos = None
        self.last_full_h = 300
        self.hover_since = 0.0
        self.hide_since = 0.0
        self.menu_open = False
        self.anim = None
        self.pending_redraw = False
        self.queue = queue.Queue()
        self.wake = threading.Event()

        self.load_pos()
        self.redraw()

        self.canvas.bind("<ButtonPress-1>", self.on_press)
        self.canvas.bind("<B1-Motion>", self.on_drag)
        self.canvas.bind("<ButtonRelease-1>", self.on_release)
        self.canvas.bind("<Motion>", self.on_hover)
        self.canvas.bind("<Enter>", self.on_enter)
        self.canvas.bind("<Leave>", self.on_leave)
        self.canvas.bind("<Button-3>", self.on_menu)
        self.canvas.bind("<MouseWheel>", self.on_wheel)

        threading.Thread(target=self.worker, daemon=True).start()
        self.root.after(120, self.pump)
        self.root.after(150, self.edge_tick)

    # ------------------------------------------------------------ 尺寸与位置

    def s(self, v: float) -> int:
        return int(round(v * self.scale))

    def load_pos(self):
        try:
            data = json.loads(POS_FILE.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return
        if not isinstance(data, dict):
            return
        self.collapsed = bool(data.get("collapsed"))
        self.pinned = bool(data.get("pinned"))
        dock = data.get("dock")
        if dock in ("left", "right", "top", "bottom"):
            self.dock = dock
        if isinstance(data.get("x"), int) and isinstance(data.get("y"), int):
            self.pos = (data["x"], data["y"])

    def save_pos(self):
        POS_FILE.parent.mkdir(parents=True, exist_ok=True)
        x, y = self.pos if self.pos else (self.root.winfo_x(), self.root.winfo_y())
        try:
            POS_FILE.write_text(json.dumps({
                "x": int(x), "y": int(y),
                "collapsed": self.collapsed, "pinned": self.pinned, "dock": self.dock,
            }, ensure_ascii=False), encoding="utf-8")
        except OSError:
            pass

    def work_area(self):
        try:
            cx = self.root.winfo_x() + max(1, self.root.winfo_width()) // 2
            cy = self.root.winfo_y() + max(1, self.root.winfo_height()) // 2
        except tk.TclError:
            cx = cy = 0
        return work_area_at(cx, cy, self.root.winfo_screenwidth(), self.root.winfo_screenheight())

    def set_rect(self, rect):
        x, y, w, h = [int(v) for v in rect]
        key = (w, h, x, y)
        if key != self.geom:
            self.geom = key
            self.root.geometry(f"{w}x{h}+{x}+{y}")
        self.rect = (x, y, w, h)

    def apply_geometry(self, w: int, h: int, x: int, y: int):
        self.set_rect((x, y, w, h))

    def docked_xy(self, w: int, h: int):
        """展开状态的位置：先按保存的坐标，再贴住已吸附的边。"""
        wa = self.work_area()
        if self.pos is None:
            x, y = wa[2] - w - self.s(24), wa[1] + self.s(56)
        else:
            x, y = self.pos
        x = max(wa[0], min(max(wa[0], wa[2] - w), x))
        y = max(wa[1], min(max(wa[1], wa[3] - h), y))
        if self.dock == "left":
            x = wa[0]
        elif self.dock == "right":
            x = wa[2] - w
        elif self.dock == "top":
            y = wa[1]
        elif self.dock == "bottom":
            y = wa[3] - h
        return x, y

    # ------------------------------------------------------------ 后台取数

    def worker(self):
        while True:
            try:
                payload = app.live_payload()
                self.queue.put(("data", payload))
            except Exception as e:  # noqa: BLE001 - 卡片上要能看到真实错误
                self.queue.put(("error", f"{type(e).__name__}: {e}"))
            self.wake.wait(timeout=REFRESH_SECONDS)
            self.wake.clear()

    def pump(self):
        dirty = False
        try:
            while True:
                kind, val = self.queue.get_nowait()
                if kind == "data":
                    self.payload = val
                    self.error = ""
                    max_off = max(0, len(val.get("tasks", [])) - MAX_ROWS)
                    self.offset = max(0, min(self.offset, max_off))
                    dirty = True
                elif kind == "error":
                    self.error = val
                    dirty = True
                elif kind == "notice":
                    self.set_notice(val)
                    dirty = True
        except queue.Empty:
            pass
        if self.notice and time.time() > self.notice_until:
            self.notice = ""
            dirty = True
        if dirty:
            self.redraw()
        self.root.after(120, self.pump)

    def set_notice(self, text: str):
        self.notice = text
        self.notice_until = time.time() + 4.0
        self.redraw()

    def do_action(self, op: str, task: dict):
        res = app.apply_action({"op": op, "id": task.get("id", "")})
        if res.get("ok"):
            self.queue.put(("notice", "已标记完成" if op == "done" else "已忽略"))
        else:
            self.queue.put(("notice", "操作失败：" + str(res.get("error", ""))))
        self.wake.set()

    def do_jump(self, task: dict):
        res = app.jump_to_agent(task.get("sid", ""))
        if res.get("ok"):
            self.queue.put(("notice", res.get("text") or "已跳到 Agent"))
        else:
            self.queue.put(("notice", "跳转失败：" + str(res.get("error", ""))))

    def open_web(self):
        for p in range(app.DEFAULT_PORT, app.DEFAULT_PORT + 20):
            if app._existing_service(p):
                webbrowser.open(f"http://127.0.0.1:{p}/")
                return
        subprocess.Popen([sys.executable, str(HERE / "app.py"), "--no-open"], cwd=str(HERE),
                         creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        time.sleep(0.9)
        webbrowser.open(f"http://127.0.0.1:{app.DEFAULT_PORT}/")

    # ------------------------------------------------------------ 贴边隐藏

    def pointer_pos(self):
        try:
            return self.root.winfo_pointerx(), self.root.winfo_pointery()
        except tk.TclError:
            return None

    def pointer_inside(self, pad: int = 0) -> bool:
        p = self.pointer_pos()
        if not p or not self.rect:
            return False
        px, py = p
        x, y, w, h = self.rect
        return (x - pad <= px < x + w + pad) and (y - pad <= py < y + h + pad)

    def finish_anim(self):
        a = self.anim
        if not a:
            return
        self.anim = None
        self.set_rect(a["to"])
        if a.get("then"):
            a["then"]()
        if self.pending_redraw:
            self.pending_redraw = False
            self.redraw()

    def animate_to(self, target, dur, then=None, kind=""):
        start = self.rect
        if not start or tuple(start) == tuple(target) or dur <= 0:
            self.set_rect(target)
            if then:
                then()
            return
        self.anim = {"from": tuple(start), "to": tuple(target), "t0": time.time(),
                     "dur": dur, "then": then, "kind": kind}
        self._anim_step()

    def _anim_step(self):
        a = self.anim
        if not a:
            return
        k = min(1.0, (time.time() - a["t0"]) / a["dur"])
        if k >= 1:
            self.finish_anim()
            return
        e = 1 - (1 - k) ** 3  # ease-out cubic
        fx, fy, fw, fh = a["from"]
        tx, ty, tw, th = a["to"]
        self.set_rect((fx + (tx - fx) * e, fy + (ty - fy) * e,
                       fw + (tw - fw) * e, fh + (th - fh) * e))
        self.root.after(ANIM_FRAME_MS, self._anim_step)

    def cancel_hide_anim(self):
        a = self.anim
        if not a or a.get("kind") != "hide":
            return False
        self.anim = None
        self.hidden = False
        w, h = a["from"][2], a["from"][3]
        x, y = self.docked_xy(w, h)
        self.animate_to((x, y, w, h), SHOW_ANIM, None, kind="show")
        self.pending_redraw = False
        return True

    def hide_to_edge(self):
        if self.hidden or not self.dock or self.anim:
            return
        if not self.rect:
            self.hidden = True
            self.redraw()
            return
        wa = self.work_area()
        x, y, w, h = self.rect
        if self.dock == "left":
            target = (wa[0] - w, y, w, h)
        elif self.dock == "right":
            target = (wa[2], y, w, h)
        elif self.dock == "top":
            target = (x, wa[1] - h, w, h)
        else:
            target = (x, wa[3], w, h)

        def done():
            self.hidden = True
            self.hover_since = 0.0
            self.redraw()

        self.animate_to(target, HIDE_ANIM, done, kind="hide")

    def expand_from_edge(self):
        if not self.hidden or self.anim:
            return
        wa = self.work_area()
        self.hidden = False
        self.hide_since = 0.0
        self.redraw()
        if not self.rect or not self.dock:
            return
        fx, fy, fw, fh = self.rect
        if self.dock == "left":
            start = (wa[0] - fw, fy, fw, fh)
        elif self.dock == "right":
            start = (wa[2], fy, fw, fh)
        elif self.dock == "top":
            start = (fx, wa[1] - fh, fw, fh)
        else:
            start = (fx, wa[3], fw, fh)
        self.set_rect(start)
        self.animate_to((fx, fy, fw, fh), SHOW_ANIM, None, kind="show")

    def on_enter(self, event):
        self.hide_since = 0.0
        if self.anim and self.anim.get("kind") == "hide" and not self.menu_open and self.press is None:
            self.cancel_hide_anim()

    def on_leave(self, event):
        if self.hidden or self.anim or self.collapsed or self.pinned or not self.dock:
            return
        self.root.after(int(HIDE_DELAY * 1000), self.check_hide)

    def check_hide(self):
        if self.hidden or self.anim or self.collapsed or self.pinned or not self.dock:
            return
        if self.press is not None or self.menu_open:
            return
        if not self.pointer_inside(0):
            self.hide_to_edge()

    def edge_tick(self):
        now = time.time()
        inside = self.pointer_inside(0)
        hot = self.pointer_inside(self.s(2))
        busy = self.press is not None or self.menu_open or self.collapsed
        if self.anim:
            if self.anim.get("kind") == "hide" and inside and not busy:
                self.cancel_hide_anim()
            self.hide_since = 0.0
            self.hover_since = 0.0
        elif self.hidden:
            if hot and not busy:
                if not self.hover_since:
                    self.hover_since = now
                elif now - self.hover_since >= SHOW_DELAY:
                    self.hover_since = 0.0
                    self.expand_from_edge()
            else:
                self.hover_since = 0.0
            self.hide_since = 0.0
        else:
            self.hover_since = 0.0
            can_hide = bool(self.dock) and not self.pinned and not self.collapsed and not busy
            if can_hide and not inside:
                if not self.hide_since:
                    self.hide_since = now
                elif now - self.hide_since >= HIDE_DELAY:
                    self.hide_since = 0.0
                    self.hide_to_edge()
            else:
                self.hide_since = 0.0
        self.root.after(EDGE_POLL_MS, self.edge_tick)

    # ------------------------------------------------------------ 绘制

    def rrect(self, x1, y1, x2, y2, r, **kw):
        pts = [
            x1 + r, y1, x2 - r, y1, x2, y1, x2, y1 + r,
            x2, y2 - r, x2, y2, x2 - r, y2, x1 + r, y2,
            x1, y2, x1, y2 - r, x1, y1 + r, x1, y1,
        ]
        return self.canvas.create_polygon(pts, smooth=True, splinesteps=24, **kw)

    def fit(self, text: str, font: tkfont.Font, maxw: int) -> str:
        if font.measure(text) <= maxw:
            return text
        lo, hi = 0, len(text)
        while lo < hi:
            mid = (lo + hi + 1) // 2
            if font.measure(text[:mid] + "…") <= maxw:
                lo = mid
            else:
                hi = mid - 1
        return text[:lo].rstrip() + "…"

    def redraw(self):
        if self.anim:
            self.pending_redraw = True
            return
        c = self.canvas
        c.delete("all")
        self.tag_actions = {}
        self.hover = ""
        tasks = (self.payload or {}).get("tasks", [])
        if self.hidden and self.dock:
            self.draw_tab(tasks)
        elif self.collapsed:
            self.draw_collapsed(tasks)
        else:
            self.draw_full(tasks)

    def draw_tab(self, tasks):
        vertical = self.dock in ("left", "right")
        lw, lh = (TAB_W, TAB_H) if vertical else (TAB_HORIZ_W, TAB_HORIZ_H)
        W, H = self.s(lw), self.s(lh)
        wa = self.work_area()
        ex, ey = self.docked_xy(self.s(W_FULL), self.s(self.last_full_h))
        if self.dock == "left":
            x = wa[0]
            y = max(wa[1], min(wa[3] - H, ey))
        elif self.dock == "right":
            x = wa[2] - W
            y = max(wa[1], min(wa[3] - H, ey))
        elif self.dock == "top":
            x = max(wa[0], min(wa[2] - W, ex))
            y = wa[1]
        else:
            x = max(wa[0], min(wa[2] - W, ex))
            y = wa[3] - H
        self.apply_geometry(W, H, x, y)

        c = self.canvas
        tag = "tab"
        self.tag_actions[tag] = ("expandtab", None)
        self.rrect(0, 0, W, H, self.s(10), fill=CARD_BORDER, outline="", tags=(tag,))
        self.rrect(self.s(1), self.s(1), W - self.s(1), H - self.s(1), self.s(9),
                   fill=CARD_BG, outline="", tags=(tag,))
        waiting = sum(1 for t in tasks if t["status"] == "waiting")
        running = sum(1 for t in tasks if t["status"] == "running")
        color = ACCENT if waiting else (OK if running else MUTE)
        r = self.s(4)
        if vertical:
            cx, cy = W / 2, self.s(18)
            c.create_oval(cx - r, cy - r, cx + r, cy + r, fill=color, outline="", tags=(tag,))
            num = str(waiting if waiting else running) if tasks else "·"
            c.create_text(cx, self.s(40), text=num, font=self.f_title, fill=INK, tags=(tag,))
            c.create_text(cx, self.s(64), text="条", font=self.f_small, fill=MUTE, tags=(tag,))
        else:
            cx, cy = self.s(15), H / 2
            c.create_oval(cx - r, cy - r, cx + r, cy + r, fill=color, outline="", tags=(tag,))
            label = (f"等你回复 {waiting}" if waiting else
                     (f"进行中 {running}" if running else "暂无任务"))
            c.create_text(self.s(27), cy, text=self.fit(label, self.f_small, W - self.s(36)),
                          anchor="w", font=self.f_small, fill=INK, tags=(tag,))

    def draw_collapsed(self, tasks):
        W, H = self.s(W_COLLAPSED), self.s(H_COLLAPSED)
        x, y = self.docked_xy(W, H)
        self.apply_geometry(W, H, x, y)
        self.pos = (x, y)
        self.rrect(0, 0, W, H, self.s(21), fill=CARD_BORDER, outline="")
        self.rrect(self.s(1), self.s(1), W - self.s(1), H - self.s(1), self.s(20), fill=CARD_BG, outline="")
        waiting = sum(1 for t in tasks if t["status"] == "waiting")
        running = sum(1 for t in tasks if t["status"] == "running")
        if tasks:
            color = ACCENT if waiting else OK
            label = (f"等你回复 {waiting} · 进行中 {running}" if waiting
                     else f"进行中 {running}")
        else:
            color = MUTE
            label = "暂无进行中任务"
        cy = self.s(H_COLLAPSED / 2)
        r = self.s(4)
        self.canvas.create_oval(self.s(16) - r, cy - r, self.s(16) + r, cy + r, fill=color, outline="")
        text = self.fit(label, self.f_small, self.s(W_COLLAPSED - 44))
        self.canvas.create_text(self.s(28), cy, text=text, anchor="w", font=self.f_small, fill=INK)
        tag = "act:expand"
        self.tag_actions[tag] = ("expand", None)
        for item in self.canvas.find_all():
            self.canvas.addtag_withtag(tag, item)

    def draw_full(self, tasks):
        visible = tasks[self.offset:self.offset + MAX_ROWS]
        body_h = len(visible) * ROW_H if visible else EMPTY_H
        logical_h = HEADER_H + body_h + FOOTER_H + 1
        self.last_full_h = logical_h
        W, H = self.s(W_FULL), self.s(logical_h)
        x, y = self.docked_xy(W, H)
        self.apply_geometry(W, H, x, y)
        self.pos = (x, y)
        c = self.canvas

        self.rrect(0, 0, W, H, self.s(14), fill=CARD_BORDER, outline="")
        self.rrect(self.s(1), self.s(1), W - self.s(1), H - self.s(1), self.s(13), fill=CARD_BG, outline="")

        # ---- 顶栏 ----
        for col in range(2):
            for row in range(3):
                cx = self.s(16 + col * 6)
                cy = self.s(16 + row * 5)
                rr = self.s(1.5)
                c.create_oval(cx - rr, cy - rr, cx + rr, cy + rr, fill="#c9b98f", outline="")
        c.create_text(self.s(34), self.s(HEADER_H / 2), text="正在进行的任务",
                      anchor="w", font=self.f_title, fill=INK)
        title_w = self.f_title.measure("正在进行的任务")
        waiting = sum(1 for t in tasks if t["status"] == "waiting")
        count_text = f"{len(tasks)} 条" + (f" · 等你回复 {waiting}" if waiting else "")
        count_x = self.s(34) + title_w + self.s(8)
        c.create_text(count_x, self.s(HEADER_H / 2),
                      text=self.fit(count_text, self.f_small, self.s(W_FULL - 132) - count_x),
                      anchor="w", font=self.f_small, fill=ACCENT if waiting else MUTE)

        buttons = (
            ("pin", "⚑", 128, ACCENT if self.pinned else MUTE),
            ("refresh", "↻", 96, MUTE),
            ("collapse", "−", 64, MUTE),
            ("close", "×", 32, MUTE),
        )
        for name, glyph, offset, color in buttons:
            tag = "btn:" + name
            self.tag_actions[tag] = (name, None)
            cx, cy = self.s(W_FULL - offset), self.s(HEADER_H / 2)
            c.create_text(cx, cy, text=glyph, font=self.f_icon, fill=color, tags=(tag,))

        # ---- 行 ----
        now = time.time()
        if not visible:
            if self.error:
                c.create_text(W / 2, self.s(HEADER_H + 34), text="读取本机索引失败",
                              font=self.f_big, fill=ACCENT)
                c.create_text(W / 2, self.s(HEADER_H + 60),
                              text=self.fit(self.error, self.f_meta, W - self.s(40)),
                              font=self.f_meta, fill=MUTE)
            else:
                c.create_text(W / 2, self.s(HEADER_H + 34), text="现在没有正在进行的任务",
                              font=self.f_big, fill=MID)
                c.create_text(W / 2, self.s(HEADER_H + 60), text="Agent 一开工，这里就会多出一行",
                              font=self.f_meta, fill=MUTE)
        else:
            for i, task in enumerate(visible):
                self.draw_row(task, i, now)
            if len(tasks) > MAX_ROWS:
                c.create_text(W - self.s(16), self.s(HEADER_H + len(visible) * ROW_H - 8),
                              text=f"{self.offset + 1}-{self.offset + len(visible)} / {len(tasks)}",
                              anchor="e", font=self.f_small, fill=MUTE)

        # ---- 页脚 ----
        foot_y = H - self.s(FOOTER_H)
        c.create_line(self.s(14), foot_y, W - self.s(14), foot_y, fill=LINE)
        if self.notice:
            foot_text = self.notice
            foot_color = ACCENT if ("失败" in self.notice or "错误" in self.notice) else MID
        elif self.error:
            foot_text = "读取失败：" + self.error
            foot_color = ACCENT
        elif self.payload:
            stamp = time.strftime("%H:%M:%S", time.localtime(self.payload["generated_at"]))
            foot_text = f"更新 {stamp}"
            foot_color = MUTE
        else:
            foot_text = "正在读取…"
            foot_color = MUTE
        c.create_text(self.s(14), foot_y + self.s(FOOTER_H / 2),
                      text=self.fit(foot_text, self.f_small, W - self.s(90)),
                      anchor="w", font=self.f_small, fill=foot_color)
        tag = "btn:web"
        self.tag_actions[tag] = ("web", None)
        c.create_text(W - self.s(14), foot_y + self.s(FOOTER_H / 2), text="便签墙",
                      anchor="e", font=self.f_small, fill="#7a5c12", tags=(tag,))

    def draw_row(self, task, index, now):
        c = self.canvas
        y0 = HEADER_H + index * ROW_H
        row_tag = f"row{index}"
        self.tag_actions[row_tag] = ("row", task)
        jumpable = bool(task.get("jumpable"))
        row_bg = c.create_rectangle(
            0, self.s(y0), self.s(W_FULL), self.s(y0 + ROW_H),
            fill="", outline="", tags=(row_tag,),
        )
        c.tag_lower(row_bg)

        waiting = task["status"] == "waiting"
        color = ACCENT if waiting else OK
        dot_r = self.s(4)
        cy = self.s(y0 + 18)
        c.create_oval(self.s(16) - dot_r, cy - dot_r, self.s(16) + dot_r, cy + dot_r,
                      fill=color, outline="", tags=(row_tag,))

        text_max = self.s(W_FULL - 30 - (86 if jumpable else 48))
        line1 = self.fit(task["text"], self.f_row, text_max)
        c.create_text(self.s(30), self.s(y0 + 10), text=line1, anchor="nw",
                      font=self.f_row, fill=INK, tags=(row_tag,))

        if task.get("manual"):
            status_label = "手动"
            status_color = MUTE
        elif waiting:
            status_label = "等你回复"
            status_color = ACCENT
        else:
            status_label = "进行中"
            status_color = OK
        prefix = status_label + " · "
        c.create_text(self.s(30), self.s(y0 + 32), text=prefix, anchor="nw",
                      font=self.f_meta, fill=status_color, tags=(row_tag,))
        prefix_w = self.f_meta.measure(prefix)
        meta_parts = [task.get("agent") or "Agent"]
        if task.get("project"):
            meta_parts.append(task["project"])
        meta_parts.append(ago(task.get("active_ts") or task["ts"], now))
        meta = self.fit(" · ".join(meta_parts), self.f_meta, max(self.s(40), text_max - prefix_w))
        c.create_text(self.s(30) + prefix_w, self.s(y0 + 32), text=meta, anchor="nw",
                      font=self.f_meta, fill=MUTE, tags=(row_tag,))

        btn_cy = self.s(y0 + ROW_H / 2)
        r = self.s(13)
        done_tag = f"done{index}"
        self.tag_actions[done_tag] = ("done", task)
        dx = self.s(W_FULL - 28)
        c.create_oval(dx - r, btn_cy - r, dx + r, btn_cy + r, fill=CHIP, outline="",
                      tags=(done_tag,))
        c.create_text(dx, btn_cy, text="✓", font=self.f_icon, fill=OK, tags=(done_tag,))
        if jumpable:
            jump_tag = f"jump{index}"
            self.tag_actions[jump_tag] = ("jump", task)
            jx = self.s(W_FULL - 62)
            c.create_oval(jx - r, btn_cy - r, jx + r, btn_cy + r, fill=CHIP, outline="",
                          tags=(jump_tag,))
            c.create_text(jx, btn_cy, text="↗", font=self.f_icon, fill="#1d4ed8",
                          tags=(jump_tag,))

        if index < MAX_ROWS - 1:
            c.create_line(self.s(14), self.s(y0 + ROW_H), self.s(W_FULL - 14), self.s(y0 + ROW_H),
                          fill=LINE, tags=(row_tag,))

    # ------------------------------------------------------------ 交互

    def tags_at(self, x, y):
        items = self.canvas.find_overlapping(x, y, x, y)
        for item in reversed(items):
            tags = self.canvas.gettags(item)
            for t in tags:
                if t in self.tag_actions:
                    return t
        if self.hidden and self.dock:
            return "tab"
        if self.collapsed:
            return "act:expand"
        return ""

    def on_hover(self, event):
        tag = self.tags_at(event.x, event.y)
        action = self.tag_actions.get(tag, ("", None))[0]
        hand = ("jump", "done", "row", "refresh", "collapse", "close", "web",
                "expand", "pin", "expandtab")
        cursor = "hand2" if action in hand else ""
        if self.canvas.cget("cursor") != cursor:
            self.canvas.configure(cursor=cursor)
        row = tag if tag.startswith("row") else ""
        if row != self.hover:
            self.hover = row
            self.paint_hover()

    def paint_hover(self):
        for i in range(MAX_ROWS):
            tag = f"row{i}"
            if tag not in self.tag_actions:
                continue
            for item in self.canvas.find_withtag(tag):
                if self.canvas.type(item) == "rectangle":
                    self.canvas.itemconfigure(item, fill=HOVER if tag == self.hover else "")

    def on_press(self, event):
        if self.anim:
            self.finish_anim()
        self.press = (event.x_root, event.y_root, self.root.winfo_x(), self.root.winfo_y())
        self.moved = False

    def on_drag(self, event):
        if not self.press:
            return
        dx = event.x_root - self.press[0]
        dy = event.y_root - self.press[1]
        if not self.moved and abs(dx) + abs(dy) < 4:
            return
        if self.hidden:
            # 从贴边标签直接拖走：先展开成整卡，再接着拖
            self.hidden = False
            self.hover_since = 0.0
            self.redraw()
            self.press = (event.x_root, event.y_root, self.root.winfo_x(), self.root.winfo_y())
            self.moved = True
            return
        self.moved = True
        nx, ny = self.press[2] + dx, self.press[3] + dy
        self.pos = (nx, ny)
        w = self.s(W_COLLAPSED if self.collapsed else W_FULL)
        h = self.rect[3] if self.rect else self.s(H_COLLAPSED)
        self.apply_geometry(w, h, nx, ny)

    def on_release(self, event):
        press, self.press = self.press, None
        if press is None:
            return
        if self.moved:
            if not self.hidden:
                self.snap_after_drag()
            return
        tag = self.tags_at(event.x, event.y)
        action, task = self.tag_actions.get(tag, ("", None))
        if action == "expandtab":
            self.hover_since = 0.0
            self.expand_from_edge()
        elif action == "expand":
            self.collapsed = False
            self.save_pos()
            self.redraw()
        elif action == "collapse":
            self.collapsed = True
            self.hidden = False
            self.save_pos()
            self.redraw()
        elif action == "pin":
            self.pinned = not self.pinned
            self.save_pos()
            self.redraw()
            self.set_notice("已固定，不再自动隐藏" if self.pinned else "已取消固定")
        elif action == "close":
            self.root.destroy()
        elif action == "refresh":
            self.wake.set()
            self.set_notice("正在刷新…")
        elif action == "web":
            threading.Thread(target=self.open_web, daemon=True).start()
        elif action == "jump" and task:
            self.set_notice("正在跳到 " + (task.get("agent") or "Agent") + "…")
            threading.Thread(target=self.do_jump, args=(task,), daemon=True).start()
        elif action == "row" and task:
            if task.get("jumpable"):
                self.set_notice("正在跳到 " + (task.get("agent") or "Agent") + "…")
                threading.Thread(target=self.do_jump, args=(task,), daemon=True).start()
        elif action == "done" and task:
            threading.Thread(target=self.do_action, args=("done", task), daemon=True).start()

    def snap_after_drag(self):
        if self.collapsed:
            self.pos = (self.root.winfo_x(), self.root.winfo_y())
            self.save_pos()
            return
        w, h = self.rect[2], self.rect[3]
        x, y = self.root.winfo_x(), self.root.winfo_y()
        wa = self.work_area()
        dist = {
            "left": x - wa[0],
            "right": wa[2] - (x + w),
            "top": y - wa[1],
            "bottom": wa[3] - (y + h),
        }
        best = min(dist, key=dist.get)
        if dist[best] <= self.s(SNAP_DIST):
            self.dock = best
            if best == "left":
                x = wa[0]
            elif best == "right":
                x = wa[2] - w
            elif best == "top":
                y = wa[1]
            else:
                y = wa[3] - h
        else:
            self.dock = ""
        self.pos = (x, y)
        self.hide_since = 0.0
        self.redraw()
        self.save_pos()

    def on_menu(self, event):
        tag = self.tags_at(event.x, event.y)
        action, task = self.tag_actions.get(tag, ("", None))
        if action != "row" or not task:
            return
        menu = tk.Menu(self.root, tearoff=0)
        if task.get("jumpable"):
            menu.add_command(label=f"跳到 {task.get('agent') or 'Agent'}",
                             command=lambda: threading.Thread(
                                 target=self.do_jump, args=(task,), daemon=True).start())
        menu.add_command(label="复制任务文本",
                         command=lambda: (self.root.clipboard_clear(),
                                          self.root.clipboard_append(task["text"]),
                                          self.set_notice("已复制任务文本")))
        menu.add_command(label="标记完成",
                         command=lambda: threading.Thread(
                             target=self.do_action, args=("done", task), daemon=True).start())
        menu.add_command(label="忽略这条",
                         command=lambda: threading.Thread(
                             target=self.do_action, args=("ignore", task), daemon=True).start())
        self.menu_open = True
        try:
            menu.tk_popup(event.x_root, event.y_root)
        finally:
            menu.grab_release()
            self.menu_open = False

    def on_wheel(self, event):
        if self.collapsed or self.hidden or not self.payload:
            return
        total = len(self.payload.get("tasks", []))
        max_off = max(0, total - MAX_ROWS)
        if max_off <= 0:
            return
        step = -1 if event.delta > 0 else 1
        new_off = max(0, min(max_off, self.offset + step))
        if new_off != self.offset:
            self.offset = new_off
            self.redraw()

    def run(self):
        self.root.mainloop()


if __name__ == "__main__":
    TaskCard().run()
