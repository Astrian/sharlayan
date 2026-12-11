using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Microsoft.Win32;

/// <summary>
/// Ephemeral out-of-process COM LocalServer bridge for Sharlayan (FFXIV CN SDO V3).
///
/// Design & Security Principles:
/// 1. Zero binary tampering: never modifies ffxiv_dx11.exe, sdologinentry64.dll, or SdoLoginComServer.exe.
/// 2. Zero registry clobbering of official CLSID LocalServer32: registers CLSID
///    {68C8BEE0-C553-4DD2-8E52-FBF43BCF3C27} dynamically in Wine's running SCM table via
///    CoRegisterClassObject while pointing TypeLib {D7438F4F-FEA3-444C-967F-7C70F4A2D975}
///    to C:\FF14Compat\SdoLoginComServer.tlb (explicit PARAMFLAG_FOUT directions).
/// 3. Strict credential hygiene: reads the one-time handoff file into memory, immediately
///    deletes it from disk before registering COM, never logs token or sndaID, and exits
///    automatically once ffxiv_dx11.exe completes SDOLTerminal() or after timeout.
/// </summary>
internal static class SdoComBridge
{
    private static readonly Guid ClsidSdoLoginServer = new Guid("68C8BEE0-C553-4DD2-8E52-FBF43BCF3C27");
    private static readonly Guid IidIUnknown = new Guid("00000000-0000-0000-C000-000000000046");
    private static readonly Guid IidIClassFactory = new Guid("00000001-0000-0000-C000-000000000046");
    private static readonly Guid IidIDispatch = new Guid("00020400-0000-0000-C000-000000000046");
    private static readonly Guid IidISdoLoginServer = new Guid("624F0AE9-323D-497F-89FE-43E6B29FC06F");

    private const uint COINIT_APARTMENTTHREADED = 0x2;
    private const uint CLSCTX_LOCAL_SERVER = 0x4;
    private const uint REGCLS_MULTIPLEUSE = 0x1;
    private const int REGKIND_REGISTER = 1;

    private const int S_OK = 0;
    private const int E_NOTIMPL = unchecked((int)0x80004001);
    private const int E_NOINTERFACE = unchecked((int)0x80004002);
    private const int CLASS_E_NOAGGREGATION = unchecked((int)0x80040110);

    [StructLayout(LayoutKind.Sequential)]
    private struct MSG
    {
        public IntPtr hwnd;
        public uint message;
        public IntPtr wParam;
        public IntPtr lParam;
        public uint time;
        public int pt_x;
        public int pt_y;
    }

    [DllImport("ole32.dll")]
    private static extern int CoInitializeEx(IntPtr pvReserved, uint dwCoInit);

    [DllImport("ole32.dll")]
    private static extern void CoUninitialize();

    [DllImport("ole32.dll")]
    private static extern int CoRegisterClassObject(
        ref Guid rclsid,
        IntPtr pUnk,
        uint dwClsContext,
        uint flags,
        out uint lpdwRegister);

    [DllImport("ole32.dll")]
    private static extern int CoRevokeClassObject(uint dwRegister);

    [DllImport("oleaut32.dll", CharSet = CharSet.Unicode)]
    private static extern int LoadTypeLibEx(string szFile, int regkind, out IntPtr pptlib);

    [DllImport("oleaut32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr SysAllocString(string psz);

    [DllImport("oleaut32.dll")]
    private static extern void SysFreeString(IntPtr bstr);

    [DllImport("user32.dll")]
    private static extern bool PeekMessage(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax, uint wRemoveMsg);

    [DllImport("user32.dll")]
    private static extern bool TranslateMessage(ref MSG lpMsg);

    [DllImport("user32.dll")]
    private static extern IntPtr DispatchMessage(ref MSG lpMsg);

    // Unmanaged COM vtable delegate types (StdCall on x86, unified ABI on x64).
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int QueryInterfaceDelegate(IntPtr self, ref Guid riid, out IntPtr ppvObject);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate uint AddRefReleaseDelegate(IntPtr self);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int CreateInstanceDelegate(IntPtr self, IntPtr pUnkOuter, ref Guid riid, out IntPtr ppvObject);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int LockServerDelegate(IntPtr self, int fLock);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int GetTypeInfoCountDelegate(IntPtr self, IntPtr pctinfo);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int GetTypeInfoDelegate(IntPtr self, uint iTInfo, uint lcid, IntPtr ppTInfo);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int GetIDsOfNamesDelegate(IntPtr self, IntPtr riid, IntPtr rgszNames, uint cNames, uint lcid, IntPtr rgDispId);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int InvokeDelegate(IntPtr self, int dispIdMember, IntPtr riid, uint lcid, ushort wFlags, IntPtr pDispParams, IntPtr pVarResult, IntPtr pExcepInfo, IntPtr puArgErr);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int AddMethodDelegate(IntPtr self, int num1, int num2, IntPtr bRet);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int SdolInitializeDelegate(IntPtr self, int appId, int areaId, IntPtr bRet);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int SdolGetModuleDelegate(IntPtr self, IntPtr pTokenBstr, IntPtr pSndaIdBstr);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int SdolTerminalDelegate(IntPtr self);

    // Pin delegates in static fields so GC never collects them while COM server is active.
    private static QueryInterfaceDelegate _cfQi;
    private static AddRefReleaseDelegate _cfAddRef;
    private static AddRefReleaseDelegate _cfRelease;
    private static CreateInstanceDelegate _cfCreate;
    private static LockServerDelegate _cfLock;

    private static QueryInterfaceDelegate _srvQi;
    private static AddRefReleaseDelegate _srvAddRef;
    private static AddRefReleaseDelegate _srvRelease;
    private static GetTypeInfoCountDelegate _srvGetTiCount;
    private static GetTypeInfoDelegate _srvGetTi;
    private static GetIDsOfNamesDelegate _srvGetIds;
    private static InvokeDelegate _srvInvoke;
    private static AddMethodDelegate _srvAdd;
    private static SdolInitializeDelegate _srvInit;
    private static SdolGetModuleDelegate _srvGetMod;
    private static SdolTerminalDelegate _srvTerm;

    private static IntPtr _classFactoryObj = IntPtr.Zero;
    private static IntPtr _serverObj = IntPtr.Zero;

    private static string _ticket = string.Empty;
    private static string _sndaId = string.Empty;
    private static string _statusPath = string.Empty;
    private static volatile bool _ticketDelivered;
    private static volatile bool _terminalCalled;
    private static long _deliveredTickMs;

    private static void WriteStatus(string state)
    {
        if (string.IsNullOrEmpty(_statusPath))
        {
            return;
        }
        try
        {
            File.WriteAllText(_statusPath, state + "\n", Encoding.ASCII);
        }
        catch
        {
            // Ignore transient status write errors.
        }
    }

    private static void EnsureTypeLibRegistered(string tlbPath)
    {
        if (!File.Exists(tlbPath))
        {
            throw new FileNotFoundException("Compatibility TypeLib not found", tlbPath);
        }

        IntPtr pTypeLib;
        int hr = LoadTypeLibEx(tlbPath, REGKIND_REGISTER, out pTypeLib);
        if (pTypeLib != IntPtr.Zero)
        {
            Marshal.Release(pTypeLib);
        }
        if (hr < 0)
        {
            throw new InvalidOperationException("LoadTypeLibEx failed: 0x" + hr.ToString("X8"));
        }

        const string tlbKeyBase = @"Software\Classes\TypeLib\{D7438F4F-FEA3-444C-967F-7C70F4A2D975}\1.0\0\";
        foreach (string arch in new[] { "win32", "win64" })
        {
            using (RegistryKey key = Registry.LocalMachine.CreateSubKey(tlbKeyBase + arch))
            {
                if (key != null)
                {
                    string cur = key.GetValue("") as string;
                    if (!string.Equals(cur, tlbPath, StringComparison.OrdinalIgnoreCase))
                    {
                        key.SetValue("", tlbPath, RegistryValueKind.String);
                    }
                }
            }
        }
    }

    private static int CfQueryInterface(IntPtr self, ref Guid riid, out IntPtr ppvObject)
    {
        if (riid == IidIUnknown || riid == IidIClassFactory)
        {
            ppvObject = self;
            return S_OK;
        }
        ppvObject = IntPtr.Zero;
        return E_NOINTERFACE;
    }

    private static uint CommonAddRef(IntPtr self) { return 2; }
    private static uint CommonRelease(IntPtr self) { return 1; }
    private static int CfLockServer(IntPtr self, int fLock) { return S_OK; }

    private static int CfCreateInstance(IntPtr self, IntPtr pUnkOuter, ref Guid riid, out IntPtr ppvObject)
    {
        if (pUnkOuter != IntPtr.Zero)
        {
            ppvObject = IntPtr.Zero;
            return CLASS_E_NOAGGREGATION;
        }
        return SrvQueryInterface(_serverObj, ref riid, out ppvObject);
    }

    private static int SrvQueryInterface(IntPtr self, ref Guid riid, out IntPtr ppvObject)
    {
        if (riid == IidIUnknown || riid == IidIDispatch || riid == IidISdoLoginServer)
        {
            ppvObject = self;
            return S_OK;
        }
        ppvObject = IntPtr.Zero;
        return E_NOINTERFACE;
    }

    private static int SrvGetTypeInfoCount(IntPtr self, IntPtr pctinfo)
    {
        if (pctinfo != IntPtr.Zero) Marshal.WriteInt32(pctinfo, 0);
        return S_OK;
    }

    private static int SrvGetTypeInfo(IntPtr self, uint iTInfo, uint lcid, IntPtr ppTInfo) { return E_NOTIMPL; }
    private static int SrvGetIDsOfNames(IntPtr self, IntPtr riid, IntPtr rgszNames, uint cNames, uint lcid, IntPtr rgDispId) { return E_NOTIMPL; }
    private static int SrvInvoke(IntPtr self, int dispIdMember, IntPtr riid, uint lcid, ushort wFlags, IntPtr pDispParams, IntPtr pVarResult, IntPtr pExcepInfo, IntPtr puArgErr) { return E_NOTIMPL; }

    private static int SrvAdd(IntPtr self, int num1, int num2, IntPtr bRet)
    {
        if (bRet != IntPtr.Zero)
        {
            Marshal.WriteInt32(bRet, num1 + num2);
        }
        return S_OK;
    }

    private static int SrvInitialize(IntPtr self, int appId, int areaId, IntPtr bRet)
    {
        if (bRet != IntPtr.Zero)
        {
            Marshal.WriteInt32(bRet, 0);
        }
        WriteStatus("initialized app=" + appId + " area=" + areaId);
        return S_OK;
    }

    private static int SrvGetModule(IntPtr self, IntPtr pTokenBstr, IntPtr pSndaIdBstr)
    {
        if (pTokenBstr != IntPtr.Zero)
        {
            IntPtr oldTok = Marshal.ReadIntPtr(pTokenBstr);
            if (oldTok != IntPtr.Zero) SysFreeString(oldTok);
            Marshal.WriteIntPtr(pTokenBstr, SysAllocString(_ticket));
        }
        if (pSndaIdBstr != IntPtr.Zero)
        {
            IntPtr oldId = Marshal.ReadIntPtr(pSndaIdBstr);
            if (oldId != IntPtr.Zero) SysFreeString(oldId);
            Marshal.WriteIntPtr(pSndaIdBstr, SysAllocString(_sndaId));
        }
        _ticketDelivered = true;
        _deliveredTickMs = Stopwatch.GetTimestamp();
        WriteStatus("delivered ticket_len=" + _ticket.Length + " snda_len=" + _sndaId.Length);
        return S_OK;
    }

    private static int SrvTerminal(IntPtr self)
    {
        _terminalCalled = true;
        WriteStatus("terminated");
        return S_OK;
    }

    private static void BuildComObjects()
    {
        _cfQi = CfQueryInterface;
        _cfAddRef = CommonAddRef;
        _cfRelease = CommonRelease;
        _cfCreate = CfCreateInstance;
        _cfLock = CfLockServer;

        IntPtr cfVtbl = Marshal.AllocHGlobal(5 * IntPtr.Size);
        Marshal.WriteIntPtr(cfVtbl, 0 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_cfQi));
        Marshal.WriteIntPtr(cfVtbl, 1 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_cfAddRef));
        Marshal.WriteIntPtr(cfVtbl, 2 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_cfRelease));
        Marshal.WriteIntPtr(cfVtbl, 3 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_cfCreate));
        Marshal.WriteIntPtr(cfVtbl, 4 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_cfLock));
        _classFactoryObj = Marshal.AllocHGlobal(IntPtr.Size);
        Marshal.WriteIntPtr(_classFactoryObj, cfVtbl);

        _srvQi = SrvQueryInterface;
        _srvAddRef = CommonAddRef;
        _srvRelease = CommonRelease;
        _srvGetTiCount = SrvGetTypeInfoCount;
        _srvGetTi = SrvGetTypeInfo;
        _srvGetIds = SrvGetIDsOfNames;
        _srvInvoke = SrvInvoke;
        _srvAdd = SrvAdd;
        _srvInit = SrvInitialize;
        _srvGetMod = SrvGetModule;
        _srvTerm = SrvTerminal;

        IntPtr srvVtbl = Marshal.AllocHGlobal(11 * IntPtr.Size);
        Marshal.WriteIntPtr(srvVtbl, 0 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvQi));
        Marshal.WriteIntPtr(srvVtbl, 1 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvAddRef));
        Marshal.WriteIntPtr(srvVtbl, 2 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvRelease));
        Marshal.WriteIntPtr(srvVtbl, 3 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvGetTiCount));
        Marshal.WriteIntPtr(srvVtbl, 4 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvGetTi));
        Marshal.WriteIntPtr(srvVtbl, 5 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvGetIds));
        Marshal.WriteIntPtr(srvVtbl, 6 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvInvoke));
        Marshal.WriteIntPtr(srvVtbl, 7 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvAdd));
        Marshal.WriteIntPtr(srvVtbl, 8 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvInit));
        Marshal.WriteIntPtr(srvVtbl, 9 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvGetMod));
        Marshal.WriteIntPtr(srvVtbl, 10 * IntPtr.Size, Marshal.GetFunctionPointerForDelegate(_srvTerm));
        _serverObj = Marshal.AllocHGlobal(IntPtr.Size);
        Marshal.WriteIntPtr(_serverObj, srvVtbl);
    }

    private static void PumpMessages()
    {
        MSG msg;
        while (PeekMessage(out msg, IntPtr.Zero, 0, 0, 1))
        {
            TranslateMessage(ref msg);
            DispatchMessage(ref msg);
        }
    }

    private static void ShredAndDeleteFile(string path)
    {
        if (string.IsNullOrEmpty(path))
        {
            return;
        }
        try
        {
            if (File.Exists(path))
            {
                try
                {
                    using (FileStream fs = new FileStream(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
                    {
                        long len = fs.Length;
                        if (len > 0 && len <= 65536)
                        {
                            byte[] zeros = new byte[(int)len];
                            fs.Position = 0;
                            fs.Write(zeros, 0, zeros.Length);
                            fs.Flush(true);
                        }
                    }
                }
                catch
                {
                    // Best-effort zero overwrite before unlink.
                }
                File.Delete(path);
            }
        }
        catch
        {
            // Ignore unlink errors if host side already removed the file.
        }
    }

    [STAThread]
    private static int Main(string[] args)
    {
        string handoffPath = null;
        string tlbPath = @"C:\FF14Compat\SdoLoginComServer.tlb";
        int timeoutSec = 60; // Idle timeout after "ready"; keep in sync with PROTOCOL_CN_V3.md §4.1.

        for (int i = 0; i < args.Length; i++)
        {
            switch (args[i])
            {
                case "--handoff":
                    if (i + 1 < args.Length) handoffPath = args[++i];
                    break;
                case "--tlb":
                    if (i + 1 < args.Length) tlbPath = args[++i];
                    break;
                case "--status":
                    if (i + 1 < args.Length) _statusPath = args[++i];
                    break;
                case "--timeout-sec":
                    if (i + 1 < args.Length) int.TryParse(args[++i], out timeoutSec);
                    break;
            }
        }

        if (string.IsNullOrEmpty(handoffPath) || !File.Exists(handoffPath))
        {
            WriteStatus("error missing_handoff");
            return 3;
        }

        try
        {
            string[] lines = File.ReadAllLines(handoffPath, Encoding.UTF8);
            ShredAndDeleteFile(handoffPath);
            if (lines.Length < 2 || string.IsNullOrEmpty(lines[0]) || string.IsNullOrEmpty(lines[1]))
            {
                WriteStatus("error invalid_handoff");
                return 4;
            }
            _ticket = lines[0].Trim();
            _sndaId = lines[1].Trim();
        }
        catch (Exception ex)
        {
            ShredAndDeleteFile(handoffPath);
            WriteStatus("error handoff_io:" + ex.GetType().Name);
            return 4;
        }

        int hrInit = CoInitializeEx(IntPtr.Zero, COINIT_APARTMENTTHREADED);
        if (hrInit < 0)
        {
            WriteStatus("error coinit:0x" + hrInit.ToString("X8"));
            return 5;
        }

        uint cookie = 0;
        try
        {
            EnsureTypeLibRegistered(tlbPath);
            BuildComObjects();

            Guid clsid = ClsidSdoLoginServer;
            int hrReg = CoRegisterClassObject(
                ref clsid,
                _classFactoryObj,
                CLSCTX_LOCAL_SERVER,
                REGCLS_MULTIPLEUSE,
                out cookie);
            if (hrReg < 0)
            {
                WriteStatus("error coregister:0x" + hrReg.ToString("X8"));
                return 6;
            }

            WriteStatus("ready");

            Stopwatch sw = Stopwatch.StartNew();
            while (sw.Elapsed.TotalSeconds < timeoutSec)
            {
                PumpMessages();

                if (_terminalCalled)
                {
                    // Flush pending RPC completion packets before revoking class object.
                    for (int i = 0; i < 10; i++)
                    {
                        Thread.Sleep(50);
                        PumpMessages();
                    }
                    return 0;
                }

                if (_ticketDelivered)
                {
                    double sinceDeliverySec = (Stopwatch.GetTimestamp() - _deliveredTickMs) / (double)Stopwatch.Frequency;
                    if (sinceDeliverySec >= 20.0)
                    {
                        WriteStatus("delivered_timeout_exit");
                        return 0;
                    }
                }

                Thread.Sleep(25);
            }

            WriteStatus(_ticketDelivered ? "delivered_exit" : "timeout_no_client");
            return _ticketDelivered ? 0 : 2;
        }
        catch (Exception ex)
        {
            WriteStatus("error exception:" + ex.GetType().Name);
            return 7;
        }
        finally
        {
            _ticket = string.Empty;
            _sndaId = string.Empty;
            if (cookie != 0)
            {
                CoRevokeClassObject(cookie);
            }
            CoUninitialize();
        }
    }
}
