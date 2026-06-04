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

    # 声明函数签名
    _lib.dsqp_init.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
    _lib.dsqp_init.restype = ctypes.c_int

    _lib.dsqp_execute.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
    _lib.dsqp_execute.restype = ctypes.c_char_p

    _lib.dsqp_result_len.argtypes = []
    _lib.dsqp_result_len.restype = ctypes.c_size_t

    _lib.dsqp_create_table.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
    _lib.dsqp_create_table.restype = ctypes.c_int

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

        # 初始化数据库
        path_bytes = db_path.encode("utf-8") if db_path else b""
        ret = self._lib.dsqp_init(
            path_bytes if path_bytes else None,
            len(path_bytes) if path_bytes else 0,
        )
        if ret != 0:
            raise RuntimeError("PKS-DB 初始化失败")

    def create_table(self, entity_def: dict) -> None:
        """创建表

        Args:
            entity_def: 实体定义字典，格式:
                {
                    "table_name": "users",
                    "fields": [
                        {"name": "id", "field_type": "i64", "primary_key": true},
                        {"name": "name", "field_type": "string"},
                    ],
                    "relations": {}
                }
        """
        json_bytes = json.dumps(entity_def).encode("utf-8")
        ret = self._lib.dsqp_create_table(json_bytes, len(json_bytes))
        if ret != 0:
            raise RuntimeError(f"创建表失败: {entity_def.get('table_name', '?')}")

    def execute(self, dsqp_request: dict) -> dict:
        """执行 DSQP 请求

        Args:
            dsqp_request: DSQP 请求字典，格式:
                {
                    "operation": "select",
                    "table": "users",
                    "filters": {"status": 1},
                    "fields": ["id", "name"],
                    "pagination": {"limit": 10, "offset": 0}
                }

        Returns:
            DSQP 响应字典
        """
        json_bytes = json.dumps(dsqp_request).encode("utf-8")
        ptr = self._lib.dsqp_execute(json_bytes, len(json_bytes))
        length = self._lib.dsqp_result_len()

        if ptr is None or length == 0:
            return {"error": "执行返回空结果"}

        result_bytes = ctypes.string_at(ptr, length)
        return json.loads(result_bytes.decode("utf-8"))


# 快捷函数
def connect(db_path: Optional[str] = None, dll_path: Optional[str] = None) -> PksDb:
    """连接 PKS-DB 数据库"""
    return PksDb(db_path=db_path, dll_path=dll_path)
