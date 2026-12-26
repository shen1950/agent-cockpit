"""Offline checks for the actual Tk controller and its data source."""
import sys
import time
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src-tauri/scripts/task-card"))
import app
import widget

def index(*args):
    return [{"id": "x", "text": "demo", "agent": "agent", "project": "proj", "ts": 42}], {"id": "agentfind", "ok": True}, []

with patch.object(app, "_extract_agentfind", side_effect=index) as source, \
     patch.object(app, "_extract_agenthub", return_value=([], [], {"id":"dispatch"}, {"id":"memory"})), \
     patch.object(app, "save_state"), \
     patch.object(app, "load_state", return_value={"overrides": {}, "manual": []}), \
     patch.object(app, "agentfind_base", return_value=""):
    app.live_payload()
    app.live_payload()
    assert source.call_count == 1
    app.live_payload(force=True)
    assert source.call_count == 2
    source.side_effect = lambda *_: ([], {"id":"agentfind","ok":False,"note":"offline"}, [])
    assert app.live_payload(force=True)["index_error"] == "offline"

# 不绑定真实端口、启动后台读取或使用用户的位置文件。
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import json

with TemporaryDirectory() as temp, patch.object(widget, "POS_FILE", Path(temp) / "pos.json"), \
     patch.object(widget.socket, "socket"), patch.object(widget.threading.Thread, "start"):
    widget.POS_FILE.write_text('{"collapsed":true,"pinned":true,"x":160,"y":160}')
    card = widget.TaskCard()
    root = card.root
    root.withdraw()
    assert card.pinned and card.pos == (160, 160)
    card.save_pos()
    assert "collapsed" not in json.loads(widget.POS_FILE.read_text())
    assert set(t for t in card.tag_actions if t.startswith("btn:")) == {"btn:close","btn:refresh","btn:pin","btn:web"}

# 四边默认完全透明，控制指令到达后原地切换，悬停和恢复都能找回。
def command(op):
    card.queue.put(("control", op))
    with patch.object(root, "after"):
        card.pump()

card.pinned = False
for edge in ("left", "right", "top", "bottom"):
    card.dock, card.hidden = edge, True
    card.redraw()
    assert float(root.attributes("-alpha")) == 0 and not card.canvas.find_all()
    assert min(card.rect[2:]) == card.s(3)
    command("hint_on")
    assert float(root.attributes("-alpha")) == 1 and card.canvas.find_withtag("tab")
    command("hint_off")
    assert float(root.attributes("-alpha")) == 0 and not card.canvas.find_all()
    card.hover_since = time.time() - 1
    with patch.object(card, "pointer_pos", return_value=card.rect[:2]), patch.object(root, "after"):
        card.edge_tick()
        card.finish_anim()
    assert not card.hidden and float(root.attributes("-alpha")) == 1
    assert card.canvas.find_withtag("refresh-icon")
card.hidden = True
card.redraw()
with patch.object(card, "save_pos"):
    command("reset")
assert not card.dock and not card.hidden and float(root.attributes("-alpha")) == 1

# 抽查每一档缩放同心、等径，四个方向的轨道均存在。
for size in (16, 20, 24, 32):
    icon = widget.RefreshIcon(root, size)
    mid = size // 2
    for t in (0, .22, .44, .66):
        icon.draw(t)
        assert icon.image.get(mid,mid) == tuple(icon.bg)
        points = [i for i in range(size) if icon.image.get(mid,i) != tuple(icon.bg)]
        assert min(points) + max(points) == size - 1

for fail in (False, True):
    x, y = card.canvas.coords("refresh-icon")
    event = SimpleNamespace(x=x, y=y, x_root=x, y_root=y)
    for _ in range(2):
        card.on_press(event)
        card.on_release(event)
    assert card.requests.get_nowait() is True and card.requests.empty()
    started = card.refresh_start
    card.queue.put(("data", {"tasks":[]}))
    with patch.object(root, "after"):
        card.pump()
    assert card.refresh_result is None
    card.queue.put(("manual_error", "offline") if fail else ("manual", {"tasks":[]}))
    frames = set()
    while card.refresh_start is not None and time.monotonic() - started < 2:
        root.update()
        frames.add(card.spinner.image.cget("data"))
        time.sleep(.005)
    assert len(frames) >= 5 and card.refresh_start is None
    assert time.monotonic() - started >= .55
    assert card.notice.startswith("刷新失败" if fail else "已刷新")
    assert card.canvas.itemcget("refresh-icon", "image") == str(card.spinner.idle)
    print("spinner", len(frames), "frames", "failure" if fail else "success")
row = {"id":"demo","text":"试验任务","status":"review","ts":time.time(),"jumpable":True,
       "session_title":"会话验收测试","sid":"demo1", "agent":"Test"}
card.payload = {"tasks":[row],"generated_at":time.time()}
card.redraw()
assert not card.canvas.find_withtag("jump0")
def point(x,y):
    return SimpleNamespace(x=x,y=y,x_root=x,y_root=y)
def click(e):
    card.on_press(e)
    card.on_release(e)
def button(name):
    return point(*card.canvas.coords(name+"0"))
with patch.object(widget.threading,"Thread") as thread, patch.object(card,"later_menu") as menu:
    click(point(card.s(160),card.s(widget.HEADER_H+12)))
    assert thread.call_args.kwargs["target"]==card.do_jump
    click(button("star"))
    assert thread.call_args.kwargs["args"]==("pin",row)
    click(button("later"))
    assert thread.call_args.kwargs["args"]==("park",row)
    card.on_menu(button("later"))
    menu.assert_called_once()
    click(button("done"))
    assert thread.call_args.kwargs["args"]==("done",row)
    before=thread.call_count
    e=button("done")
    card.on_press(e)
    card.payload["tasks"]=[dict(row,id="another",snooze_until=time.time()+300,pinned=True)]
    card.redraw()
    card.on_release(e)
    assert thread.call_count==before
    click(button("star"))
    assert thread.call_args.kwargs["args"][0]=="unpin"
print("PASS row click, star, later, accept and reorder safety")
# 真实 Tk 事件路径，移动光标到八个边界，拖动时对边应保持原位。
with TemporaryDirectory() as temp, patch.object(widget, "POS_FILE", Path(temp)/"test.json"), \
     patch.object(card, "work_area",return_value=(0,0,2600,1800)):
    card.payload = {"tasks":[dict(row,id=str(i),text="较长标题与不同字号布局核对"*4,
        snooze_until=time.time()+86400) for i in range(20)],"generated_at":time.time()}
    def resize(edge, dx, dy):
        x,y,w,h = card.rect
        px = 3 if "w" in edge else w-3 if "e" in edge else w//2
        py = 3 if "n" in edge else h-3 if "s" in edge else h//2
        down=point(px,py)
        card.on_hover(down)
        card.on_press(down)
        assert card.resize_edge==edge
        up=point(px+dx,py+dy)
        card.on_drag(up)
        card.on_release(up)
        assert not card.resize_edge and not card.dock
        a,b,c,d=card.rect
        assert (a+c==x+w if "w" in edge else a==x)
        assert (b+d==y+h if "n" in edge else b==y)
        return c-w,d-h
    card.payload["tasks"][-1].update(parked=True, snooze_until=0)
    card.redraw()
    def filter_click():
        x,y=card.canvas.coords("btn:parked")
        click(point(x-4,y))
    filter_click()
    assert card.parked_only and card.tag_actions["row0"][1]["id"]=="19"
    with patch.object(widget.threading,"Thread") as thread:
        click(button("later"))
        assert thread.call_args.kwargs["args"][0]=="resume"
    filter_click()
    assert not card.parked_only
    for edge in ("n","s","e","w","ne","se","sw","nw"):
        card.pos=(400,400)
        command("reset_size")
        assert card.width==396 and card.capacity==6 and card.row_h==58
        dw,dh=resize(edge,-160 if "w" in edge else 160,-180 if "n" in edge else 180)
        assert (dw>150 if "w" in edge or "e" in edge else dw==0)
        assert (dh>170 if "n" in edge or "s" in edge else dh==0)
        assert card.capacity>=6
        resize(edge,240 if "w" in edge else -240,260 if "n" in edge else -260)
        state=json.loads(widget.POS_FILE.read_text())
        card.fixed_h=0
        card.preferred_w=400
        card.load_pos()
        card.redraw()
        assert card.fixed_h==state["height"] and card.width==state["width"]
    resize("se",-3000,-3000)
    assert card.width==card.min_w and card.capacity==1
    card.on_wheel(SimpleNamespace(delta=-120))
    assert card.offset==1 and card.tag_actions["row0"][1]["id"]=="1"
    for family in ("yahei","song","kai","deng","hei"):
        for size in (8,10,16):
            for spacing in ("compact","normal","loose"):
                card.queue.put(("style",dict(family=family,size=size,spacing=spacing)))
                with patch.object(root,"after"):
                    card.pump()
                assert card.f_row.cget("size")==size
                x1,y1,x2,y2=card.canvas.bbox("star0")
                texts=[card.canvas.bbox(i) for i in card.canvas.find_withtag("row0")
                       if card.canvas.type(i)=="text" and card.canvas.itemcget(i,"text")]
                assert all(t[2]<x1 for t in texts), (family,size,spacing,texts,x1)
                assert texts[0][3]<=texts[1][1]+1, (family,size,spacing,texts)
                assert max(t[3] for t in texts)<=card.rect[3]-card.s(card.foot_h)+1
    card.apply_style({})
    command("reset_size")
    assert not card.fixed_h and card.width==396 and card.capacity==6
    resize("se",250,300)
    assert card.capacity>6
    # 半行高度：高度保持连续，下一行从页脚上方露出可见部分，页脚遮罩挡住下半截。
    chrome = card.head_h + card.foot_h + 1
    card.fixed_h = chrome + card.row_h*3 + card.row_h//2
    card.redraw()
    assert card.capacity == 3
    next_id = lambda: card.payload["tasks"][card.offset + card.capacity]["id"]
    assert card.peek_task is not None and card.peek_task["id"] == next_id()
    assert card.canvas.find_withtag("row3") and "row3" in card.tag_actions
    covers = card.canvas.find_withtag("__footcover")
    assert covers, "半行时必须绘制页脚遮罩"
    foot_top = card.rect[3] - card.s(card.foot_h)
    assert card.canvas.coords(covers[0])[1] == foot_top
    # 页脚区域的点击被遮罩挡住，不误触露出行的按钮；可见上半截仍可命中 row3。
    assert card.tags_at(card.s(100), card.rect[3]-card.s(card.foot_h//2)) == "__footcover"
    row_top = card.canvas.coords("row3")[1]
    assert row_top < foot_top and card.tags_at(card.s(60), row_top + 2).startswith(("row3", "star3", "later3", "done3"))
    # 再拉高半行：原露出行成为完整行，下一行接着露头，高度不跳变。
    card.fixed_h = chrome + card.row_h*4
    card.redraw()
    assert card.capacity == 4 and card.peek_task is None
    card.fixed_h = chrome + card.row_h*4 + 1
    card.redraw()
    assert card.capacity == 4 and card.peek_task is not None and card.peek_task["id"] == next_id()
    card.fixed_h = 0
    command("reset_size")
    assert card.capacity == 6
    original=card.rect[2:]
    card.dock="right"
    card.hidden=True
    card.redraw()
    card.expand_from_edge()
    card.finish_anim()
    assert card.rect[2:]==original and card.dock=="right"
    assert card.resize_at(4,card.rect[3]//2)=="w"
    print("PASS eight edges, resize, restore, scroll, 45 text layouts and dock")
root.destroy()
