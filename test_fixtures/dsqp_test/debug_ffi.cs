using System;
using System.Runtime.InteropServices;
using System.Text;

class DebugFfi {
    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern ulong pks_db_open(IntPtr pathPtr, ulong pathLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern IntPtr pks_db_execute(ulong handle, IntPtr inputPtr, ulong inputLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern int pks_db_create_table(ulong handle, IntPtr jsonPtr, ulong jsonLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern void pks_db_close(ulong handle);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern ulong pks_db_result_len();

    static IntPtr StrToPtr(string s, out int len) {
        byte[] bytes = Encoding.UTF8.GetBytes(s);
        len = bytes.Length;
        IntPtr ptr = Marshal.AllocHGlobal(bytes.Length);
        Marshal.Copy(bytes, 0, ptr, bytes.Length);
        return ptr;
    }

    static void Main(string[] args) {
        ulong handle = pks_db_open(IntPtr.Zero, 0);
        Console.WriteLine("open handle=" + handle);
        if (handle == 0) { Console.WriteLine("FAIL open"); return; }

        // Test 1: create_table with EntityDef JSON
        string tableJson = "{\"table_name\":\"users\",\"fields\":[{\"name\":\"id\",\"field_type\":\"i64\",\"primary_key\":true},{\"name\":\"name\",\"field_type\":\"string\"},{\"name\":\"age\",\"field_type\":\"i64\"},{\"name\":\"city\",\"field_type\":\"string\"}]}";
        Console.WriteLine("create_table JSON: " + tableJson);
        int tlen;
        IntPtr tptr = StrToPtr(tableJson, out tlen);
        int ret = pks_db_create_table(handle, tptr, (ulong)tlen);
        Marshal.FreeHGlobal(tptr);
        Console.WriteLine("create_table ret=" + ret);
        if (ret != 0) {
            // Try with execute instead - maybe create_table path is broken
            Console.WriteLine("create_table failed, trying via execute...");
        }

        // Test insert via execute
        string insertJson = "{\"operation\":\"insert\",\"table\":\"users\",\"data\":{\"id\":1,\"name\":\"Alice\",\"age\":25,\"city\":\"Beijing\"}}";
        int ilen;
        IntPtr iptr = StrToPtr(insertJson, out ilen);
        IntPtr resultPtr = pks_db_execute(handle, iptr, (ulong)ilen);
        Marshal.FreeHGlobal(iptr);
        if (resultPtr != IntPtr.Zero) {
            int rlen = (int)pks_db_result_len();
            byte[] rbytes = new byte[rlen];
            Marshal.Copy(resultPtr, rbytes, 0, rlen);
            string result = Encoding.UTF8.GetString(rbytes);
            Console.WriteLine("insert result: " + result);
        } else {
            Console.WriteLine("insert returned null");
        }

        // Test select
        string selJson = "{\"operation\":\"select\",\"table\":\"users\"}";
        int slen;
        IntPtr sptr = StrToPtr(selJson, out slen);
        IntPtr selPtr = pks_db_execute(handle, sptr, (ulong)slen);
        Marshal.FreeHGlobal(sptr);
        if (selPtr != IntPtr.Zero) {
            int srlen = (int)pks_db_result_len();
            byte[] sbytes = new byte[srlen];
            Marshal.Copy(selPtr, sbytes, 0, srlen);
            string sresult = Encoding.UTF8.GetString(sbytes);
            Console.WriteLine("select result: " + sresult);
        } else {
            Console.WriteLine("select returned null");
        }

        pks_db_close(handle);
        Console.WriteLine("close done");
    }
}
