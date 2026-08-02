using System;
using System.Runtime.InteropServices;
using System.Text;

class SetupTable {
    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern ulong pks_db_open(IntPtr pathPtr, ulong pathLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern int pks_db_create_table(ulong handle, IntPtr jsonPtr, ulong jsonLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern void pks_db_close(ulong handle);

    static int Main(string[] args) {
        if (args.Length < 1) { Console.WriteLine("ERROR: need db path arg"); return 1; }
        string path = args[0];
        byte[] pathBytes = Encoding.UTF8.GetBytes(path);
        IntPtr pathPtr = Marshal.AllocHGlobal(pathBytes.Length);
        Marshal.Copy(pathBytes, 0, pathPtr, pathBytes.Length);
        ulong handle = pks_db_open(pathPtr, (ulong)pathBytes.Length);
        Marshal.FreeHGlobal(pathPtr);
        if (handle == 0) { Console.WriteLine("FAIL: open failed"); return 1; }

        string tableJson = "{\"table_name\":\"users\",\"fields\":[{\"name\":\"id\",\"field_type\":\"i64\",\"primary_key\":true},{\"name\":\"name\",\"field_type\":\"string\"},{\"name\":\"age\",\"field_type\":\"i64\"},{\"name\":\"city\",\"field_type\":\"string\"}]}";
        byte[] jsonBytes = Encoding.UTF8.GetBytes(tableJson);
        IntPtr jsonPtr = Marshal.AllocHGlobal(jsonBytes.Length);
        Marshal.Copy(jsonBytes, 0, jsonPtr, jsonBytes.Length);
        int ret = pks_db_create_table(handle, jsonPtr, (ulong)jsonBytes.Length);
        Marshal.FreeHGlobal(jsonPtr);
        pks_db_close(handle);
        if (ret == 0) { Console.WriteLine("OK: table created"); return 0; }
        else { Console.WriteLine("FAIL: create_table ret=" + ret); return 1; }
    }
}