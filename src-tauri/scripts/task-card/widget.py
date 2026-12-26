#!/usr/bin/env python3
"""任务便签 · 桌面常驻卡片（tkinter，零第三方依赖）。

任务停止活动后保留为待验收，直到用户勾选或忽略。
每行可以直接跳到对应的 Agent（复用 AgentFind 的 /api/open），也可以勾完成 / 忽略。
窗口置顶、可拖动；贴边后移开鼠标自动隐藏，悬停展开。可在设置中开启贴边提示条。
数据抽取和用户状态都复用 app.py；位置 / 吸附 / 固定状态保存在 data/widget.json。
"""
from __future__ import annotations

import ctypes
import json
import math
import queue
import socket
import sys
import threading
import time
import tkinter as tk
import tkinter.font as tkfont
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
REVIEW = "#a15c0b"
FONT = "Microsoft YaHei UI"
REFRESH_SECONDS = 4
MAX_ROWS = 6

W_FULL = 396
HEADER_H = 44
ROW_H = 58
FOOTER_H = 30
EMPTY_H = 96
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


class RefreshIcon:
    """按设备像素绘制同心圆弧。只更新小位图，不卡住列表或挪动按钮。"""
    def __init__(self, root, size):
        self.image = tk.PhotoImage(master=root, width=size, height=size)
        self.idle = tk.PhotoImage(master=root, width=size, height=size)
        self.header = f"P6 {size} {size} 255\n".encode("ascii")
        self.bg = bytes.fromhex(CARD_BG[1:])
        self.blank = self.bg * (size * size)
        self.blue = self.palette("#2563eb")
        self.ring = []
        self.radius = size * 0.34
        self.half = size * 0.057
        idle = bytearray(self.blank)
        muted = self.palette(MUTE)
        for i in range(size * size):
            x = i % size + .5 - size / 2
            y = i // size + .5 - size / 2
            d = abs(math.hypot(x, y) - self.radius)
            a = math.atan2(y, x) % math.tau
            if d <= self.half + .5:
                self.ring.append((3*i, x, y, a, self.coverage(d)))
            # 静态图标的缺口和箭头共用圆弧的半径。
            if .32 <= a <= math.tau - .52:
                idle[3*i:3*i+3] = muted[self.coverage(d)]
            u, v = x - self.radius, y + size * .09
            arrow = max(v, -v - size*.23, abs(u) + .66*v)
            if arrow < .5:
                idle[3*i:3*i+3] = muted[round(min(1., .5-arrow)*255)]
        self.idle.configure(data=self.header + bytes(idle), format="PPM")
        self.draw(0)

    def palette(self, color):
        rgb = bytes.fromhex(color[1:])
        return [bytes(round(b+(c-b)*n/255) for b, c in zip(self.bg, rgb)) for n in range(256)]

    def coverage(self, distance):
        return round(255 * min(1., max(0., self.half + .5 - distance)))

    def draw(self, elapsed):
        # 按真实时间推进，不累计定时器误差。圆头、抗锯齿、浅色底环。
        head = math.tau * (elapsed / .88 - .25)
        span = math.tau * .68
        ends = [(self.radius*math.cos(t), self.radius*math.sin(t)) for t in (head, head-span)]
        pixels = bytearray(self.blank)
        for i, x, y, a, cover in self.ring:
            if (head - a) % math.tau > span:
                cap = min(math.hypot(x-u, y-v) for u, v in ends)
                cover = max(round(cover*.16), self.coverage(cap))
            pixels[i:i+3] = self.blue[cover]
        self.image.configure(data=self.header + bytes(pixels), format="PPM")


def action_icon(root, size, kind, selected=False):
    """只在启动时按 DPI 绘制一组抗锯齿小图标，避免依赖系统符号字体。"""
    ink, paper = {
        "star": ("#a96705", "#ffedbe") if selected else ("#8a785e", "#f6f1e7"),
        "later": ("#245ac6", "#dce9ff") if selected else ("#536680", "#eef1f5"),
        "done": ("#18744a", "#e5f3e9"),
    }[kind]
    fg, bg = bytes.fromhex(ink[1:]), bytes.fromhex(paper[1:])
    outside = bytes.fromhex(CARD_BG[1:])
    if kind == "star":
        pts = [(r*math.sin(i*math.pi/5), -r*math.cos(i*math.pi/5)) for i in range(10)
               for r in (7.2 if i%2==0 else 3.45,)]
        pts.append(pts[0])
    elif kind == "later":
        pts = [(0, -3.6), (0, 0), (2.8, 1.7)]
    else:
        pts = [(-5.4, .2), (-1.6, 4.1), (5.6, -4.2)]

    def hit(x, y):
        if kind == "later" and abs(math.hypot(x, y)-6.0) < .78:
            return True
        inside = False
        for (a,b), (c,d) in zip(pts, pts[1:]):
            u, v = c-a, d-b
            t = min(1, max(0, ((x-a)*u+(y-b)*v)/(u*u+v*v)))
            if (x-a-t*u)**2 + (y-b-t*v)**2 <= (.94 if kind=="done" else .72)**2:
                return True
            if (b>y) != (d>y) and x < a+(y-b)*u/v:
                inside = not inside
        return kind == "star" and selected and inside

    data = bytearray(f"P6 {size} {size} 255\n".encode("ascii"))
    for j in range(size):
        for i in range(size):
            radius = math.hypot(i+.5-size/2, j+.5-size/2)
            rim = max(0., min(1., size/2-radius))
            coverage = 0
            if radius < size*.34:
                coverage = sum(hit((i+dx)*26/size-13, (j+dy)*26/size-13)
                               for dx in (.125,.375,.625,.875)
                               for dy in (.125,.375,.625,.875))/16
            data.extend(round(o*(1-rim)+rim*(b+(f-b)*coverage)) for o,b,f in zip(outside,bg,fg))
    return tk.PhotoImage(master=root, data=bytes(data), format="PPM")


class TaskCard:
    def __init__(self):
        # 重启时等待旧实例释放自身端口。占用者身份未知，不接管它。
        self.lock_sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        for attempt in range(16):
            try:
                self.lock_sock.bind(("127.0.0.1", LOCK_PORT))
                break
            except OSError:
                if attempt == 15:
                    print("occupied", flush=True)
                    raise SystemExit(1)
                time.sleep(0.1)
        self.lock_sock.listen(1)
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
        self.f_tab = tkfont.Font(family=FONT, size=9)
        self.f_icon = tkfont.Font(family="Segoe UI Symbol", size=10)
        self.f_big = tkfont.Font(family=FONT, size=11, weight="bold")

        self.payload = None
        self.error = ""
        self.notice = ""
        self.notice_until = 0.0
        self.jump_pending = False
        self.hover = ""
        self.parked_only = False
        self.offset = 0
        self.tag_actions = {}
        self.geom = None
        self.rect = None
        self.press = None
        self.moved = False
        self.edge_hint = False
        self.pinned = False
        self.dock = ""          # "" | left | right | top | bottom
        self.hidden = False
        self.pos = None
        self.last_full_h = 300
        self.hover_since = 0.0
        self.hide_since = 0.0
        self.menu_open = False
        self.anim = None
        self.pending_redraw = False
        self.queue = queue.Queue()
        self.requests = queue.Queue()
        self.refresh_start = None
        self.refresh_result = None
        self.spinner = RefreshIcon(self.root, self.s(16))
        self.icons = {(kind,on): action_icon(self.root, self.s(26), kind, on)
                      for kind in ("star", "later", "done")
                      for on in ((False,) if kind=="done" else (False, True))}
        self.wall = None
        # 悬停浮框（显示全称）与「先后提问」级联面板，都是独立的无边框置顶窗口。
        self.tip = None
        self.tip_label = None
        self.tip_key = ""
        self.tip_since = 0.0
        self.sub = None
        self.sub_text = None
        self.sub_id = ""

        self.width = self.preferred_w = W_FULL
        self.fixed_h = 0  # 0 随任务数变化
        self.capacity = MAX_ROWS
        self.peek_task = None
        self.resize_edge = ""
        self.apply_style({})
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
        threading.Thread(target=self.control, daemon=True).start()
        self.root.after_idle(lambda: print("ready", flush=True))
        self.root.after(80, self.pump)
        self.root.after(150, self.edge_tick)

    # ------------------------------------------------------------ 尺寸与位置

    def s(self, v: float) -> int:
        return int(round(v * self.scale))

    def apply_style(self, style):
        family = {"yahei": FONT, "song": "SimSun", "hei": "SimHei",
                  "kai": "KaiTi", "deng": "DengXian"}.get(str(style.get("family")), FONT)
        pt = style.get("size", 10)
        pt = min(16, max(8, pt)) if type(pt) is int else 10
        space = {"compact": -8, "loose": 10}.get(str(style.get("spacing")), 0)
        for font, size in ((self.f_title, pt), (self.f_row, pt), (self.f_meta, pt-1),
                           (self.f_small, pt-1), (self.f_big, pt+1)):
            font.configure(family=family, size=size)
        def height(font):
            return math.ceil(font.metrics("linespace") / self.scale)
        self.head_h = max(HEADER_H, height(self.f_title)+14)
        self.foot_h = max(FOOTER_H, height(self.f_small)+10)
        self.meta_y = max(20, height(self.f_row)+2)
        self.row_h = max(ROW_H+space, self.meta_y + height(self.f_meta)+8+max(0,space))
        self.top_pad = max(4, (self.row_h-self.meta_y-height(self.f_meta)+1)//2)
        self.min_w = max(300, 150 + math.ceil(self.f_meta.measure("稍后 明天 09:00 · 等你回复")/self.scale))
        self.min_h = self.head_h+self.foot_h+self.row_h+1

    def resize_at(self, x, y):
        if self.hidden or not self.rect or self.anim:
            return ""
        _, _, w, h = self.rect
        border, corner = self.s(6), self.s(15)
        dx, dy = min(x, w-x), min(y, h-y)
        if min(dx, dy) > border and max(dx, dy) > corner:
            return ""
        vertical = ("n" if y<h/2 else "s") if dy<=corner else ""
        horizontal = ("w" if x<w/2 else "e") if dx<=corner else ""
        return vertical+horizontal

    def resize_by(self, dx, dy):
        edge = self.resize_edge
        x, y, w, h = self.resize_start
        l, t, r, b = self.resize_area
        # 用按下时的矩形计算，拖过最小尺寸后反向拖动不会累积舍入误差。
        if "w" in edge or "e" in edge:
            new_w = w-dx if "w" in edge else w+dx
            limit = x+w-l if "w" in edge else r-x
            self.preferred_w = max(self.min_w, min(round(new_w/self.scale), math.floor(limit/self.scale)))
            if "w" in edge:
                x += w-self.s(self.preferred_w)
        if "n" in edge or "s" in edge:
            new_h = h-dy if "n" in edge else h+dy
            limit = y+h-t if "n" in edge else b-y
            self.fixed_h = max(self.min_h, min(round(new_h/self.scale), math.floor(limit/self.scale)))
            if "n" in edge:
                y += h-self.s(self.fixed_h)
        if self.dock and {"left":"w","right":"e","top":"n","bottom":"s"}[self.dock] in edge:
            self.dock = ""
        self.pos = (x, y)
        self.redraw()

    def load_pos(self):
        try:
            data = json.loads(POS_FILE.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return
        if not isinstance(data, dict):
            return
        w, h = data.get("width"), data.get("height")
        if type(w) is int and 0 < w <= 32768:
            self.preferred_w = w
        if type(h) is int and 0 <= h <= 32768:
            self.fixed_h = h
        self.pinned = bool(data.get("pinned"))
        dock = data.get("dock")
        if dock in ("left", "right", "top", "bottom"):
            self.dock = dock
        if isinstance(data.get("x"), int) and isinstance(data.get("y"), int):
            self.pos = (data["x"], data["y"])

    def save_pos(self):
        x, y = self.pos if self.pos else (self.root.winfo_x(), self.root.winfo_y())
        try:
            POS_FILE.parent.mkdir(parents=True, exist_ok=True)
            temp = POS_FILE.with_suffix(".tmp")
            temp.write_text(json.dumps({
                "width": self.preferred_w, "height": self.fixed_h,
                "x": int(x), "y": int(y),
                "pinned": self.pinned, "dock": self.dock,
            }, ensure_ascii=False), encoding="utf-8")
            temp.replace(POS_FILE)
        except OSError:
            self.set_notice("保存失败，重开后将沿用上次的尺寸和位置")

    def work_area(self):
        try:
            cx = self.root.winfo_x() + max(1, self.root.winfo_width()) // 2
            cy = self.root.winfo_y() + max(1, self.root.winfo_height()) // 2
        except tk.TclError:
            cx = cy = 0
        # 收回动画可能跨过两个显示器的交界，热区始终属于原来的屏幕。
        if self.pos and (self.hidden or not self.moved or self.resize_edge):
            cx = self.pos[0] + self.s(self.width) // 2
            cy = self.pos[1] + self.s(self.last_full_h) // 2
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

    def control(self):
        try:
            for line in iter(sys.stdin.buffer.raw.readline, b""):
                line = line.decode("ascii")
                if line.strip() == "close":
                    break
                if line.startswith("style "):
                    try:
                        style = json.loads(line[6:])
                        if isinstance(style, dict):
                            self.queue.put(("style", style))
                    except ValueError:
                        continue
                if line.strip() in ("reset", "reset_size", "wall", "hint_on", "hint_off"):
                    self.queue.put(("control", line.strip()))
        finally:
            self.queue.put(("control", "close"))

    def worker(self):
        manual = False
        while True:
            try:
                payload = app.live_payload(force=manual)
                self.queue.put(("manual" if manual else "data", payload))
            except Exception as e:
                self.queue.put(("manual_error" if manual else "error", str(e)))
            try:
                manual = self.requests.get(timeout=REFRESH_SECONDS)
            except queue.Empty:
                manual = False

    def refresh(self):
        if self.refresh_start is not None:
            return
        self.refresh_start = time.monotonic()
        self.notice = ""
        self.redraw()
        self.spin()
        self.requests.put(True)

    def spin(self):
        elapsed = time.monotonic() - self.refresh_start
        if self.refresh_result is not None and elapsed >= 0.55:
            message = self.refresh_result
            self.refresh_start = self.refresh_result = None
            self.set_notice(message)
            return
        if not self.hidden:
            self.spinner.draw(elapsed)
        self.root.after(16, self.spin)

    def pump(self):
        dirty = False
        try:
            while True:
                kind, val = self.queue.get_nowait()
                if kind == "style":
                    self.apply_style(val)
                    dirty = True
                    continue
                if kind == "control":
                    if val == "reset_size":
                        self.finish_anim()
                        self.preferred_w, self.fixed_h = W_FULL, 0
                        self.redraw()
                        self.save_pos()
                        self.set_notice("已恢复默认宽度和自动高度")
                        continue
                    if val == "close":
                        self.root.destroy()
                        return
                    if val == "wall":
                        self.open_web()
                    if val in ("hint_on", "hint_off"):
                        self.edge_hint = val == "hint_on"
                        if self.hidden:
                            self.redraw()
                    if val == "reset":
                        self.finish_anim()
                        self.dock = ""
                        self.hidden = False
                        self.pos = None
                        self.redraw()
                        self.save_pos()
                    continue
                if kind in ("data", "manual"):
                    self.error = val.get("index_error", "")
                    if kind == "manual":
                        self.refresh_result = "刷新失败：" + self.error if self.error else "已刷新 · " + time.strftime("%H:%M:%S")
                    self.payload = val
                    max_off = max(0, len(val.get("tasks", [])) - self.capacity)
                    self.offset = max(0, min(self.offset, max_off))
                    dirty = True
                elif kind in ("error", "manual_error"):
                    if kind == "manual_error":
                        self.refresh_result = "刷新失败：" + val
                    self.error = val
                    dirty = True
                elif kind == "focus_top":
                    self.offset = 0
                    dirty = True
                elif kind == "jump":
                    self.jump_pending = False
                    self.set_notice(val[0])
                    if not val[1]:
                        self.notice_until = float("inf")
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

    def do_action(self, op: str, task: dict, when=None):
        try:
            res = app.apply_action({"op": op, "id": task.get("id", ""), "when": when})
        except (OSError, ValueError) as exc:
            self.queue.put(("notice", "保存失败：" + str(exc)))
            return
        if res.get("ok"):
            msg = {"done": "已验收，可在便签墙恢复", "ignore": "已忽略，可在便签墙恢复",
                   "pin": "已标重点，恢复处理后排在前面" if task.get("parked") or task.get("snooze_until") else "已标重点，排在前面",
                   "unpin": "已取消重点", "snooze": "已移到末尾，到时自动恢复排序",
                   "park": "已暂放，点底部暂放可查看", "resume": "已恢复排序"}
            if op == "pin" and not task.get("parked") and not task.get("snooze_until"):
                self.queue.put(("focus_top", None))
            self.queue.put(("notice", msg[op]))
        else:
            self.queue.put(("notice", "操作失败：" + str(res.get("error", ""))))
        self.requests.put(False)

    def start_jump(self, task: dict):
        if self.jump_pending:
            return
        self.jump_pending = True
        self.set_notice("正在定位 " + (task.get("agent") or "Agent") + "…")
        self.notice_until = float("inf")
        threading.Thread(target=self.do_jump, args=(task,), daemon=True).start()

    def do_jump(self, task: dict):
        try:
            res = app.jump_to_agent(task.get("sid", ""))
            ok = bool(res.get("ok"))
            message = res.get("text") if ok else str(res.get("error") or "未确认目标会话")
        except Exception:
            ok, message = False, "会话服务异常，未能确认跳转"
        self.queue.put(("jump", (message or "已发送会话请求", ok)))

    def open_web(self):
        try:
            if self.wall is None:
                self.wall = app.ThreadingHTTPServer(("127.0.0.1", 0), app.Handler)
                threading.Thread(target=self.wall.serve_forever, daemon=True).start()
            print("wall", self.wall.server_port, flush=True)
        except OSError as e:
            self.set_notice("打开便签墙失败：" + str(e))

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
        self.hide_tip()
        self.close_sub()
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
        self.hide_tip()
        if not self.hidden and hasattr(self, "footer"):
            self.canvas.itemconfigure("help", text=self.footer)
        if self.hidden or self.anim or self.pinned or not self.dock:
            return
        self.root.after(int(HIDE_DELAY * 1000), self.check_hide)

    def check_hide(self):
        if self.hidden or self.anim or self.pinned or not self.dock:
            return
        if self.press is not None or self.menu_open or self.sub_id:
            return
        if not self.pointer_inside(0):
            self.hide_to_edge()

    def edge_tick(self):
        now = time.time()
        inside = self.pointer_inside(0)
        hot = self.pointer_inside(self.s(2))
        # 展开面板开着时鼠标可能停在面板上，不能因此判定「离开卡片」而收起来。
        busy = self.press is not None or self.menu_open or bool(self.sub_id)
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
            can_hide = bool(self.dock) and not self.pinned and not busy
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

    # ------------------------------------------------------------ 浮框与级联面板

    def row_label(self, task: dict) -> str:
        """行首显示的短名：优先用客户端里的会话名，否则用指令原文。"""
        title = task.get("session_title") or ""
        if 6 <= len(title) and not app.GENERIC_TITLE_RE.match(title):
            return title
        return task["text"]

    def ensure_tip(self):
        if self.tip is None:
            self.tip = tk.Toplevel(self.root)
            self.tip.overrideredirect(True)
            self.tip.attributes("-topmost", True)
            self.tip.configure(bg="#d8d0c0")
            self.tip_label = tk.Label(self.tip, bg="#ffffff", fg=INK, font=self.f_meta,
                                      justify="left", anchor="w", padx=9, pady=7, bd=0,
                                      wraplength=self.s(430))
            self.tip_label.pack(padx=1, pady=1)
            self.tip.withdraw()

    def show_tip(self, text: str, x_root: int, y_root: int):
        if not text:
            return self.hide_tip()
        self.ensure_tip()
        self.tip_label.configure(text=text)
        self.tip.update_idletasks()
        w, h = self.tip.winfo_reqwidth(), self.tip.winfo_reqheight()
        l, t, r, b = self.work_area()
        x = min(max(l, x_root + self.s(14)), max(l, r - w))
        y = y_root + self.s(18)
        if y + h > b:
            y = max(t, y_root - h - self.s(8))
        self.tip.geometry(f"{w}x{h}+{x}+{y}")
        self.tip.deiconify()

    def hide_tip(self):
        self.tip_key = ""
        self.tip_since = 0.0
        if self.tip is not None:
            self.tip.withdraw()

    def open_sub(self, task: dict, index: int):
        """点 > 展开：像浏览器书签的级联菜单一样，在行旁列出先后提过的每一个问题。"""
        self.close_sub()
        hist = task.get("history") or []
        if not hist:
            return
        win = tk.Toplevel(self.root)
        win.overrideredirect(True)
        win.attributes("-topmost", True)
        win.configure(bg="#d8d0c0")
        inner = tk.Frame(win, bg="#ffffff")
        inner.pack(padx=1, pady=1, fill="both", expand=True)
        head = tk.Label(inner, text=f"先后提问 {len(hist)} 条", bg="#ffffff", fg=MUTE,
                        font=self.f_small, anchor="w", padx=10, pady=6)
        head.pack(fill="x")
        tk.Frame(inner, bg=LINE, height=1).pack(fill="x")
        body = tk.Text(inner, bg="#ffffff", fg=INK, font=self.f_meta, bd=0,
                       highlightthickness=0, wrap="word", width=46,
                       height=min(len(hist), 8), padx=10, pady=8, cursor="arrow",
                       spacing1=2, spacing3=7)
        bar = tk.Scrollbar(inner, command=body.yview, bd=0, highlightthickness=0,
                           bg="#f1e9d8", troughcolor="#ffffff", width=10)
        body.configure(yscrollcommand=bar.set)
        bar.pack(side="right", fill="y")
        body.pack(side="left", fill="both", expand=True)
        for i, item in enumerate(hist, 1):
            ts = float(item.get("ts") or 0)
            stamp = time.strftime("%m-%d %H:%M", time.localtime(ts)) if ts else ""
            body.insert("end", f"{i}. ", "num")
            body.insert("end", item.get("text") or "", "txt")
            body.insert("end", f"   {stamp}\n", "ts")
        body.tag_configure("num", foreground=MUTE, font=self.f_meta)
        body.tag_configure("ts", foreground=MUTE, font=self.f_small)
        body.configure(state="disabled")
        win.update_idletasks()
        w, h = win.winfo_reqwidth(), win.winfo_reqheight()
        l, t, r, b = self.work_area()
        x = self.root.winfo_x() + self.s(self.width) + self.s(6)
        if x + w > r:
            x = self.root.winfo_x() - w - self.s(6)
        y = self.root.winfo_y() + self.s(self.head_h + index * self.row_h)
        y = min(max(t, y), max(t, b - h))
        win.geometry(f"{w}x{h}+{max(l, x)}+{y}")
        self.sub, self.sub_text, self.sub_id = win, body, task.get("id") or ""

    def close_sub(self):
        self.sub_id = ""
        if self.sub is not None:
            try:
                self.sub.destroy()
            except tk.TclError:
                pass
        self.sub, self.sub_text = None, None

    def redraw(self):
        if self.anim:
            self.pending_redraw = True
            return
        c = self.canvas
        c.delete("all")
        self.tag_actions = {}
        self.hover = ""
        tasks = (self.payload or {}).get("tasks", [])
        # 展开的面板对应的任务已经不在列表里（验收/忽略/换页）就收掉。
        if self.sub_id and not any(t.get("id") == self.sub_id for t in tasks):
            self.close_sub()
        # 隐藏时用透明热区轮询鼠标，既不留色条，也不拦截底下窗口的点击。
        self.root.attributes("-alpha", 0.0 if self.hidden and self.dock and not self.edge_hint else 1.0)
        if self.hidden and self.dock:
            self.draw_tab(tasks)
        else:
            self.draw_full(tasks)

    def draw_tab(self, tasks):
        vertical = self.dock in ("left", "right")
        lw, lh = (TAB_W, TAB_H) if vertical else (TAB_HORIZ_W, TAB_HORIZ_H)
        if not self.edge_hint:
            lw, lh = (3, self.last_full_h) if vertical else (self.width, 3)
        W, H = self.s(lw), self.s(lh)
        wa = self.work_area()
        ex, ey = self.docked_xy(self.s(self.width), self.s(self.last_full_h))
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

        if not self.edge_hint:
            return
        c = self.canvas
        tag = "tab"
        self.tag_actions[tag] = ("expandtab", None)
        self.rrect(0, 0, W, H, self.s(10), fill=CARD_BORDER, outline="", tags=(tag,))
        self.rrect(self.s(1), self.s(1), W - self.s(1), H - self.s(1), self.s(9),
                   fill=CARD_BG, outline="", tags=(tag,))
        waiting = sum(1 for t in tasks if t["status"] == "waiting")
        running = sum(1 for t in tasks if t["status"] == "running")
        review = sum(1 for t in tasks if t["status"] == "review")
        color = ACCENT if waiting else (OK if running else REVIEW if review else MUTE)
        r = self.s(4)
        if vertical:
            cx, cy = W / 2, self.s(18)
            c.create_oval(cx - r, cy - r, cx + r, cy + r, fill=color, outline="", tags=(tag,))
            num = str(len(tasks)) if tasks else "·"
            c.create_text(cx, self.s(40), text=num, font=self.f_tab, fill=INK, tags=(tag,))
            c.create_text(cx, self.s(64), text="条", font=self.f_tab, fill=MUTE, tags=(tag,))
        else:
            cx, cy = self.s(15), H / 2
            c.create_oval(cx - r, cy - r, cx + r, cy + r, fill=color, outline="", tags=(tag,))
            label = (f"等你回复 {waiting}" if waiting else
                     (f"进行中 {running}" if running else f"待验收 {review}" if review else "暂无任务"))
            c.create_text(self.s(27), cy, text=self.fit(label, self.f_tab, W - self.s(36)),
                          anchor="w", font=self.f_tab, fill=INK, tags=(tag,))

    def draw_full(self, tasks):
        parked = [task for task in tasks if task.get("parked")]
        if self.parked_only and not parked:
            self.parked_only, self.offset = False, 0
        if self.parked_only:
            tasks = parked
        l, t, r, b = self.work_area()
        self.width = min(max(self.min_w, self.preferred_w), math.floor((r-l)/self.scale))
        chrome = self.head_h + self.foot_h + 1
        auto_h = chrome + (min(len(tasks), MAX_ROWS)*self.row_h if tasks else max(EMPTY_H, self.row_h))
        max_h = math.floor((b-t)/self.scale)
        logical_h = min(max(self.min_h, self.fixed_h or auto_h), max_h)
        self.capacity = max(1, (logical_h-chrome)//self.row_h)
        self.offset = min(self.offset, max(0, len(tasks)-self.capacity))
        visible = tasks[self.offset:self.offset + self.capacity]
        remainder = logical_h - chrome - self.capacity * self.row_h
        next_task = tasks[self.offset + self.capacity] if self.offset + self.capacity < len(tasks) else None
        self.peek_task = next_task if (remainder > 0 and next_task is not None) else None
        self.last_full_h = logical_h
        W, H = self.s(self.width), self.s(logical_h)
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
        c.create_text(self.s(34), self.s(self.head_h / 2), text="暂放清单" if self.parked_only else "任务清单",
                      anchor="w", font=self.f_title, fill=INK)
        title_w = self.f_title.measure("任务清单")
        waiting = sum(1 for t in tasks if t["status"] == "waiting")
        review = sum(1 for t in tasks if t["status"] == "review")
        count_text = f"{len(tasks)} 条" + (f" · 待验收 {review}" if review else "")
        if waiting:
            count_text += f" · 等你回复 {waiting}"
        count_x = self.s(34) + title_w + self.s(8)
        c.create_text(count_x, self.s(self.head_h / 2),
                      text=self.fit(count_text, self.f_small, self.s(self.width - 112) - count_x),
                      anchor="w", font=self.f_small, fill=ACCENT if waiting else MUTE)

        buttons = (
            ("pin", "⚑", 96, ACCENT if self.pinned else MUTE),
            ("refresh", None, 64, MUTE),
            ("close", "×", 32, MUTE),
        )
        for name, glyph, offset, color in buttons:
            tag = "btn:" + name
            self.tag_actions[tag] = (name, None)
            cx, cy = self.s(self.width - offset), self.s(self.head_h / 2)
            tags = (tag,)
            if name == "refresh":
                r = self.s(13)
                c.create_rectangle(cx-r, cy-r, cx+r, cy+r, fill=CARD_BG, outline="", tags=tags)
                c.create_image(cx, cy, image=self.spinner.image if self.refresh_start is not None else self.spinner.idle,
                               tags=(tag, "refresh-icon"))
                continue
            c.create_text(cx, cy, text=glyph, font=self.f_icon, fill=color, tags=tags)

        # ---- 行 ----
        now = time.time()
        if not visible:
            center = self.head_h + (logical_h-chrome)/2
            gap = max(12, self.meta_y/2)
            if self.error:
                c.create_text(W / 2, self.s(center - gap), text="读取本机索引失败",
                              font=self.f_big, fill=ACCENT)
                c.create_text(W / 2, self.s(center + gap),
                              text=self.fit(self.error, self.f_meta, W - self.s(40)),
                              font=self.f_meta, fill=MUTE)
            else:
                c.create_text(W / 2, self.s(center - gap), text="当前没有待处理任务",
                              font=self.f_big, fill=MID)
                c.create_text(W / 2, self.s(center + gap), text=self.fit("已验收或忽略的任务可在便签墙恢复", self.f_meta, W-self.s(24)),
                              font=self.f_meta, fill=MUTE)
        else:
            for i, task in enumerate(visible):
                self.draw_row(task, i, now)
            if self.peek_task is not None:
                # 高度未满一整行时，下一行从页脚上方逐步露出；页脚区域用内底色圆角遮罩裁掉下半部分。
                self.draw_row(self.peek_task, self.capacity, now)
                self.tag_actions["__footcover"] = ("", None)
                foot_top = H - self.s(self.foot_h)
                x1, x2, y2 = self.s(1), W - self.s(1), H - self.s(1)
                c.create_rectangle(x1, foot_top, x2, y2 - self.s(13),
                                   fill=CARD_BG, outline="", tags=("__footcover",))
                self.rrect(x1, y2 - self.s(26), x2, y2, self.s(13),
                           fill=CARD_BG, outline="", tags=("__footcover",))
        # ---- 页脚 ----
        foot_y = H - self.s(self.foot_h)
        c.create_line(self.s(14), foot_y, W - self.s(14), foot_y, fill=LINE)
        if self.refresh_start is not None:
            foot_text, foot_color = "正在刷新…", MID
        elif self.notice:
            foot_text = self.notice
            foot_color = ACCENT if ("失败" in self.notice or "错误" in self.notice) else MID
        elif self.error:
            foot_text = "读取失败：" + self.error
            foot_color = ACCENT
        elif self.payload:
            stamp = time.strftime("%H:%M:%S", time.localtime(self.payload["generated_at"]))
            page = f"{self.offset + 1}–{self.offset + len(visible)}/{len(tasks)} · " if len(tasks)>self.capacity else ""
            foot_text = page + f"更新 {stamp}" + (" · 重点 / 暂放 / 验收" if tasks else "")
            foot_color = MUTE
        else:
            foot_text = "正在读取…"
            foot_color = MUTE
        self.help_width = W - self.s(40) - self.f_small.measure("便签墙")
        if parked:
            link = "返回全部" if self.parked_only else f"暂放 {len(parked)}"
            self.tag_actions["btn:parked"] = ("parked", None)
            c.create_text(self.s(20)+self.help_width, foot_y+self.s(self.foot_h/2),
                          tags=("btn:parked",), text=link, anchor="e", font=self.f_small, fill="#245ac6")
            self.help_width -= self.f_small.measure(link) + self.s(12)
        self.footer = self.fit(foot_text, self.f_small, self.help_width)
        c.create_text(self.s(14), foot_y + self.s(self.foot_h / 2), tags=("help",),
                      text=self.footer,
                      anchor="w", font=self.f_small, fill=foot_color)
        tag = "btn:web"
        self.tag_actions[tag] = ("web", None)
        c.create_text(W - self.s(14), foot_y + self.s(self.foot_h / 2), text="便签墙",
                      anchor="e", font=self.f_small, fill="#7a5c12", tags=(tag,))

    def draw_row(self, task, index, now):
        c = self.canvas
        y0 = self.head_h + index * self.row_h
        row_tag = f"row{index}"
        self.tag_actions[row_tag] = ("row", task)
        row_bg = c.create_rectangle(
            0, self.s(y0), self.s(self.width), self.s(y0 + self.row_h),
            fill="", outline="", tags=(row_tag,),
        )
        c.tag_lower(row_bg)

        waiting = task["status"] == "waiting"
        review = task["status"] == "review"
        color = ACCENT if waiting else REVIEW if review else OK
        dot_r = self.s(4)
        cy = self.s(y0 + self.top_pad + self.meta_y/2)
        c.create_oval(self.s(16) - dot_r, cy - dot_r, self.s(16) + dot_r, cy + dot_r,
                      fill=color, outline="", tags=(row_tag,))

        text_max = self.s(self.width - 30 - 140)
        # 优先让用户认出客户端里的会话名，原始指令仍可复制或在便签墙查看。
        line1 = self.fit(self.row_label(task), self.f_row, text_max)
        c.create_text(self.s(30), self.s(y0 + self.top_pad), text=line1, anchor="nw",
                      font=self.f_row, fill=INK, tags=(row_tag,))

        if task.get("manual"):
            status_label = "手动"
            status_color = MUTE
        elif review:
            status_label = "待验收"
            status_color = REVIEW
        elif waiting:
            status_label = "等你回复"
            status_color = ACCENT
        else:
            status_label = "进行中"
            status_color = OK
        until = task.get("snooze_until")
        if task.get("parked"):
            status_label = "暂放 · " + status_label
            status_color = "#245ac6"
        elif until:
            day = "明天 " if time.localtime(until)[:3] != time.localtime(now)[:3] else ""
            status_label = "稍后 " + day + time.strftime("%H:%M", time.localtime(until)) + " · " + status_label
            status_color = "#245ac6"
        prefix = self.fit(status_label + " · ", self.f_meta, text_max)
        c.create_text(self.s(30), self.s(y0 + self.top_pad + self.meta_y), text=prefix, anchor="nw",
                      font=self.f_meta, fill=status_color, tags=(row_tag,))
        prefix_w = self.f_meta.measure(prefix)
        meta_parts = [task.get("agent") or "Agent"]
        if task.get("project"):
            meta_parts.append(task["project"])
        meta_parts.append(ago(task.get("active_ts") or task["ts"], now))
        meta = self.fit(" · ".join(meta_parts), self.f_meta, text_max - prefix_w) if text_max-prefix_w >= self.f_meta.measure("…") else ""
        c.create_text(self.s(30) + prefix_w, self.s(y0 + self.top_pad + self.meta_y), text=meta, anchor="nw",
                      font=self.f_meta, fill=MUTE, tags=(row_tag,))

        btn_cy = self.s(y0 + self.row_h / 2)
        for action, offset, selected in (("star", 92, bool(task.get("pinned"))),
                                         ("later", 60, bool(until or task.get("parked"))), ("done", 28, False)):
            tag = f"{action}{index}"
            self.tag_actions[tag] = (action, task)
            c.create_image(self.s(self.width-offset), btn_cy, image=self.icons[action, selected], tags=(tag,))

        # 同一场对话里先后提过多个问题时，给一个 > 展开；只有一个问题就不占位。
        if len(task.get("history") or []) > 1:
            tag = f"expand{index}"
            self.tag_actions[tag] = ("expand", task)
            opened = bool(self.sub_id) and task.get("id") == self.sub_id
            c.create_text(self.s(self.width - 124), btn_cy, text="‹" if opened else "›",
                          font=self.f_icon, fill=ACCENT if opened else MUTE, tags=(tag,))

        if index < self.capacity - 1 or (index == self.capacity - 1 and self.peek_task is not None):
            c.create_line(self.s(14), self.s(y0 + self.row_h), self.s(self.width - 14), self.s(y0 + self.row_h),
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
        return ""

    def on_hover(self, event):
        edge = self.resize_at(event.x, event.y)
        if edge:
            cursor = {"w":"size_we", "e":"size_we", "n":"size_ns", "s":"size_ns",
                      "ne":"size_ne_sw", "sw":"size_ne_sw", "se":"size_nw_se", "nw":"size_nw_se"}[edge]
            self.canvas.configure(cursor=cursor)
            self.canvas.itemconfigure("help", text="拖动调整尺寸")
            return
        tag = self.tags_at(event.x, event.y)
        action = self.tag_actions.get(tag, ("", None))[0]
        task = self.tag_actions.get(tag, ("", None))[1] or {}
        if not self.hidden and not self.notice and not self.error and self.refresh_start is None:
            hints = {"star": "取消重点" if task.get("pinned") else "标为重点，排到前面",
                     "later": "点击恢复，右键定时" if task.get("snooze_until") or task.get("parked") else "先放一放，右键定时",
                     "parked": "显示所有任务" if self.parked_only else "只看暂放的任务",
                     "done": "验收完成，可在便签墙恢复",
                     "expand": "收起先后提问" if self.sub_id and task.get("id") == self.sub_id else "展开这场对话里先后提过的问题",
                     "row": "点击打开原会话" if task.get("jumpable") else "手动便签，右键可管理"}
            self.canvas.itemconfigure("help", text=self.fit(hints.get(action, self.footer), self.f_small, self.help_width))
        hand = ("star", "later", "parked", "done", "refresh", "close", "web",
                "pin", "expandtab", "expand")
        cursor = "hand2" if action in hand or (action == "row" and task.get("jumpable")) else ""
        if self.canvas.cget("cursor") != cursor:
            self.canvas.configure(cursor=cursor)
        row = tag if tag.startswith("row") else ""
        if row != self.hover:
            self.hover = row
            self.paint_hover()
        # 悬停整行时稍等一下再弹白色浮框显示全称；行首没被截断就不打扰。
        if action == "row" and task:
            key = task.get("id") or ""
            if key != self.tip_key:
                self.hide_tip()
                self.tip_key = key
                self.tip_pending = (task, event.x_root, event.y_root)
                self.root.after(380, self.tip_fire)
        else:
            self.hide_tip()

    def tip_fire(self):
        pending = getattr(self, "tip_pending", None)
        if not pending or not self.tip_key or self.hidden:
            return
        task, x, y = pending
        if self.tag_actions.get(self.hover, ("", None))[1] is not task:
            return
        full = self.row_label(task)
        if self.f_row.measure(full) <= self.s(self.width - 30 - 140):
            return  # 行首已经显示全了，不需要浮框
        self.show_tip(full, x, y)

    def paint_hover(self):
        for i in range(self.capacity + (1 if self.peek_task is not None else 0)):
            tag = f"row{i}"
            if tag not in self.tag_actions:
                continue
            for item in self.canvas.find_withtag(tag):
                if self.canvas.type(item) == "rectangle":
                    self.canvas.itemconfigure(item, fill=HOVER if tag == self.hover else "")

    def on_press(self, event):
        if self.anim:
            self.finish_anim()
        self.resize_edge = self.resize_at(event.x, event.y)
        if self.resize_edge:
            self.resize_start, self.resize_area = self.rect, self.work_area()
        self.press = (event.x_root, event.y_root, self.root.winfo_x(), self.root.winfo_y())
        action, task = self.tag_actions.get(self.tags_at(event.x, event.y), ("", None))
        self.pressed_target = (action, (task or {}).get("id"))
        self.moved = False

    def on_drag(self, event):
        if not self.press:
            return
        dx = event.x_root - self.press[0]
        dy = event.y_root - self.press[1]
        if not self.moved and abs(dx) + abs(dy) < 4:
            return
        if self.resize_edge:
            self.moved = True
            self.resize_by(dx, dy)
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
        w = self.s(self.width)
        h = self.rect[3] if self.rect else self.s(self.last_full_h)
        self.apply_geometry(w, h, nx, ny)

    def on_release(self, event):
        press, self.press = self.press, None
        if press is None:
            return
        if self.resize_edge:
            self.resize_edge = ""
            if self.moved:
                self.save_pos()
            self.moved = False
            return
        if self.moved:
            if not self.hidden:
                self.snap_after_drag()
            return
        tag = self.tags_at(event.x, event.y)
        action, task = self.tag_actions.get(tag, ("", None))
        if (action, (task or {}).get("id")) != self.pressed_target:
            return  # 刷新或重新排序期间，不能误操作换到同一位置的另一条任务。
        if action == "expandtab":
            self.hover_since = 0.0
            self.expand_from_edge()
        elif action == "pin":
            self.pinned = not self.pinned
            self.save_pos()
            self.redraw()
            self.set_notice("已固定，不再自动隐藏" if self.pinned else "已取消固定")
        elif action == "close":
            self.root.destroy()
        elif action == "refresh":
            self.refresh()
        elif action == "web":
            self.open_web()
        elif action == "star" and task:
            op = "unpin" if task.get("pinned") else "pin"
            threading.Thread(target=self.do_action, args=(op, task), daemon=True).start()
        elif action == "parked":
            self.parked_only = not self.parked_only
            self.offset = 0
            self.notice = ""
            self.redraw()
        elif action == "later" and task:
            op = "resume" if task.get("parked") or task.get("snooze_until") else "park"
            threading.Thread(target=self.do_action, args=(op, task), daemon=True).start()
        elif action == "row" and task:
            if task.get("jumpable"):
                self.start_jump(task)
        elif action == "done" and task:
            threading.Thread(target=self.do_action, args=("done", task), daemon=True).start()
        elif action == "expand" and task:
            if self.sub_id and task.get("id") == self.sub_id:
                self.close_sub()
            else:
                try:
                    index = int(tag.replace("expand", ""))
                except ValueError:
                    index = 0
                self.open_sub(task, index)
            self.redraw()

    def snap_after_drag(self):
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

    def later_menu(self, event, task):
        menu = tk.Menu(self.root, tearoff=0)
        def run(op, when=None):
            threading.Thread(target=self.do_action, args=(op, task, when), daemon=True).start()
        if not task.get("parked"):
            menu.add_command(label="先放一放（不设时间）", command=lambda: run("park"))
        if task.get("parked") or task.get("snooze_until"):
            menu.add_command(label="现在处理", command=lambda: run("resume"))
            menu.add_separator()
        for label, when in (("30 分钟后", "30m"), ("2 小时后", "2h"), ("明天 09:00", "tomorrow")):
            menu.add_command(label=label, command=lambda value=when: run("snooze", value))
        self.menu_open = True
        try:
            menu.tk_popup(event.x_root, event.y_root)
        finally:
            self.menu_open = False
            menu.grab_release()
            menu.destroy()

    def on_menu(self, event):
        tag = self.tags_at(event.x, event.y)
        action, task = self.tag_actions.get(tag, ("", None))
        if action == "later" and task:
            self.later_menu(event, task)
            return
        if action != "row" or not task:
            return
        menu = tk.Menu(self.root, tearoff=0)
        if task.get("jumpable"):
            menu.add_command(label=f"跳到 {task.get('agent') or 'Agent'}",
                             command=lambda: self.start_jump(task))
        menu.add_command(label="复制任务文本",
                         command=lambda: (self.root.clipboard_clear(),
                                          self.root.clipboard_append(task["text"]),
                                          self.set_notice("已复制任务文本")))
        menu.add_command(label="验收完成",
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
        if self.hidden or not self.payload:
            return
        total = sum(1 for t in self.payload.get("tasks", []) if not self.parked_only or t.get("parked"))
        max_off = max(0, total - self.capacity)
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
    if "--managed" not in sys.argv:
        raise SystemExit("请从 AgentCockpit 打开任务卡片")
    TaskCard().run()
