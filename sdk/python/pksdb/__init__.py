"""PKS-DB Python SDK - 通过 ctypes 直接调用 pks_db.dll，无需 PyO3/pip 安装"""

import ctypes
import json
import os
from pathlib import Path
from typing import Optional

__version__ = "0.1.0"

# 单例加载 dll
_lib: Optional[ctypes.CDLL] = None


def _load_lib(dll_path: Optional[str] = None) -> ctypes.CDLL:
    """加载 pks_db.dll / libpks_db.so / libpks_db.dylib"""
    global _lib
    if _lib is not None:
        return _lib

    if dll_path is None:
        # 自动查找 dll
        search_paths = [
            Path(__file__).parent / "pks_db.dll",           # 同目录
            Path(__file__).parent.parent / "target" / "release" / "pks_db.dll",  # Rust 编译产物
            Path(__file__).parent.parent.parent / "target" / "release" / "pks_db.dll",
            Path.cwd() / "pks_db.dll",
        ]
        for p in search_paths:
            if p.exists():
                dll_path = str(p)
                break

    if dll_path is None:
        raise FileNotFoundError(
            "找不到 pks_db.dll。请先执行 cargo build --release，或将 dll 路径传入 load_lib()"
        )

    _lib = ctypes.cdll.LoadLibrary(dll_path)

    # 声明函数签名 (Handle 模式)
    _lib.pks_db_open.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
    _lib.pks_db_open.restype = ctypes.c_void_p

    _lib.pks_db_execute.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_size_t]
    _lib.pks_db_execute.restype = ctypes.POINTER(ctypes.c_ubyte)

    _lib.pks_db_result_len.argtypes = []
    _lib.pks_db_result_len.restype = ctypes.c_size_t

    _lib.pks_db_create_table.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_size_t]
    _lib.pks_db_create_table.restype = ctypes.c_int

    _lib.pks_db_close.argtypes = [ctypes.c_void_p]
    _lib.pks_db_close.restype = None

    return _lib


class PksDb:
    """PKS-DB Python 客户端 - 通过 ctypes 直接调用 Rust 编译的二进制

    Usage:
        db = PksDb()                          # 内存数据库
        db.create_table({"table_name": "users", "fields": [...]})
        db.execute({"operation": "select", "table": "users"})
    """

    def __init__(self, db_path: Optional[str] = None, dll_path: Optional[str] = None):
        """
        Args:
            db_path: 数据库文件路径，None 表示内存数据库
            dll_path: pks_db.dll 路径，None 表示自动查找
        """
        self._lib = _load_lib(dll_path)

        # 初始化数据库 (Handle 模式)
        path_bytes = db_path.encode("utf-8") if db_path else b""
        self._handle = self._lib.pks_db_open(
            ctypes.c_char_p(path_bytes) if path_bytes else None,
            len(path_bytes) if path_bytes else 0,
        )
        if not self._handle:
            raise RuntimeError("PKS-DB 初始化失败")

    def create_table(self, entity_def: dict) -> None:
        """创建表"""
        json_bytes = json.dumps(entity_def).encode("utf-8")
        ret = self._lib.pks_db_create_table(self._handle, json_bytes, len(json_bytes))
        if ret != 0:
            raise RuntimeError(f"创建表失败: {entity_def.get('table_name', '?')}")

    def execute(self, dsqp_request: dict) -> dict:
        """执行 DSQP 请求"""
        json_bytes = json.dumps(dsqp_request).encode("utf-8")
        ptr = self._lib.pks_db_execute(self._handle, json_bytes, len(json_bytes))
        length = self._lib.pks_db_result_len()

        if not ptr or length == 0:
            return {"error": "执行返回空结果"}

        result_bytes = ctypes.string_at(ptr, length)
        return json.loads(result_bytes.decode("utf-8"))

    def close(self) -> None:
        """关闭数据库连接"""
        if self._handle:
            self._lib.pks_db_close(self._handle)
            self._handle = None

    def __del__(self):
        self.close()


# 快捷函数
def connect(db_path: Optional[str] = None, dll_path: Optional[str] = None) -> PksDb:
    """连接 PKS-DB 数据库"""
    return PksDb(db_path=db_path, dll_path=dll_path)
