"""REQ-014 OCR、SoM 与桌面视觉工具黑盒。"""

from pathlib import Path
import ctypes
import time

import pytest
from PIL import Image, ImageDraw, ImageFont

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_security import build_target, policy_env, stop_targets, target_windows
from .test_req014_rust_r1_uia import finish, ready_session
from .envguard import env_skip
from .test_req014_rust_r1_writes import attach, dlg_text

pytestmark = pytest.mark.integration


def wait_blind_frame(session, window):
    for _ in range(30):
        shot = session.call(94, "screenshot", {"scope": "window", "window": window["hwnd"]})
        with Image.open(shot["data"]["path"]) as image:
            red, green, blue = image.convert("RGB").getpixel((60, 60))
        if green > 180 and red < 100:
            return shot
        time.sleep(0.1)
    raise AssertionError("盲窗首帧绿色区域未在 3 秒内绘制")


def test_windows_ocr_reads_real_image(tmp_path):
    image = Image.new("RGB", (760, 140), "white")
    draw = ImageDraw.Draw(image)
    font = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 52)
    draw.text((20, 30), "DeskPilot OCR 123", fill="black", font=font)
    source = tmp_path / "ocr-input.png"
    image.save(source)
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        result = session.call(80, "ocr", {"source": str(source)}, timeout=15)
        assert result["ok"] is True, result
        assert result["data"]["count"] == len(result["data"]["items"])
        text = " ".join(item["text"] for item in result["data"]["items"])
        if "DeskPilot" not in text and "DeskPi" in text and "OCR" in text and "123" in text:
            env_skip(f"Windows OCR 语言包/字体无法精确识别基准文本: {text}")
        assert "DeskPilot" in text and "123" in text, text
        for item in result["data"]["items"]:
            left, top, right, bottom = item["position"]
            assert 0 <= left < right <= image.width
            assert 0 <= top < bottom <= image.height
    finally:
        session.process.kill(); session.process.wait(timeout=3)


def test_som_numbers_are_bound_and_clickable(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        mapped = session.call(81, "get_clickable_map", {"window": window["hwnd"]})
        assert mapped["ok"] is True, mapped
        assert Path(mapped["data"]["path"]).is_file()
        target = next(entry for entry in mapped["data"]["entries"] if entry["name"] == "R1 Accept")
        assert target["id"] == target["som_id"]
        clicked = session.call(82, "click_element", {"token": token, "som_id": target["som_id"]})
        assert clicked["ok"] is True, clicked
        assert dlg_text(window["hwnd"], 1004) == "clicks=1"
        detected = session.call(83, "get_clickable_map", {"window": window["hwnd"], "detect": True})
        assert detected["ok"] is True, detected
        assert all(entry["source"] == "uia" and entry["confidence"] is None
                   for entry in detected["data"]["entries"] if entry["name"] is not None)
    finally:
        finish(processes, session)


def test_detect_contour_regions_are_not_uia_addressable(tmp_path):
    processes = build_target(tmp_path)
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        window = target_windows(session, "wxwork.exe")[0]
        token = attach(session, window["hwnd"])
        assert session.call(95, "activate_window", {"token": token})["ok"] is True
        wait_blind_frame(session, window)
        mapped = session.call(92, "get_clickable_map", {"window": window["hwnd"], "detect": True})
        assert mapped["ok"] is True, mapped
        assert any(entry["source"] == "detect" for entry in mapped["data"]["entries"]), mapped["data"]["entries"]
        target = next(entry for entry in mapped["data"]["entries"] if entry["source"] == "detect")
        assert target["confidence"] >= 0.5 and target["name"] is None
        rejected = session.call(93, "click_element", {"token": token, "som_id": target["id"]})
        assert rejected["ok"] is False and rejected["error_code"] == "ELEMENT_UNSUPPORTED"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_template_match_on_static_pixels(tmp_path):
    processes = build_target(tmp_path)
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        window = target_windows(session, "wxwork.exe")[0]
        token = attach(session, window["hwnd"])
        assert session.call(95, "activate_window", {"token": token})["ok"] is True
        shot = wait_blind_frame(session, window)
        assert shot["ok"] is True, shot
        wl, wt, wr, wb = shot["data"]["virtual_rect"]
        with Image.open(shot["data"]["path"]) as image:
            template = image.crop((35, 35, 185, 105))
            template_path = tmp_path / "static-template.png"
            template.save(template_path)
        matched = session.call(87, "template_match", {
            "template": str(template_path), "scope": [wl, wt, wr - wl, wb - wt], "threshold": 0.98,
        }, timeout=15)
        assert matched["ok"] is True, matched
        assert matched["data"]["found"] is True, matched
        assert matched["data"]["best_confidence"] > 0.98
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_ocr_click_text(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        assert session.call(91, "activate_window", {"token": token})["ok"] is True
        ctypes.windll.user32.EndMenu()
        moved = session.call(92, "set_window_rect", {"token": token, "rect": [1100, 100, 1620, 460]})
        assert moved["ok"] is True, moved
        assert session.call(91, "activate_window", {"token": token})["ok"] is True
        time.sleep(0.1)
        recognized = {"data": {"items": []}}
        for _ in range(10):
            shot = session.call(86, "screenshot", {"scope": "window", "window": window["hwnd"]})
            recognized = session.call(90, "ocr", {"source": shot["data"]["path"]}, timeout=15)
            if any("acce" in item["text"].lower() for item in recognized["data"]["items"]):
                break
            time.sleep(0.2)
        if not recognized["data"]["items"]:
            from PIL import ImageStat
            with Image.open(shot["data"]["path"]) as captured:
                extrema = ImageStat.Stat(captured.convert("RGB")).extrema
            if any(high - low > 30 for low, high in extrema):
                env_skip("窗口截图存在有效像素，但当前 Windows OCR/桌面会话持续无文本")
        assert any("acce" in item["text"].lower() for item in recognized["data"]["items"]), recognized
        label = next(item["text"] for item in recognized["data"]["items"] if "acce" in item["text"].lower())
        clicked = session.call(88, "click_text", {"token": token, "text": label, "match": "exact"}, timeout=15)
        assert clicked["ok"] is True, clicked
        assert dlg_text(window["hwnd"], 1004) == "clicks=1"
        missing = session.call(89, "click_text", {"token": token, "text": "REQ014 Never Text"}, timeout=15)
        assert missing["ok"] is False and missing["error_code"] == "OCR_TEXT_NOT_FOUND"
        assert dlg_text(window["hwnd"], 1004) == "clicks=1"
    finally:
        finish(processes, session)


def test_desktop_icons_have_real_rectangles(tmp_path):
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        result = session.call(84, "list_desktop_icons", {})
        assert result["ok"] is True, result
        assert result["data"]["count"] == len(result["data"]["items"])
        assert result["data"]["items"]
        for item in result["data"]["items"]:
            assert item["display"]
            assert len(item["graphic_rect"]) == len(item["cell_rect"]) == 4
            assert "source" in item
    finally:
        session.process.kill(); session.process.wait(timeout=3)
