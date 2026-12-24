# -*- mode: python ; coding: utf-8 -*-
from PyInstaller.utils.hooks import collect_data_files, collect_submodules

hiddenimports = ['mcp.server.stdio', 'mcp.server.lowlevel', 'mcp.types']
hiddenimports += collect_submodules('uiautomation')
hiddenimports += collect_submodules('comtypes.gen')
# rapidocr 在运行期动态 import 各模型模块（ch_ppocr_v3_det 等），须全部收集
hiddenimports += collect_submodules('rapidocr_onnxruntime')
# REQ-005 M5 CDP 通道:websocket-client(导入名 websocket)
hiddenimports += collect_submodules('websocket')
# REQ-013 冻结哨兵:命名管道/管道 ACL/令牌完整性级/WTS 代拉(pywin32;
# 依赖登记见 pyproject.toml,哨兵/卡/客户端三模块运行期惰性 import)
hiddenimports += ['win32file', 'win32pipe', 'win32security', 'win32process',
                  'win32ts', 'win32con', 'pywintypes']

# uiautomation 运行期从 <pkg>/bin 以 add_dll_directory 加载
# UIAutomationClient_VC140_*.dll（数据文件，须显式收集，否则 onefile 下 UIA 失效）；
# rapidocr_onnxruntime 的 config.yaml 与 ONNX 模型同为数据文件。
# REQ-007:i18n.yml 界面文案目录(翻译器运行时按 _MEIPASS 读取)
datas = (collect_data_files('uiautomation')
         + collect_data_files('rapidocr_onnxruntime')
         + [('deskpilot/i18n.yml', 'deskpilot')])


a = Analysis(
    ['run_deskpilot.py'],
    pathex=['.'],
    binaries=[],
    datas=datas,
    hiddenimports=hiddenimports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    # ISS-0008 P5：裁掉与运行无关的钩子产物（uvicorn/opentelemetry 等由 mcp
    # 依赖链带入但从不使用；pytest/unittest 等测试框架不该进生产包）
    excludes=["uvicorn", "opentelemetry", "pytest", "_pytest", "unittest",
              "doctest", "pydoc", "test", "tkinter.test"],
    noarchive=False,
    optimize=0,
)
pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    a.binaries,
    a.datas,
    [],
    name='deskpilot',
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=True,
    upx_exclude=[],
    runtime_tmpdir=None,
    console=True,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
    icon='assets/deskpilot.ico',
)
