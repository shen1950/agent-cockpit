"""Exercise fractional rows against the bundled Tk canvas without starting a client."""
from pathlib import Path
import sys
import tempfile
import time
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'src-tauri/scripts/task-card'))
import widget

with tempfile.TemporaryDirectory() as d, patch.object(widget, "POS_FILE", Path(d)/"pos.json"), \
     patch.object(widget.socket, "socket"), patch.object(widget.threading.Thread, "start"), \
     patch.object(widget.TaskCard, "work_area", return_value=(0,0,3000,2100)):
    c = widget.TaskCard()
    c.root.withdraw()
    try:
        now = time.time()
        c.payload = {"tasks":[dict(id=str(i), text="任务 "+str(i), agent="TraeCN", status="review",
                                   ts=now, sid=str(i), jumpable=True) for i in range(8)], "generated_at":now}
        for scale in (1, 1.25, 1.5, 2):
            c.scale = scale
            base = c.head_h + c.foot_h + 1 + 2*c.row_h
            for delta in (0,1,5,c.row_h//2,c.row_h-1,c.row_h,c.row_h+1,2,0):
                c.fixed_h = base + delta
                c.redraw()
                assert c.rect[3] == c.s(base+delta)
                assert c.capacity == 2 + delta//c.row_h
                if delta % c.row_h:
                    assert c.peek_task["id"] == str(c.capacity)
                    assert c.canvas.find_withtag("row"+str(c.capacity))
                    assert c.canvas.find_withtag("__footcover")
                    top = c.rect[3] - c.s(c.foot_h)
                    for x in (30,c.width-92,c.width-60,c.width-28):
                        for y in range(top+1, c.rect[3]-c.s(3), 3):
                            tag = c.tags_at(c.s(x),y)
                            assert not tag.startswith(("row","star","done","later")), (scale,delta,x,y,tag)
                else:
                    assert c.peek_task is None
                    assert not c.canvas.find_withtag("__footcover")
        print("PASS continuous resize, partial row, footer hit testing at four scales")
    finally:
        c.root.destroy()
