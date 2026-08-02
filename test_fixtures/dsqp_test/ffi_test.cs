using System;
using System.Runtime.InteropServices;
using System.Text;

class FfiTest {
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

    static IntPtr StrToPtr(string s) {
        byte[] bytes = Encoding.UTF8.GetBytes(s);
        IntPtr ptr = Marshal.AllocHGlobal(bytes.Length);
        Marshal.Copy(bytes, 0, ptr, bytes.Length);
        return ptr;
    }

    static string CallExecute(ulong handle, string json) {
        IntPtr jsonPtr = StrToPtr(json);
        int jsonLen = Encoding.UTF8.GetByteCount(json);
        IntPtr resultPtr = pks_db_execute(handle, jsonPtr, (ulong)jsonLen);
        Marshal.FreeHGlobal(jsonPtr);
        if (resultPtr == IntPtr.Zero) return "{\"error\":\"null result\"}";
        int len = (int)pks_db_result_len();
        byte[] bytes = new byte[len];
        Marshal.Copy(resultPtr, bytes, 0, len);
        return Encoding.UTF8.GetString(bytes);
    }

    static int Main() {
        int passed = 0, failed = 0;
        ulong handle = 0;
        try {
            handle = pks_db_open(IntPtr.Zero, 0);
            if (handle == 0) { Console.WriteLine("FAIL: pks_db_open"); return 1; }
            Console.WriteLine("PASS: pks_db_open (handle=" + handle + ")");
            passed++;

            string tableJson = "{\"table_name\":\"users\",\"fields\":[{\"name\":\"id\",\"field_type\":\"i64\",\"primary_key\":true},{\"name\":\"name\",\"field_type\":\"string\"},{\"name\":\"age\",\"field_type\":\"i64\"},{\"name\":\"city\",\"field_type\":\"string\"}]}";
            IntPtr tablePtr = StrToPtr(tableJson);
            int ret = pks_db_create_table(handle, tablePtr, (ulong)Encoding.UTF8.GetByteCount(tableJson));
            Marshal.FreeHGlobal(tablePtr);
            if (ret == 0) { Console.WriteLine("PASS: pks_db_create_table"); passed++; }
            else { Console.WriteLine("FAIL: pks_db_create_table ret=" + ret); failed++; }

            string r = CallExecute(handle, "{\"operation\":\"insert\",\"table\":\"users\",\"data\":{\"id\":1,\"name\":\"Alice\",\"age\":25,\"city\":\"Beijing\"}}");
            if (r.Contains("success") || r.Contains("inserted")) { Console.WriteLine("PASS: insert #1"); passed++; }
            else { Console.WriteLine("FAIL: insert #1: " + r); failed++; }

            r = CallExecute(handle, "{\"operation\":\"insert\",\"table\":\"users\",\"data\":{\"id\":2,\"name\":\"Bob\",\"age\":30,\"city\":\"Shanghai\"}}");
            if (r.Contains("success") || r.Contains("inserted")) { Console.WriteLine("PASS: insert #2"); passed++; }
            else { Console.WriteLine("FAIL: insert #2: " + r); failed++; }

            r = CallExecute(handle, "{\"operation\":\"select\",\"table\":\"users\"}");
            if (r.Contains("Alice") && r.Contains("Bob")) { Console.WriteLine("PASS: select"); passed++; }
            else { Console.WriteLine("FAIL: select: " + r); failed++; }

            r = CallExecute(handle, "{\"operation\":\"update\",\"table\":\"users\",\"filters\":{\"name\":\"Alice\"},\"data\":{\"age\":26}}");
            if (r.Contains("success") || r.Contains("updated")) { Console.WriteLine("PASS: update"); passed++; }
            else { Console.WriteLine("FAIL: update: " + r); failed++; }

            r = CallExecute(handle, "{\"operation\":\"delete\",\"table\":\"users\",\"filters\":{\"name\":\"Bob\"}}");
            if (r.Contains("success") || r.Contains("deleted")) { Console.WriteLine("PASS: delete"); passed++; }
            else { Console.WriteLine("FAIL: delete: " + r); failed++; }

        } catch (Exception ex) {
            Console.WriteLine("FAIL: exception: " + ex.Message);
            failed++;
        } finally {
            if (handle != 0) pks_db_close(handle);
        }
        Console.WriteLine("RESULT: passed=" + passed + " failed=" + failed);
        return failed > 0 ? 1 : 0;
    }
}