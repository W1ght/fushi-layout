"""对 Android 预览宿主运行真实协议、QuickJS 和绘制测试。仅用于指定的测试模拟器。"""
import argparse
import base64
import hashlib
import json
import struct
import subprocess
import threading
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
FONT = ROOT / "crates/fl_engine/tests/corpus/assets/ahem.woff"
VIEW = {"width": 160, "height": 128, "font_size": 16, "dpr": 1,
        "writing_mode": "horizontal-tb", "theme": "light"}
HEAD = """<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}
body,p{margin:0;font:16px/32px A}</style><body>"""


def check(ok: bool, reason: str) -> None:
    if not ok:
        raise RuntimeError(reason)


def pixels(reply: dict) -> str:
    data = base64.b64decode(reply["png"], validate=True)
    check(data[:8] == b"\x89PNG\r\n\x1a\n" and struct.unpack(">II", data[16:24]) == (160, 128),
          "输出不是预期尺寸的 PNG")
    return hashlib.sha256(data).hexdigest()


def version(reply: dict) -> dict:
    return {k: reply[k] for k in ("document", "revision")}


def exercise(child: subprocess.Popen) -> dict:
    font = FONT.read_bytes()
    requests = 0

    def write(data: bytes) -> None:
        # Windows adb 以文本方式读取 stdin，字体中的 0x1a 会被解释为文件尾。
        # 每个消息独立编码，到设备后再还原原始二进制协议。
        child.stdin.write(base64.b64encode(data) + b"\n")
        child.stdin.flush()

    def send(op: str, **fields) -> dict:
        nonlocal requests
        message = {"protocol": 1, "request": {"op": op, **fields}}
        write(json.dumps(message).encode() + b"\n")
        while True:
            line = child.stdout.readline(4 << 20)
            check(line.endswith(b"\n"), "宿主退出或回复超出上限")
            reply = json.loads(line)
            check(reply.get("protocol") == 1, "协议版本不符")
            if "resource" not in reply:
                check("error" not in reply, f"{op} 失败：{reply.get('error')}")
                return reply
            request = reply["resource"]
            requests += 1
            check(requests <= 32 and request["kind"] == "font" and request["key"] == "a.woff"
                  and len(font) <= request["limit"], "意外的资源请求")
            write(struct.pack("<I", len(font)) + font)

    chapter = HEAD + "<p>one</p><p style='break-before:page'><a href='#first'>second</a></p>"
    loaded = send("load_chapter", html=chapter, view=VIEW, chapter="demo", units=2)
    v = version(loaded)
    first = send("native_page", version=v, target={"kind": "page", "index": 0})
    second = send("native_page", version=v, target={"kind": "anchor",
                  "anchor": {"chapter": "demo", "unit": 1, "cp": 115}})
    check(first["pages"] == 2 and second["page"] == 1 and second["unplaced"] == 0
          and second["ordered"] and second["first"]["unit"] == 1, "分页断点或锚点不符")
    check(pixels(first) != pixels(second), "两页正文未分别绘制")
    node = second["semantics"][0]
    check(node["role"] == "link" and node["label"] == "second", "分页链接朗读节点不符")
    link = send("reading_link", version=v, page=1, path=node["path"])
    check(link["href"] == "#first", "语义链接目标不符")
    r = second["first"]["rect"]
    point = {"page": 1, "x": r["x"] + r["width"]/2, "y": r["y"] + r["height"]/2}
    pick = send("page_pick", version=v, page=1, origin=point)
    check(pick["anchor"]["unit"] == 1 and pick["selection"]["text"] == "second", "点击未命中原文")
    html = HEAD + """<div style="height:600px" id="out">before</div>
    <script>const box=document.getElementById('out');
    box.textContent='value'+(6*7);
    window.addEventListener('scroll',()=>box.textContent='scroll'+window.scrollY)</script>"""
    active = send("load_interactive", html=html, view=VIEW)
    check(active["semantics"][0]["label"] == "value42", "QuickJS 首帧未执行")
    moved = send("scroll", version=version(active), x=0, y=32)
    check(moved["semantics"][0]["label"] == "scroll32" and moved["scroll"] == [0,32]
          and pixels(moved) != pixels(active), "脚本滚动事件没有更新帧")
    check(requests > 0 and send("close")["closed"], "未读取字体或关闭失败")
    return {"protocol": 1, "fonts": requests, "pages": [pixels(first), pixels(second)],
            "interactive": [pixels(active), pixels(moved)]}


def run(host: Path, serial: str | None) -> dict:
    if not serial:
        serial = subprocess.check_output(["adb", "get-serialno"], text=True, timeout=15).strip()
        check(serial.startswith("emulator-"), "真机须显式指定 --serial")
    adb = ["adb", "-s", serial]
    remote = "/data/local/tmp/fl-reader-" + uuid.uuid4().hex
    subprocess.run([*adb, "push", str(host), remote], check=True, timeout=60,
                   stdout=subprocess.DEVNULL)
    try:
        subprocess.run([*adb, "shell", "chmod", "700", remote], check=True, timeout=15)
        # 命令和远端临时文件名均由本工具生成，不解释测试输入。
        decoder = """while IFS= read -r line; do printf '%s' "$line" | base64 -d || exit 1; done"""
        with subprocess.Popen([*adb, "shell", "-T", f"{decoder} | {remote} --interactive"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
            guard = threading.Timer(120, child.kill)
            guard.start()
            try:
                result = exercise(child)
                child.stdin.close()
                check(child.wait(timeout=15) == 0, "预览宿主异常退出")
            finally:
                guard.cancel()
                if child.poll() is None:
                    child.kill()
        return result
    finally:
        subprocess.run([*adb, "shell", "rm", "-f", remote], check=True, timeout=15)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("--serial", help="只在明确选择的模拟器或单设备 CI 中运行")
    args = parser.parse_args()
    print(json.dumps(run(args.host, args.serial)))
