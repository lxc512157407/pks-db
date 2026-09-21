# -*- coding: utf-8 -*-
"""值班内存检查（值班会话临时工具，可用后删）"""
import ctypes

class MEMORYSTATUSEX(ctypes.Structure):
    _fields_ = [
        ('dwLength', ctypes.c_ulong),
        ('dwMemoryLoad', ctypes.c_ulong),
        ('ullTotalPhys', ctypes.c_ulonglong),
        ('ullAvailPhys', ctypes.c_ulonglong),
        ('ullTotalPageFile', ctypes.c_ulonglong),
        ('ullAvailPageFile', ctypes.c_ulonglong),
        ('ullTotalVirtual', ctypes.c_ulonglong),
        ('ullAvailVirtual', ctypes.c_ulonglong),
        ('ullAvailExtendedVirtual', ctypes.c_ulonglong),
    ]

m = MEMORYSTATUSEX()
m.dwLength = ctypes.sizeof(MEMORYSTATUSEX)
ok = ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(m))
print('call_ok={} mem_avail_GB={:.1f} load={}%% total_GB={:.1f}'.format(
    bool(ok), m.ullAvailPhys / 1024**3, m.dwMemoryLoad, m.ullTotalPhys / 1024**3))
